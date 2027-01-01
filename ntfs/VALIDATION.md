# ZstdDrive 0.4.1 busy-file validation

The [retry tests](filter/src/retry.rs) advanced a simulated clock through 512 consecutive failures. They checked the first 1–2 second delay, each doubling, continued variation at the 30–60 minute cap, and the saturated attempt counter. Other checks covered duplicate notifications, independent paths, policy removal, capacity reserved for new notifications, and distinguishing file contention from deletion and permission failures.

The [isolated VHDX workload](guest-test.ps1) held a read-only handle open across the initial scan and two background retries. The driver compressed the file on retry three after the reader closed. The source digest matched. The driver reported one scan, zero close notifications and zero errors. The retry queue emptied without a GUI process. The one-hour limit was checked with simulated time.

For the second file, a reader remained open after the writer closed. The driver deferred compression and retried successfully after the reader closed. Both files matched their original bytes with no additional scan needed for recovery. Across these cases the filter reported five retry attempts and zero dropped retries. Two manual rescans of an incompressible file left the driver write count unchanged at 45,549 bytes. A separate 125,096 ms idle interval added no scans, driver data writes or status file.

The workload also passed compression and restoration, random I/O, concurrent cache invalidation, VHDX reattachment and offline recovery. The guest stayed on the same boot through driver removal. Both archived images matched the SHA-256 values recorded by the guest harness.

| Release artifact | SHA-256 |
| --- | --- |
| 0.4.1 ZIP | 090C94BFDED65C824269C52C02E1CB380146C423D901973CAC4FBC028E71A502 |
| ZstdDrive.exe | 1EFCA3401393D1EE8E58F6CB20A3E4063D86526136B92AA7F60AEDD9A74ADE07 |
| Signed ZdFilter.sys | 914957ADE635B1A50C658A4964803C0DEB114F9CAA98C5944672C2129242BB12 |

# ZstdDrive 0.4.0 lab validation

On 1 January 2027 the [Hyper-V workload](guest-test.ps1) ran on a fresh 2 GiB NTFS VHDX in the original Tiny11 guest with its network adapter disconnected. The signed filter and controller were copied into the VM and checked by SHA-256. Results on this fixture do not establish production safety. Historical 0.3.x timings below used a different architecture.

| Check | Observed result |
| --- | --- |
| Rejected compression | Two manual rescans rejected the same incompressible file twice. Driver file writes stayed at 30,366 bytes. No compressed stream remained on the rejected file. |
| Idle beyond the former two-minute interval | 125,123 ms with zero additional scans, rejected candidates or driver data writes. No disk status file appeared. |
| Shared memory | A read-only mapping observed three complete publications over 3.3 seconds with the controller closed. The dashboard polling check also rejected an incomplete generation. |
| Identical overwrite | A 4 KiB write spanning two blocks issued zero driver data writes and preserved the SHA-256 digest. |
| Autonomous access | Files compressed after close. A tagged read matched the source without a resident app. The files survived VHDX reattachment. |
| Cache and concurrency | 60 overwrite rounds, 32 writes racing three readers, and 6,000 reads across cache resizing passed. Repeated 4 KiB reads took 192.16 µs with caching disabled and 2.24 µs with a warm cache. |
| Recovery and shutdown | The restore snapshot recorded 13 restores and zero errors. Offline recovery matched the source after filter unload. The guest stayed on the same boot through service removal. |

The write counter measures bytes the driver requests through its NTFS data-write wrapper, including work that never commits. It excludes filesystem metadata, journaling, background system activity and physical SSD write amplification. File data, changed index regions, recovery headers and explicit restores still require writes.

An early candidate failed to create the shared section and the guest crashed during unload. The corrected driver passes the security descriptor in the appropriate object attribute field and preserves the initial kernel thread APC state. The driver below was rebuilt after those fixes.

| Image | SHA-256 |
| --- | --- |
| Local lab ZIP | AE54E7F0239393B656CE7447B044ACFFF230B267B6DC842B43B2BAF6AA1ABEE3 |
| ZstdDrive.exe | 2D48EE2D6A23414AD1A35F6DEB141FAB0C482A55A0A6CC1B0327DA4346F16C64 |
| Signed ZdFilter.sys | 63AA63311FBE01041DB52673B68A0EFA4ECA7AE4879F78DFB9EF4D6BBF784830 |

# ZstdDrive 0.3.2 validation

The release ZIP passed the [Hyper-V workload](guest-test.ps1) on 31 December 2026. The test used a fresh 2 GiB NTFS VHDX on the original Windows 11 x64 guest, backed by a Samsung 990 PRO 1 TB NVMe SSD. The host never loaded the driver. The guest stayed on the same boot and the harness detached the scratch disk, removed the service and deleted the temporary signing key.

| Tested artifact | SHA-256 |
| --- | --- |
| Windows x64 ZIP | `10613BA05F440124D0E7DA9A24C55510267A1F6EBF7C8C1150AA85AD77511B18` |
| ZstdDrive.exe | `677611DAF378C27EEEBA6DA56A666A37F21629704D6F60B50652AD2D09ABE9C8` |
| ZdFilter.sys before signing | `D851080A1F3A97675CAD7009B10110C80A0AEA9F192B4887C626042E6FF5D6FC` |
| Guest-signed ZdFilter.sys | `1FF37C3A0A073AC47884B7244B24C211C19F9EBA784824B1A9B6AF6D983E32B6` |

## Windows interface

The dashboard and tray menu were exercised separately on the Windows desktop in an isolated profile. The [tray smoke check](tray-test.ps1) sends native window messages. It checked caption and resize hit regions, double-click maximize and restore, minimizing, close to tray, relaunch, Explorer folder handoff, taskbar recreation, the custom tool window, disabled Scan, Escape, repeat invocation, Settings, an online scan request and Exit. It used a synthetic heartbeat and tray callbacks rather than a physical click in Explorer. The release caption controls also passed individual pointer checks.

A controlled red/blue backdrop test exposed an opaque presentation path during development. DirectComposition then preserved the tint over both colors and blurred a striped test surface. The solid setting produced the same background color with both surfaces. The README captures show the release UI over a controlled background with recorded guest telemetry. The interactive UI was tested on the host, while the extracted worker and filter were tested in the guest.

## Storage results

The [0.3.2 measurements](../assets/benchmarks/0.3.2.json) use the same buffered test methods detailed below. Cache-off and warmed medians were 143.73 µs and 3.30 µs per read. All 5,120 warm requests avoided the worker. The paired 16 MiB trials measured 71.20 µs plain and 478.40 µs indexed for open and first read, 3.21 µs and 3.43 µs for nearby reads, 4.38 µs and 186.49 µs for scattered reads, and 2,794.70 µs and 8,541.80 µs for open, write and flush.

The guest also passed 60 overwrite rounds, 32 writes with three racing readers, 6,000 reads during cache reconfiguration, folder inheritance and overrides, append, shrink and growth, restart, VHDX reattachment and recovery with the driver unloaded. These are isolated test results. Production signing, broad hardware coverage and memory mapping remain outside this validation.

# ZstdDrive 0.3.1 validation

On 31 December 2026 the Windows x64 release archive passed the [guest suite](guest-test.ps1) in an isolated Windows 11 Hyper-V guest. The test verified the copied ZIP, extracted it in a new folder, checked both binary hashes, signed only the guest driver and attached it to a fresh NTFS scratch VHDX. The guest stayed on the same boot. The harness detached the disk and removed the service, temporary certificate and private key. All four worker error logs were empty.

| Tested artifact | SHA-256 |
| --- | --- |
| Windows x64 ZIP | `BF9C1B43F95FE548A8AAE91A5E733E8C7A494EB50E96FEFFA03D178BE11E5769` |
| ZstdDrive.exe | `058E2AD9DB12F3CBE5E86BF249BD6524EF613E23A8FCED1CA8EF13F72650E0C7` |
| ZdFilter.sys before signing | `6BEA5AB0A01925157FDBEA76B08E891BDC08648C86068E309D57E20D0A55FF37` |
| Guest-signed ZdFilter.sys | `D47BBF49EA64BC50BD39695445E4245FD064D5E534D7612C9BD0D91ACCE51FA9` |

## Performance

The Hyper-V virtual machine's base disk and checkpoint files were on a **Samsung 990 PRO 1 TB NVMe SSD**. The guest created the 2 GiB NTFS test VHDX inside its own system disk. The results measure application latency through both virtual disk layers.

The [measurement file](../assets/benchmarks/0.3.1.json) records all five cache samples in each mode and the median paired results. Both tests used queue depth one and buffered Windows I/O. No OS cache purge was attempted.

- [Cache trace](guest-cache.ps1) — Each of five passes issued 1,024 reads of 4 KiB through a single handle, cycling through 64 blocks. Timing excludes opening and warming. The median of the per-pass averages was 122.25 µs with caching disabled and 2.21 µs with the 512 MiB driver cache warm. All 5,120 warm reads hit the driver cache and required zero worker reads.
- [Offset trace](app/src/offsets.rs) — Five alternating pairs of plain and compressed 16 MiB files on the same filtered volume. Timers excluded fixture creation, initial packing and verification. The first read included opening the file near EOF. Nearby and scattered values are per-read averages over 256 and 64 requests respectively, followed by a median across trials. The write included opening, updating 4 KiB across a block boundary and flushing. The file retained its compression tag.
- [Sequential benchmark](app/src/engine.rs) — Three 16 MiB passes per thread count. Median compression including verification was 149.83 MiB/s on one thread and 207.67 MiB/s on four threads. The indexed payload occupied 95.83% of this fixture's logical length. The overview screenshot shows a separate, deliberately repetitive workload.

| Operation | Plain NTFS | Indexed Zstd |
| --- | ---: | ---: |
| Open + first read | 42.90 µs | 324.40 µs |
| Nearby read | 2.57 µs | 2.49 µs |
| Scattered read | 3.42 µs | 152.25 µs |
| Open + write + flush | 2,467.30 µs | 7,158.90 µs |

## Correctness and desktop checks

- The guest checked exclusive global and folder rules, switching between modes, restoring global inheritance, recursive scans, live writes, access to previously compressed files, and full restoration.
- Three readers raced 32 writes. All 240,846 reads entirely within stable generations matched. Other checks covered 60 overwrite rounds, 6,000 reads while resizing or disabling the cache, LRU eviction at 1 MiB, offline access protection, append, growth, truncation, zero-filled gaps, worker restart, VHDX reattachment and independent recovery.
- The [Windows tray smoke test](tray-test.ps1) used an isolated profile. It exercised close to tray, restore, relaunch, Explorer folder handoff, taskbar recreation, the native popup, navigation, hidden status refresh, scan and exit. It used posted tray callbacks and a synthetic worker heartbeat. The guest ran the worker, with the dashboard screenshots rendered separately using recorded guest telemetry.
- These results cover a test-signed build in a disposable guest. They do not establish production readiness or memory-mapped file support.

# ZstdDrive 0.3.0 shared cache and policy validation

The [cache workload](guest-cache.ps1) and [full file suite](guest-test.ps1) passed on 31 December 2026 in the original isolated Tiny11 Hyper-V guest. The test used a new 2 GiB NTFS VHDX. The host harness stored the log under `ntfs/target/NTFS-752fafcf-b7b4-4503-add3-7d0ca9034387/run.txt`.

| Tested image | SHA-256 |
| --- | --- |
| ZstdDrive.exe | `4B8B5AA50A4C8AB143327E2F5FDA4E1248E281FB13350600C83B2795C11FEEAF` |
| ZdFilter.sys before signing | `977CD9562EDECC26D2C0FEEED0CB00E3D0AF7C959737B524C4B4143D38CCD0CF` |
| Guest-signed ZdFilter.sys | `75D1385066C3819B36FD288A5EC41FA841048050E7E493D5FF09896F131122A4` |

### Cache effectiveness

A single timed pass read 1,024 buffered 4 KiB regions cycling through 64 distinct blocks on the same compressed file. The disabled run averaged 127.46 µs per read. After warming those blocks, the enabled run averaged 2.26 µs and sent zero read requests to the worker. This measures reuse of an already cached 4 MiB working set. Scattered first touches still required a worker request and averaged 167.91 µs in the median of five separate 16 MiB trials. The first open and read in that benchmark took 429.8 µs.

### Invalidation and correctness

- The guest used the 512 MiB default with old settings. Six reads on reopened handles reused the driver cache. A forced 1 MiB limit held 16 pages and evicted the least recently used page while preserving a recently used page. The test did not fill the full 512 MiB budget.
- Sixty overwrite rounds checked data through existing and newly opened handles. Tests covered complete blocks, one-byte edits, cross-block writes, multi-packet writes and isolation of unrelated files. Three readers raced 32 writes. All 137,890 reads that began and ended within a stable generation matched it.
- A handle held open across disable, an uncached mutation and re-enable observed the changed bytes. Four handles verified 6,000 randomized reads while the cache was resized, disabled and re-enabled. The cache reported 144 rejected fills by that stage. The test also exercised deletion and recreation at the same path, append, truncation, zero-filled growth, worker restart, VHDX reattachment and unflagging. At final folder removal there were zero active roots, zero valid cache pages and zero worker errors.
- Global inclusion, exclusion priority, extensionless files, case-insensitive matches, two simultaneous roots, independent folder overrides, explicit empty exclusions, inheritance, recursive scans, new writes and recovery after rule changes passed. During development, restoring a root left the live list stale. The worker now reloads against the previous list. The test waits for the completed scan count before checking nested files.
- Thirteen local Rust tests passed, including a 20,000-step LRU comparison, in-flight fill rejection and headless dashboard interactions that saved and reloaded cache and folder settings. Both workspaces passed formatting and Clippy checks with warnings denied. The guest ran the release executable as a worker. An interactive guest UI session was not tested.
- The guest stayed on the same boot and the harness removed the test driver and signing key. Secure Boot remained off and test signing on in the guest. The driver was never loaded on the host. This remains a disposable-VM build with the [documented I/O limits](README.md#random-access).

## Earlier indexed I/O baseline before the shared cache
On 31 December 2026 the release worker and x64 minifilter passed [the guest workload](guest-test.ps1) on a new 2 GiB NTFS VHDX in the original isolated Tiny11 Hyper-V guest. The filter attached only to the scratch volume. The host did not load a driver.

| Final image | SHA-256 |
| --- | --- |
| ZstdDrive.exe | `19F817CF1AE547A86E04071E10BE1CA9A6D8CCF5B3E7B35550335BF0DA8BFFD3` |
| ZdFilter.sys before signing | `E8156CC1404596C6FB94BC9A787CFAA8028882CFA8ECB4FB256C1155D56B60C4` |
| Guest-signed ZdFilter.sys | `65CE64B8E84668A4EBA72E44ECCD842B175A8824100AA4A7C062A37603859FC5` |

## Buffered 4 KiB access

The [offset benchmark](app/src/offsets.rs) alternates plain and compressed trials on identical freshly flushed 16 MiB inputs on the same filtered volume. The plain file remains an ordinary untagged NTFS file. Each column reports the median of five runs at queue depth one. Setup, initial packing and comparisons are outside the timers. Windows caches were not purged. These are application latencies in a VM.

| Operation, microseconds | Plain NTFS | Indexed Zstd | Previous whole-file path |
| --- | ---: | ---: | ---: |
| Open and first read near EOF | 72.50 | 414.20 | 50,721.90 |
| Nearby read, mean of 256 on the same handle | 2.46 | 2.72 | 2.85 |
| Scattered read, mean of 64 on the same handle | 4.29 | 140.68 | 4.30 |
| Open, overwrite across two blocks and flush | 2,476.70 | 8,452.30 | 57,352.30 |

The first two columns come from the final paired run. The last column is a separate run of the same trace with the original filter and worker plus benchmark instrumentation. Its paired plain results were 70.70, 2.40, 3.74 and 3,861.10 microseconds respectively. The old path had already restored the entire file for the two open-handle read rows. It repacked the file before the timed write. The indexed file kept its tag across reads and writes. The benchmark verified all sampled bytes and read back the complete file after four overwrites.

The first indexed implementation reopened the alternate stream and revalidated the index on every miss. Scattered reads averaged 266.24 microseconds per operation at the median trial. Reusing the validated stream and index brought that to 140.68 microseconds. A scattered miss still requires a kernel-to-worker round trip and a block decode. Nearby reads can hit the per-handle window.

## Sequential benchmark

Median MiB/s over three 16 MiB passes per setting. The payload including index occupied 95.83% of the logical size of this deterministic input.

| CPU threads | Flushed plain write | Initial compression and verification | Indexed open and sequential read |
| ---: | ---: | ---: | ---: |
| 1 | 826.1 | 133.3 | 519.0 |
| 4 | 901.7 | 181.3 | 549.6 |

## Correctness and limits

- Existing and newly closed files compressed. Unicode paths, case variants, an excluded MP4, a small file, hard links, incompressible data and timestamps passed. Allocation on a separate deliberately repetitive 8,388,620-byte file went from 8,392,704 bytes to 20,480 bytes across both streams. The unnamed data stream occupied zero bytes.
- An ordinary read failed with the worker offline. After VHDX reattachment the three initial hashes matched `AF0F63D899561540729B77EDE4DE241B03C6107CF8A09609420C2378AD00C7D5`. The files retained their tags. The worker recorded 387 read requests and zero whole-file restorations at this point.
- A second handle wrote across a 64 KiB boundary while the reader remained open. Its next read saw the change. The test truncated the file to 131,073 bytes, grew it to 262,153, then wrote at offset 327,689. It verified every byte and the zero-filled gap after restarting the worker and again after explicit folder removal. Append, near-EOF short reads, reads at and beyond EOF, and offline recovery with the driver unloaded also passed.
- During development a shared receive wait timed out, and a later test rejected the allocation-size step of SetLength. The final run used separate overlapped receive events and handled both file length and allocation size. It finished with no worker errors. Eight Rust tests passed, including unrelated-block corruption, unchanged index entries and a simulated torn header. Formatting and Clippy passed with warnings denied.
- Guest Explorer registration and removal passed. The guest stayed on the same boot during the workload. The test detached the VHDX, removed the service and temporary signing key, and verified guest Secure Boot off and test signing on.
- The guest exercised the worker in the release GUI executable. The updated benchmark panel was not driven interactively in the VM. This run does not qualify memory mapping, concurrent writer stress, low-space or actual power-failure recovery, Driver Verifier, production signing or host volumes.

The harness saves the complete logs in the ignored `ntfs/target/NTFS-*` directories. The final run was `69cd5595-be06-4587-a5e6-ab044df46de1`. The whole-file comparison was `1c579488-1366-4039-a13f-a4b451efc6d9` and the first indexed comparison was `be2fa049-04f5-4e7c-a89b-05bc846a76d0`.
