# Requirements before the first VM run

The reference revision is in [ADR-002](DECISIONS.md). The [source inventory](PORT_MAP.md) covers 36 sys units, plus the build also uses shared code. Cargo tests cover selected logic and WDK layouts. No application cutover or Rust VM test has occurred.

## Windows fault handling

[Microsoft's exception contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/handling-exceptions) requires drivers to handle faults raised by Windows services. [Rust's foreign unwind behavior](https://doc.rust-lang.org/reference/panic.html#unwinding) does not give the equivalent of a Windows exception filter. I could not verify a supported pure Rust implementation for all these paths. A panic handler, an ordinary FFI call or a C shim would fail the requirements. For each call use a documented nonraising way to perform the operation or a verified Rust-only exception boundary that handles the fault before control returns to Rust code.

These are the 32 explicit handlers in the pinned source. Line numbers point to the handler. Each path still needs native integration and failure-path verification.

| Files | Lines | Behavior to preserve |
| --- | --- | --- |
| util.c | 624, 657, 680 | Buffer, lock, map. Release unattached descriptors and clear failed outputs. |
| util.c | 697, 712, 730, 750, 766, 781, 797, 812, 831 | Cache setup, file sizes, cached copy, MDL completion and flush. Distinguish repost from failure. Abort failed MDL writes. |
| util.c | 855, 939, 978, 1015 | Security descriptors, notifications and status translation. |
| util.c | 1045, 1073, 1103, 1127 | Oplock checks, breaks and control operations. |
| devctl.c, fsctl.c | 96, 125 and 671, 702 | Guard both input and output copies. |
| dirctl.c, volume.c, meta.c | 320, 1421, 231 | Directory results, notifications and metadata copy cleanup. |
| file.c, name.c | 1156, 2486 and 276 | Flush, byte-range locks and expression matching. |
| read.c, write.c | 562, 581 | Copy-back and dispatch process buffers. |

Also preserve the explicit finally in create.c at 252 and all generated cleanup in driver.h. Match the original top-level IRP restoration, critical region, owner release and device dereference on every exit.

## Remaining gates

1. Complete all entries in [MAP.md](MAP.md), including the Windows ABI, worker and cancellation adapters, mounted-volume and file operations, and initialization rollback. Preserve the DLL protocol and both disk and network devices.
2. Verify a native x64 driver image, symbols, exception behavior, WDK layout and import checks, including the absence of C WinFsp objects and exception shims. No mixed image or partial driver is eligible.
3. Only after those checks, run the guest workloads in [the lab guide](../README.md) against the recorded image. Include the optional update workload, the original sequential and parallel expansion cases and repeated remounts. Preserve evidence independently, restore the stock driver and boot settings, and keep all other guest changes. Keep the host, live volumes and Docker out of the test.
