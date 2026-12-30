# WinFsp x64 port

Target the patched WinFsp 2.2 driver and its existing user-mode runtime. See [decisions](DECISIONS.md) for the VM gate and [terms](GLOSSARY.md) for the naming conventions.

| Source in src/sys | State |
| --- | --- |
| driver.h, callbacks.c, iop.c, read.c, write.c | Partial. [IRP tagging](src/irp.rs), [routing and effects](src/transfer.rs), [transaction processing](src/transaction.rs) and [completion rules](src/status.rs). Open for WDK dispatch, actual locking, cache manager, worker and file object integration. |
| name.c, sxs.c | Partial. [Counted strings](src/name.rs) and [instance IDs](src/sxs.rs) pass sampled reference cases. Open for FsRtl matching, OS character tables and service initialization. |
| statistics.c | Partial. [CPU slots, counters and copy](src/statistics.rs). Open for nonpaged storage and CPU selection. |
| device.c, volume.c | Partial. [Lifetime and timer transitions](src/device.rs) and [volume parameter decoding](src/volume.rs). Open for registration, devices, notification and transaction control adapters. |
| ioq.c, wq.c, util.c | Partial. [Queue transitions](src/ioq.rs) and [failure cleanup](src/buffer.rs). Open for CSQ, spin locks, work items, SEH and real cancellation callbacks. |
| driver.c, devtimer.c, silo.c, fsext.c, mountdev.c, mup.c, psbuffer.c, meta.c | Open |
| file.c, fileinfo.c, create.c, cleanup.c, close.c, dirctl.c | Open |
| ea.c, security.c, devctl.c, fsctl.c, lockctl.c, shutdown.c, volinfo.c, flush.c | Open. Only status translation and fixed record encoding have been implemented for flush. |
| debug.c, trace.c | Open |
| shared/ku and inc/winfsp | [Wire framing](src/wire.rs) partially ported. Shared mount manager, POSIX and UUID helpers open. |

No Rust VM test or packaging until all kernel units are implemented, the x64 link has no native WinFsp implementation dependencies and the offline checks pass.
