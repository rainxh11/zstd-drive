# WinFsp driver port for x64 Windows

This is my experimental x64 Rust kernel driver for [WinFsp](https://github.com/winfsp/winfsp) 2.2. The platform-independent `no_std` core lives here. The [kernel crate](kernel/) implements the WDK boundary, driver entry point and dispatch code. It keeps the patched read and write behavior described in [ADR-002](DECISIONS.md) and uses the existing WinFsp user-mode library. I package this driver in the 0.2.0 x64 test release with a dedicated maintenance executable. **Use only in an isolated test VM.** See [coverage](MAP.md) and the [guest test record](GUEST.md) for precise test scope.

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

## Compile the kernel code offline

Run `./winfsp/rust/check-kernel.ps1` in PowerShell 7 with Visual Studio, LLVM (including libclang), the matching SDK and the extracted WDK. The script generates declarations and compile-time layout checks from the WDK headers. It runs debug and release tests, checks x64 exception scopes and compares external object symbols to the WDK import library. Assembly inside Rust covers the raising DDI calls and memory copies. Cargo compiles no WinFsp C driver source. The separate C reference stays outside both crates.

Run `./winfsp/rust/link-kernel.ps1` after the offline checks. It uses the Rust static library, the WDK import libraries and LLVM's COFF linker to produce `kernel/target/image/winfsp-rust-check.sys`, symbols and a link map. The script checks the PE machine, native subsystem, entry point, integrity flag, checksum, relocation and exception directories, kernel imports, 12 extension exports and exception handlers. It prints the unsigned image's SHA-256 digest. Neither script signs or loads a driver.

The `image` feature selects the kernel-only panic handler. As in Microsoft's WDM panic handler, an unexpected Rust panic is fatal to the guest OS. The assembly guards translate Windows exceptions and cannot recover from Rust panics. Keep this code off the host and out of production.

## Differences to verify before integration

* Hints are nonzero opaque generation and slot identifiers instead of kernel addresses. Lookup rejects stale and duplicate replies. Reuse storage only after the previous volume and its dispatchers have drained.
* The host queue tests use preallocated slots. The native transport reserves a passive cancellation work item before insertion. Pending IRPs can be canceled. Processing and retry IRPs stay under the queue lock until completion or volume shutdown, matching the upstream `FSP_IOQ_PROCESS_NO_CANCEL` configuration. The native mapping path uses private process copies for partial pages and read-only mappings for eligible whole-page writes.
* The parser bounds aligned response records to 16 KiB and the completion path checks operation kind. The cached write calculation rejects offsets outside signed file size range. Invalid parent stack locations are ignored. These checks are stricter than portions of the C implementation.
* [Rust assembly](kernel/src/seh.rs) confines exception handling to the individual Windows call. The offline tests cover controlled exceptions in a user process. Each live WDK path still needs guest validation.
* A per-thread registry distinguishes this driver's top-level IRPs from foreign packets. Only nested dispatches on the same file node inherit the parent's private lock flags. A rename that keeps encountering the same oplock after a break can return `STATUS_CANT_WAIT`.

## Offline results on 31 December 2026

I used Rust 1.99.1 on x86_64-pc-windows-msvc, WDK 10.0.26100.6584 and SDK 10.0.26100.0. All 54 core and 79 kernel-crate tests passed in debug and release. The MSVC reference matched all 70 records, including 128 top-level inheritance cases. The linked image imports 215 functions and data symbols from ntoskrnl.exe and has 27 exception guards.

All four tests in the concurrency binary passed 100 consecutive release runs. Each run includes 2,048 queued owners competing across eight host threads and 32,768 batched transfers with reverse-order and duplicate replies. A separate test exercises 10,000 slot reuses. These counts describe offline tests only.
