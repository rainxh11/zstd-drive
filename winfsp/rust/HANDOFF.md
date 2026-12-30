# Kernel verification checklist

The reference revision is in [ADR-002](DECISIONS.md). The [source inventory](PORT_MAP.md) covers 36 sys units and the build also uses shared code. Cargo tests cover selected logic and WDK layouts. The [test record](README.md) distinguishes offline results and guest workloads. The application still uses stock WinFsp.

## Windows fault handling

[Microsoft documents exception handling](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/handling-exceptions) for Windows services. The x64 [exception scopes](kernel/src/seh.rs) use rustc assembly and the OS exception dispatcher. The guarded calls return a result or exception status before returning to Rust. The offline test raises controlled software exceptions and exercises all ten argument positions. The [offline script](check-kernel.ps1) inspects unwind records. Guest kernel exception behavior still needs independent testing.

These are the 32 explicit handlers in the pinned source. Line numbers point to the handler. Some share one guarded Windows call in Rust. The generated unwind records verify the boundary. The [guest results](GUEST.md) cover ordinary operations and do not establish coverage of every exception path.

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

## Checks for each candidate

1. Review changes against [MAP.md](MAP.md), including the Windows ABI, worker and cancellation paths, mounted-volume and file operations, and initialization rollback. Preserve the DLL protocol and both disk and network devices.
2. Run the [object checks](check-kernel.ps1) and [image checks](link-kernel.ps1). Record the unsigned SHA-256 before copying the image into the guest. Keep C reference programs separate.
3. Only after those checks, run the guest workloads in [the lab guide](../README.md) against the recorded image. Include the optional update workload, the original sequential and parallel expansion cases and repeated remounts. Preserve evidence independently, restore the stock driver and boot settings, and keep all other guest changes. Keep the host, live volumes and Docker out of the test.
