# WinFsp driver port for x64 Windows

This independent `no_std` crate contains Rust implementations of selected parts of [WinFsp](https://github.com/winfsp/winfsp) 2.2 with the [transfer patch](../winfsp-2.2-transfer.patch). I kept Cargo separate from the application and installer. It produces an **rlib only**. There is no loadable Rust driver, DriverEntry, installed service or release artifact.

WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. See [License.txt](License.txt). The source baseline and [decisions](DECISIONS.md) are pinned. [Coverage](MAP.md) lists each subsystem.

## Run offline checks

From the repository root in PowerShell 7 with the x64 MSVC Rust toolchain installed, run the following commands.

~~~powershell
Push-Location winfsp/rust
try {
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked
    cargo test --locked --release
    cargo build --locked --release
} finally { Pop-Location }
~~~

Cargo replays the checked-in records without loading a driver or compiling C. To verify them independently, prepare the patched checkout and WDK described in the [reference build](../README.md). Stop before building its driver. Run `./winfsp/rust/reference/check.ps1 -Source "$dir\src" -Wdk "$dir\wdk"`. The default paths use the local lab checkout. The check requires the pinned Git base and patched header. It compiles a separate console executable, checks for kernel imports, compares every emitted record to the fixture and reruns the Rust comparison.

The reference uses the real WDK layouts, WinFsp slot accessors, top-level propagation function, side-by-side name parser, counted name routines and statistics copy. It substitutes a local address threshold for local IRPs and an explicit test character table. It constructs read and write records with the C header. It never calls live WDK services. The concurrency tests use a host mutex to serialize the queue. They cannot demonstrate IRQL, page residency, APC or production cancellation behavior.

## Differences to verify before integration

* Hints are nonzero opaque generation and slot identifiers instead of kernel addresses. Lookup rejects stale and duplicate replies. Reuse storage only after the previous volume and its dispatchers have drained.
* The queue requires preallocated slots for pending, processing, retried and best-effort items. It returns the item to its caller on exhaustion. Budget for in-flight I/O before sizing this pool.
* The parser bounds aligned response records to 16 KiB and the completion path checks operation kind. The cached write calculation rejects offsets outside signed file size range. Invalid parent stack locations are ignored. These checks are stricter than portions of the C implementation.
* The Rust code handles returned errors. Faults raised by Windows require a separate, verified boundary. See [kernel integration](research/kernel.md), [ownership](research/ownership.md), [wire protocol](research/protocol.md) and [remaining work](HANDOFF.md).

## Offline results on 30 December 2026

Rust 1.99.1 on x86_64-pc-windows-msvc, WDK 10.0.26100.6584 and SDK 10.0.26100.0. Both profiles passed 17 tests. The x64 reference matched, including 128 top-level inheritance cases. All four tests in the concurrency binary passed 100 consecutive release runs. Each run includes 2,048 queued owners competing across eight host threads and 32,768 batched transfers with reverse-order and duplicate replies. A separate test exercises 10,000 slot reuses. These counts describe offline tests only. Kernel throughput and Rust VHDX compatibility remain unmeasured.
