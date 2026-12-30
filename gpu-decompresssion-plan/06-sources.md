# Engineering references

- [Microsoft DirectStorage 1.4 release, December 2026](https://devblogs.microsoft.com/directx/directstorage-1-4-and-the-game-asset-conditioning-library-1-2-are-now-available/) confirms Zstd CPU and GPU support and device-dependent fallback. Game asset results cannot establish WinFsp throughput.
- [SDK releases](https://devblogs.microsoft.com/directx/directstorage-api-downloads/) and [NuGet](https://www.nuget.org/packages/Microsoft.Direct3D.DirectStorage/) for the runtime and pinned headers. Inspect exact restrictions at M6.
- [Microsoft Zstd compute sample](https://github.com/microsoft/DirectStorage/tree/main/zstd) for reference shader, sample application and build prerequisites. Pin a specific commit before integration.
- [DirectStorage repository](https://github.com/microsoft/DirectStorage) for benchmarks and request examples.
- [Zstd frame specification](https://www.rfc-editor.org/rfc/rfc8878.html) and [libzstd header](https://github.com/facebook/zstd/blob/dev/lib/zstd.h) for independent frames, size bounds and decoder limits. Use the actual linked version in code.
- [Rust zstd bulk API](https://docs.rs/zstd/latest/zstd/bulk/) and [WinFsp Rust callbacks](https://docs.rs/winfsp/latest/winfsp/filesystem/trait.FileSystemContext.html) for implementation mapping. Keep current bindings where possible.

The GPU acceptance profile is intentionally established by SDK inspection and tests. No specific Radeon driver, maximum GPU window or sparse fast path has been certified by this plan.
