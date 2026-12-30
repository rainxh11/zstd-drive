# IRP and resource ownership in the Rust port

All C line numbers refer to [WinFsp src/sys](../../../target/upstream/src/sys/) at `93fc2de704c286e26fec65e571a521d780bb7bea`. The Rust rules below are design recommendations. No runtime validation is implied.

## Fresh dispatch versus retry

- **Preserve the fix.** After the MUP bypass, clear the entire `Tail.Overlay.DriverContext[2]` on incoming reads and writes **before** propagating top-level flags. Never inspect or free the previous value. The worker calls the transfer routine directly with `CanWait = TRUE` and retains the request. Keep these entry points separate. (`driver.h:231–253,790–841`, `wq.c:138–175`)
- Slot 0 holds the timestamp, 1 the processing hash link, 2 the 16-byte-aligned request plus local bits 0–1 and inherited bits 2–3. Reserve 3 for the cancel-safe queue (CSQ) or its processing equivalent. Keep the request pointer as a raw pointer. Use `.addr()` to read bits and `.map_addr()` to change them. When installing a request, derive the result from the **new** pointer plus the saved flags. Mask all four bits before testing for null or dereferencing. (`driver.h:790–841,1060–1086`, `ioq.c:169–205`, [WDK CSQ insertion][csq], [Rust pointer provenance][ptr])
- Save and restore the thread’s top-level value. Distinguish null, FSRTL markers and actual IRPs before access. Fast I/O inherits Main, other nonzero markers inherit Full. For a parent IRP, preserve the kernel-range, type, stack-location and valid matching file-context checks before inheriting `parent.local | parent.inherited`. (`callbacks.c:303–342`, `driver.h:237–246,285`, [WDK top-level values][top])

## Who may complete the IRP?

Represent completion authority with a non-copyable token over a borrowed raw IRP. Consume it on handoff or completion. Avoid a lasting `&mut IRP` across callbacks and queue publication. Keep thread-local guards on their originating thread. Require a synchronization and lifetime argument for each unsafe `Send` or `Sync` implementation. (`driver.h:254–309`, [Rust aliasing and races][ub], [Send][send], [Sync][sync])

| Transition | Ownership rule and C evidence |
|---|---|
| Dispatch → worker or callback | Mark pending before publishing work or deferring a write. Return pending even if completion races the return. Oplock preparation releases resources before waiting. Its completion posts work or completes failure. For FSRTL byte locks, the ignore bit suppresses a second completion. `wq.c:100–175`, `write.c:313–323`, `file.c:2844–2872,2476–2508`, `lockctl.c:68–76`, [WDK pending rule][pending] |
| Dispatch → pending CSQ | Successful insertion relinquishes access. On rejection the caller handles the error. Best-effort bypasses capacity and expiry, still respecting stop. Only the remover or CSQ cancellation callback takes ownership. `driver.h:269–282`, `ioq.c:237–257,307–311,582–599`, [WDK cancellation][cancel] |
| Pending → prepare → processing | Prepare may repost or fail. After copying the request, cancel the held IRP if stop prevented processing insertion. Match a nonzero response hint by removing the live entry under the queue lock. Ignore misses. Never reconstruct a dereferenceable pointer from the wire integer. Address equality alone cannot distinguish reuse. `iop.c:129–135`, `ioq.c:187–205,313–382,673–681`, `volume.c:1082–1114,1195–1246`, [Rust provenance][ptr] |
| Processing → retry or completion | Preparation retry posts best-effort. Completion retry saves an owned response copy when needed and wakes a waiter. Preserve count limits and the first-repost boundary to avoid spinning on one request. `iop.c:350–389`, `ioq.c:693–729`, `volume.c:1116–1137,1264–1268` |
| Terminal path | Reset runs the old finalizer, clears context and installs its successor. Delete runs the remaining finalizer and frees response, work item and original allocation. Clear the request, save the device, apply the exact status/information rules, complete once, then release the acquired device reference without touching the IRP again. Driver-created WORK IRPs have a separate freeing completion routine. `iop.c:177–210,243–325`, `volume.c:1630–1643`, [WDK completion][complete], [MDL ownership][mdls] |

## Locks and teardown

- **File resources.** Resolve streams to their main node. Compute `requested & !inherited` for Main (1), paging I/O (2) or Full (3). Acquire Main first, roll it back if paging acquisition fails, record local bits only on success and release in reverse. Cached reads/writes take shared/exclusive Main respectively. Noncached transfers use Full. Preserve the read’s release, exclusive flush and shared reacquisition, and the write’s exclusive flush/purge. (`driver.h:1665–1670`, `file.c:192–207,399–515,555–607`, `read.c:224–230,351–400`, `write.c:254–265,454–504`)
- **Cross-thread release.** Acquire ERESOURCE at or below APC_LEVEL with normal kernel APCs disabled. Track thread ownership separately from transferred ownership. C tags the stable request address with `| 3` and checks current ownership during release. The WDK restricts operations after transfer to `ExReleaseResourceForThreadLite`. Record a successful transfer explicitly, release with the identical token and keep storage alive through return. Preserve filesystem entry/exit around cancellation. (`file.c:535–607`, `iop.c:327–348`, [shared][shared], [exclusive][exclusive], [owner transfer][owner], [release][release])
- **Queue concurrency.** One spin lock protects lists, counts, hash and stop state. Restore saved IRQL before completion. Keep locked code and data resident. C wires cancellation to pageable cleanup. Since CSQ callbacks must tolerate DISPATCH_LEVEL, defer pageable finalization to a passive worker when necessary, retaining the IRP and device. (`driver.h:985–1008`, `ioq.c:294–310,386–402,457–474`, `device.c:360–361,529–583`, `iop.c:327–348`, [CSQ][csq], [spin lock][spin], [completion][complete])
- **Shutdown.** With `FSP_IOQ_PROCESS_NO_CANCEL`, ordinary cancellation and expiry apply to pending entries only. STOP0 rejects new work and wakes waiters without draining. Wait for user dispatchers to exit before STOP drains all three queues and releases mappings. Keep device references non-resurrectable. Cleanup unlocks file access, close deletes the descriptor before dropping the node reference. (`driver.h:985–987,1772–1783`, `ioq.c:159–205,535–580,660–670,693–703`, `volume.c:1328–1348`, `device.c:234–271`, `cleanup.c:89–111`, `close.c:81–108`)

## User memory and exception boundaries

- Before posting ordinary transfers, reuse existing MDLs or probe and lock once using requestor mode. Reads need write access, writes need read access. Free an unattached MDL on failure. Leave attached MDLs to the incoming IRP’s completion path. Locking pages grants no Rust exclusivity. Avoid borrowed slices over externally mutable data. (`wq.c:37–55`, `util.c:642–668`, [probe][probe], [MDLs][mdls], [Rust slice requirements][slice])
- Distinguish process-buffer cookies from safe MDLs. Check reported lengths before copying, preserve read copy-back and write mapping protection, unmap in the original process, detach, drop the process reference, then release the resource owner. (`read.c:469–575,610–673`, `write.c:567–658,709–772`, [WDK unmap][unmap])
- **All-Rust prerequisite.** Demonstrate a kernel exception boundary for probing and user mapping, including failure cleanup. Both DDIs require structured exception handling. Rust panic catching provides no such guarantee. Audit oplock status raising as well. (`util.c:642–685`, `file.c:2844–2862`, [probe][probe], [mapping][map], [Rust FFI unwinding][ffi])

[ptr]: https://doc.rust-lang.org/core/ptr/index.html#strict-provenance
[ub]: https://doc.rust-lang.org/reference/behavior-considered-undefined.html
[send]: https://doc.rust-lang.org/core/marker/trait.Send.html
[sync]: https://doc.rust-lang.org/core/marker/trait.Sync.html
[slice]: https://doc.rust-lang.org/core/slice/fn.from_raw_parts.html
[ffi]: https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding
[top]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-iogettoplevelirp
[csq]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iocsqinsertirpex
[pending]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iomarkirppending
[complete]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-iocompleterequest
[cancel]: https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/cancel-safe-irp-queues
[spin]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-keacquirespinlock
[shared]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exacquireresourcesharedlite
[exclusive]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exacquireresourceexclusivelite
[owner]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exsetresourceownerpointer
[release]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-exreleaseresourceforthreadlite
[mdls]: https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/using-mdls
[probe]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-mmprobeandlockpages
[map]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-mmmaplockedpagesspecifycache
[unmap]: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-mmunmaplockedpages
