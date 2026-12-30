# WinFsp x64 driver coverage

I use the [patched upstream revision](DECISIONS.md) as the baseline. This table maps the 36 translation units in [the inventory](PORT_MAP.md) to the Rust implementation. The paths in the middle column are relative to [kernel/src](kernel/src/). A mapping records where the behavior lives. It does not establish runtime equivalence.

| Upstream source | Rust integration | What to check |
| --- | --- | --- |
| driver.c, silo.c, sxs.c | driver.rs, entry.rs, [sxs](src/sxs.rs) | DriverEntry, 19 dispatch functions, service names, host and silo rollback, privilege checks and staged unload |
| device.c, volume.c | devices.rs, volume.rs, [control](src/control/mod.rs) | FS registration, readiness handshake, VPBs, channel closure, references, rundown and delayed deletion |
| mountdev.c, mup.c | mount.rs, devices.rs, routes.rs, volume.rs | Mount Manager, persistent identifiers, UNC prefixes, redirected file objects and forwarding |
| fsext.c | fsext.rs, posix.rs | Registration, per-device storage, transactions, expiration, 12 exported DDIs including POSIX conversion |
| devtimer.c, ioq.c, wq.c | timer.rs, queue.rs, transport.rs, entry.rs | Pending cancellation, in-flight and retry ownership, timeout, work items, volume and callback barriers |
| iop.c, util.c, psbuffer.c | dispatch.rs, transport.rs, memory.rs, seh.rs, [wire](src/wire.rs) | Fresh transfer slot clearing, inherited locks, protected buffer operations, mappings, request ownership and status translation |
| callbacks.c, read.c, write.c | resources.rs, cache.rs, readwrite.rs, entry.rs | Fast I/O, cached copy, paging, MDL handback and direct transfers |
| file.c, meta.c | file.rs, resources.rs, metacache.rs, [node state](src/nodes/mod.rs) | Pinned FCBs, resource owners, share accounting, indexed names and metadata invalidation |
| name.c, create.c | create.rs, fastopen.rs, reparse.rs, [counted names](src/name.rs) | Security context capture, relative names, stream main-file opens, oplock breaks on sharing conflicts, overwrite, symlink and other reparse completions |
| cleanup.c, close.c | file.rs, create.rs | Last-handle cleanup, deleted streams, close transactions and descriptor destruction |
| fileinfo.c, volinfo.c | metadata.rs, information.rs, rename.rs, volinfo.rs | File and volume information, Windows and Linux stat queries, EOF and allocation changes, subtree renames, positions, labels and geometry |
| dirctl.c | directory.rs, fsctl.rs, [records](src/ops/mod.rs) | Enumeration filters, exact filename lookup, resume markers, directory watches and external notifications |
| security.c, ea.c | metadata.rs, fastopen.rs, ea.rs, file.rs | Self-relative descriptors, access checks, EA validation, indexed and named queries, updates and enumeration invalidation |
| devctl.c, fsctl.c, lockctl.c | fsctl.rs, entry.rs, resources.rs | Device controls, retrieval pointers, reparse buffers, byte-range locking and oplocks |
| flush.c, shutdown.c | flush.rs, metadata.rs, entry.rs | Volume and root flush, individual file flush and the upstream unsupported shutdown status |
| statistics.c, debug.c, trace.c | fsctl.rs, [statistics](src/statistics.rs), trace.rs | Per-processor counters and optional debugger output without file names or pointers |

## Behavioral differences and verification limits

- I use opaque transaction identifiers. I copy partial pages into private dispatcher storage and only map complete eligible write pages read-only. The dispatcher still uses WinFsp 2.2 records.
- The bounded metadata cache uses a generation counter and exclusive removal during copies. Contention or an invalidated generation causes a fresh request. The C implementation has separate eviction and reference lists.
- The trace feature records major and minor dispatch codes, status, flags, IRQL and low-resource stack usage. It does not reproduce upstream debug fault injection or print file paths.
- The normal IRP path handles requests declined by Fast I/O. The extension provider gets a private copy of the validated parameters on initialization. Test third-party providers independently before relying on them.
- Check races involving cancellation, pending oplock breaks, remounts and concurrent renames on the guest. The [offline checks](README.md) cannot run Windows kernel callbacks. The [guest workload](../README.md) recorded for the C patch is separate from Rust acceptance.
