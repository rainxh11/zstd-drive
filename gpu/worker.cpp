// One private process per backend. The parent supplies only CPU-validated
// frames. No WinFsp pointer crosses the pipe. Each request owns its buffers up
// to the final fence. If synchronization fails, retire the entire device with
// the child.
#define NOMINMAX
#include <algorithm>
#include <array>
#include <chrono>
#include <cstdio>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <fcntl.h>
#include <io.h>
#include <memory>
#include <vector>
#include <windows.h>
#include <wrl/client.h>
#ifdef COMPUTE
#include "libzstdgpu.h"
#else
#include <dstorage.h>
#endif
using Microsoft::WRL::ComPtr;
using Clock = std::chrono::steady_clock;
using Bytes = std::vector<unsigned char>;
using Buffer = ComPtr<ID3D12Resource>;
constexpr unsigned cap = 16 << 20;
static void require(bool ok) {
  if (!ok)
    throw E_INVALIDARG;
}
static void check(HRESULT hr) {
  if (FAILED(hr))
    throw hr;
}
static void input(void *p, size_t n) { require(fread(p, 1, n, stdin) == n); }
static void output(const void *p, size_t n) {
  require(fwrite(p, 1, n, stdout) == n);
}
static void send(unsigned v) { output(&v, 4); }
static unsigned micros(Clock::time_point start) {
  return unsigned(std::chrono::duration_cast<std::chrono::microseconds>(
                      Clock::now() - start)
                      .count());
}
struct Gpu {
  ComPtr<ID3D12Device> device;
  ComPtr<ID3D12CommandQueue> queue;
  ComPtr<ID3D12CommandAllocator> allocator;
  ComPtr<ID3D12GraphicsCommandList4> list;
  ComPtr<ID3D12Fence> fence;
  UINT64 value = 0;
  unsigned flags = 0;
  DXGI_ADAPTER_DESC1 desc{};
  Buffer dest, readback;
#ifdef COMPUTE
  std::unique_ptr<Decompression::PersistentContext> context;
  Buffer upload, compressed, inputs, outputs, status;
#else
  ComPtr<IDStorageFactory1> factory;
  ComPtr<IDStorageQueue2> storage;
  ComPtr<IDStorageStatusArray> status;
  ComPtr<IDStorageFile> file;
#endif
  Buffer buffer(UINT64 size, D3D12_HEAP_TYPE type = D3D12_HEAP_TYPE_DEFAULT) {
    D3D12_HEAP_PROPERTIES h{};
    h.Type = type;
    h.CreationNodeMask = h.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC d{};
    d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    d.Width = size;
    d.Height = d.DepthOrArraySize = d.MipLevels = d.SampleDesc.Count = 1;
    d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    if (type == D3D12_HEAP_TYPE_DEFAULT)
      d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    Buffer r;
    check(device->CreateCommittedResource(
        &h, D3D12_HEAP_FLAG_NONE, &d,
        type == D3D12_HEAP_TYPE_UPLOAD     ? D3D12_RESOURCE_STATE_GENERIC_READ
        : type == D3D12_HEAP_TYPE_READBACK ? D3D12_RESOURCE_STATE_COPY_DEST
                                           : D3D12_RESOURCE_STATE_COMMON,
        nullptr, IID_PPV_ARGS(&r)));
    return r;
  }
  void init(const wchar_t *path, bool cpu) {
    ComPtr<IDXGIFactory6> dx;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&dx)));
    ComPtr<IDXGIAdapter1> adapter;
    check(dx->EnumAdapterByGpuPreference(
        0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)));
    check(adapter->GetDesc1(&desc));
    require(!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE));
    check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0,
                            IID_PPV_ARGS(&device)));
    D3D12_COMMAND_QUEUE_DESC q{};
    check(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)));
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
    check(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)));
    check(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr,
                                    IID_PPV_ARGS(&list)));
    check(list->Close());
    dest = buffer(cap);
    readback = buffer(cap + 1024, D3D12_HEAP_TYPE_READBACK);
#ifdef COMPUTE
    require(!path);
    context = std::make_unique<Decompression::PersistentContext>(device.Get());
    upload = buffer(cap + 4096, D3D12_HEAP_TYPE_UPLOAD);
    compressed = buffer(cap);
    inputs = buffer(2048);
    outputs = buffer(2048);
    status = buffer(1024);
    flags = 0x100;
#else
    DSTORAGE_CONFIGURATION1 config{};
    config.DisableTelemetry = TRUE;
    config.DisableGpuDecompression = cpu;
    config.DisableBypassIO = TRUE;
    config.ForceFileBuffering = TRUE;
    check(DStorageSetConfiguration1(&config));
    check(DStorageGetFactory(IID_PPV_ARGS(&factory)));
    check(factory->SetStagingBufferSize(32 << 20));
    DSTORAGE_QUEUE_DESC1 d{};
    d.Device = device.Get();
    d.Capacity = 1024;
    d.Priority = DSTORAGE_PRIORITY_NORMAL;
    d.SourceType =
        path ? DSTORAGE_REQUEST_SOURCE_FILE : DSTORAGE_REQUEST_SOURCE_MEMORY;
    d.CompressionFormat = DSTORAGE_COMPRESSION_FORMAT_ZSTD;
    check(factory->CreateQueue1(&d, IID_PPV_ARGS(&storage)));
    flags = storage->GetCompressionSupport(d.CompressionFormat);
    require(flags & 7);
    check(factory->CreateStatusArray(1, "ZDrive verification",
                                     IID_PPV_ARGS(&status)));
    if (path)
      check(factory->OpenFile(path, IID_PPV_ARGS(&file)));
#endif
  }
  void begin() {
    check(allocator->Reset());
    check(list->Reset(allocator.Get(), nullptr));
  }
  void finish() {
    check(list->Close());
    ID3D12CommandList *lists[] = {list.Get()};
    queue->ExecuteCommandLists(1, lists);
    check(queue->Signal(fence.Get(), ++value));
    check(fence->SetEventOnCompletion(value, nullptr));
    check(device->GetDeviceRemovedReason());
  }
  struct Entry {
    unsigned offset, len;
  };
  std::array<Entry, 256> in, out;
  std::array<UINT64, 256> offsets;
  Bytes data;
  unsigned count, total;
  void receive(bool disk) {
    require(count > 0 && count <= 256);
    data.clear();
    total = 0;
    for (unsigned i = 0; i < count; i++) {
      unsigned n, m;
      input(&n, 4);
      input(&m, 4);
      input(&offsets[i], 8);
      require(n && n <= m && m <= 1 << 20 && m <= cap - total &&
              n <= cap - data.size());
      in[i] = {unsigned(data.size()), n};
      out[i] = {total, m};
      total += m;
      if (!disk) {
        data.resize((data.size() + n + 3) & ~size_t(3));
        input(data.data() + in[i].offset, n);
      }
    }
  }
#ifdef COMPUTE
  struct Scratch {
    ComPtr<ID3D12Heap> heaps[3];
    ComPtr<ID3D12DescriptorHeap> descriptors;
  };
  void decompress() {
    void *ptr = nullptr;
    check(upload->Map(0, nullptr, &ptr));
    auto p = static_cast<unsigned char *>(ptr);
    memcpy(p, data.data(), data.size());
    memcpy(p + cap, in.data(), 8 * count);
    memcpy(p + cap + 2048, out.data(), 8 * count);
    upload->Unmap(0, nullptr);
    begin();
    list->CopyBufferRegion(compressed.Get(), 0, upload.Get(), 0, data.size());
    list->CopyBufferRegion(inputs.Get(), 0, upload.Get(), cap, 8 * count);
    list->CopyBufferRegion(outputs.Get(), 0, upload.Get(), cap + 2048,
                           8 * count);
    finish();
    unsigned stages = 0;
    Decompression::ZstdFallbackShaderDecompressionSession session(
        context.get(), compressed.Get(), unsigned(data.size()), inputs.Get(),
        dest.Get(), total, outputs.Get(), status.Get(), count, &stages);
    require(stages && stages <= 32);
    std::vector<Scratch> scratch(stages);
    UINT64 budget = 256ull << 20;
    for (unsigned i = 0; i < stages; i++) {
      UINT64 sizes[3]{};
      unsigned num = 0;
      if (!session.TryGetHeapMemorySizes(i, sizes, sizes + 1, sizes + 2, &num))
        continue;
      auto &s = scratch[i];
      for (int j = 0; j < 3; j++)
        if (sizes[j]) {
          require(sizes[j] <= budget);
          budget -= sizes[j];
          D3D12_HEAP_DESC h{};
          h.SizeInBytes = sizes[j];
          h.Properties.Type = D3D12_HEAP_TYPE(1 + j);
          h.Properties.CreationNodeMask = h.Properties.VisibleNodeMask = 1;
          h.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
          check(device->CreateHeap(&h, IID_PPV_ARGS(&s.heaps[j])));
        }
      if (num) {
        require(num <= 65536);
        D3D12_DESCRIPTOR_HEAP_DESC d{};
        d.NumDescriptors = num;
        d.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        check(device->CreateDescriptorHeap(&d, IID_PPV_ARGS(&s.descriptors)));
      }
      begin();
      session.AddToCommandlist(i, s.heaps[0].Get(), 0, s.heaps[1].Get(), 0,
                               s.heaps[2].Get(), 0, s.descriptors.Get(), 0,
                               list.Get());
      finish();
    }
  }
#else
  void decompress() {
    for (unsigned i = 0; i < count; i++) {
      DSTORAGE_REQUEST r{};
      r.Options.CompressionFormat = DSTORAGE_COMPRESSION_FORMAT_ZSTD;
      r.Options.DestinationType = DSTORAGE_REQUEST_DESTINATION_BUFFER;
      r.Options.SourceType =
          file ? DSTORAGE_REQUEST_SOURCE_FILE : DSTORAGE_REQUEST_SOURCE_MEMORY;
      if (file)
        r.Source.File = {file.Get(), offsets[i], in[i].len};
      else
        r.Source.Memory = {data.data() + in[i].offset, in[i].len};
      r.Destination.Buffer = {dest.Get(), out[i].offset, out[i].len};
      r.UncompressedSize = out[i].len;
      storage->EnqueueRequest(&r);
    }
    storage->EnqueueStatus(status.Get(), 0);
    storage->EnqueueSignal(fence.Get(), ++value);
    storage->Submit();
    check(fence->SetEventOnCompletion(value, nullptr));
    check(device->GetDeviceRemovedReason());
    check(status->GetHResult(0));
    DSTORAGE_ERROR_RECORD errors{};
    storage->RetrieveErrorRecord(&errors);
    require(!errors.FailureCount);
  }
#endif
  void run() {
    auto start = Clock::now();
    decompress();
    unsigned decode = micros(start);
    // Buffers decay to COMMON after execution. Copy from COMMON by implicit
    // promotion.
    start = Clock::now();
    begin();
    list->CopyBufferRegion(readback.Get(), 0, dest.Get(), 0, total);
#ifdef COMPUTE
    list->CopyBufferRegion(readback.Get(), cap, status.Get(), 0, count * 4);
#endif
    finish();
    void *ptr = nullptr;
    check(readback->Map(0, nullptr, &ptr));
#ifdef COMPUTE
    auto results =
        reinterpret_cast<HRESULT *>(static_cast<unsigned char *>(ptr) + cap);
    for (unsigned i = 0; i < count; i++)
      check(results[i]);
#endif
    send(0);
    send(decode);
    send(micros(start));
    output(ptr, total);
    readback->Unmap(0, nullptr);
    fflush(stdout);
  }
};
int wmain(int argc, wchar_t **argv) {
  SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
  _setmode(_fileno(stdin), _O_BINARY);
  _setmode(_fileno(stdout), _O_BINARY);
  Gpu g;
  try {
    const bool cpu = argc == 2 && wcscmp(argv[1], L"--cpu") == 0;
    const bool file = argc == 2 && !cpu;
    g.init(file ? argv[1] : nullptr, cpu);
    send(0);
    send(g.flags);
    output(&g.desc.AdapterLuid, 8);
    output(g.desc.Description, 256);
    fflush(stdout);
    while (fread(&g.count, 1, 4, stdin) == 4) {
      g.receive(file);
      g.run();
    }
    return 0;
  } catch (HRESULT hr) {
    send(hr);
  }
#ifdef COMPUTE
  catch (winrt::hresult_error const &e) {
    send(e.code().value);
  }
#endif
  catch (...) {
    send(E_FAIL);
  }
  fflush(stdout);
  ExitProcess(1);
}
