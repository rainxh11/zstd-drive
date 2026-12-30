# Host results

## Windows boundary

Windows 11 Pro 26300 x64, medium integrity, stable Rust 1.99.1 MSVC, VS Build Tools 17.14.37, SDK 10.0.26100.0, LLVM 23.1.7. WinFsp 2026 2.2.26323.ada6de1 registered DLL, winfsp 0.13.3 and winfsp-sys 0.12.2 with 2.1 headers. Cargo.lock SHA256 A3A9AF0579E860F49E85498BA3F641CC3BBA74B90DA88122DC9F4DBEA947A2D5. No random input.

- scripts/build-memfs.cmd with the winfsp-sys lib directory compiled upstream v2.1 ddca7bd5481857a65ba552f643b8776fd070836f to target/memfs.exe. Sample execution pending.
- Plain build first failed to locate windows.h. Dot source scripts/dev.ps1 for process-local include paths. cargo build, cargo test --workspace, cargo fmt --check and cargo clippy --workspace --all-targets -- -D warnings passed. Empty host unit test binary has an unused delay import linker warning.
- scripts/probe.ps1 passed on Z:. Read-only file SHA256 793467143CF0FE6B0D317319766DBE66A3038709461B1A46D658D04C2D12008D matched in two PowerShell processes. Explorer shell namespace returned 14 bytes. Anonymous token could not resolve the session letter (error 3), so the harness also opens the device path directly and requires access denied. Occupied mount failed and original stayed readable. Teardown removed mapping. Missing DLL covered by unit test. Interactive Explorer GUI and separate signed-in user pending.
- WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. See https://github.com/winfsp/winfsp/blob/v2.1/License.txt for GPLv3 and conditional FLOSS exception. Rust bindings LGPL-3.0-only. No proprietary distribution approved or runtime bundled. Review commercial terms and relinking requirements before shipping.

## Portable engine after 8eb2453

Same host. SHA256 523D9DE436AA2363AE812EDF25CDEAD14F70866F52CFEE5DE66C6D13508FEE01. cargo test -p zd-codec -p zd-store, cargo test -p zd-core --test engine, cargo run -p zd-tests --bin sequence -- --freeze and cargo test -p zd-tests passed. SQLite 3.55.0. Raw and compressed chunks seed 231, 150 model steps seed 47, seven injected precommit failures, 5 GiB sparse EOF and two chunks, unclean recovery, checksum and unknown version rejection. Seven subprocess steps with independent full check after each. Preserved fixtures/v1.zdrive. Repeat sequence without --freeze. Windows ordinal fixture from scripts/case-table.ps1, SHA256 055DB9B3192F55526990E94FB865084C9EB0C9E12069F5371DD0C7AE1825EEC3.

## Foreground mount after 443f224

Same host and runtime, lock SHA256 6A7CD370496138A0EC4602B0DA07E0B41C921CEB9823B2C7CC3EF812A127933B. cargo build --workspace and scripts/smoke.ps1 passed. Evidence under %LOCALAPPDATA%/ZDriveTests/evidence/ada16f8f-1984-421d-9772-3bacd2e93d13. Random seed 231. Enlarged logical quota to 6 GiB for 5 GiB sparse sentinel, no physical exhaustion. Two full checks after stop, six chunks, five nodes, zero orphans. Flush twice, five writes. 159744 main + 262144 WAL + 32768 SHM = 454656 allocated bytes at snapshot. Initial run used GetCompressedFileSize which returned length for an ordinary log. Repeated with FILE_STANDARD_INFO.AllocationSize. CLI offline export on golden volume succeeded.

## Windows matrix after 876989a

Same host, runtime and lock. scripts/matrix.ps1 compared 65 files after mapped writes, truncate/regrow, append, replacement, deletion and parallel temporary files with NTFS, both live and remounted. Seed 47, evidence 1a3b66c1-b360-48f8-aee6-ea4d34f4668d. Use NullString.Value for unnamed mappings in PowerShell.

scripts/upstream.ps1 with release 2.2.26323 x64 --external --resilient passed 38 cases. 40 skips in results/upstream.txt. Run ce1527f8-0a80-45bb-a483-7d5f8ce84567 ended with empty root, zero orphans. Prior failures and repro case names in execution order

- create_test nonempty DELETE_ON_CLOSE latched error, f0750e7f-c32d-48b5-b6a2-1bb1987b0025. Preserve nonempty directory without deletion approval. Keep the latch after actual approval.
- create_fileattr_test delete failed after readonly cleared, 5babd866-579c-4f1d-9f1b-c618d5e0c8f0. Zero is a valid attribute reset. Only UINT32_MAX means unchanged.
- getfileinfo_test returned incorrect preserved path, 252dfa46-6bb1-4251-8ea4-ff74930e6077. Supply normalized spelling from stored ancestors.
- getfileattr_test and delete_access_test require custom ACLs, rejected with error 50 in 7fc9d1ff-dcac-48dc-95c7-1f656ec8f461 and 300bf23d-6203-468a-8d37-f28f7d0ba95e. These are capability exclusions.

## Recovery and scratch after 72b13a3

Same Windows runtime. Lock 5BEE708BC08A7807B92A7E1AE7F84E903FB9EE2E9B17BC2EA2259DD95A79E079. Debug-only writer VFS and hook supervisor. cargo run -p zd-tests --bin campaign -- io verified WAL growth full (112), write/sync/checkpoint (1117) and denial (5), seeds 231–235. First growth trial recycled existing WAL space. Test now truncates the fixture log before arming and requires a hit. Evidence campaign-0455abd8-4a55-43e5-b5f3-29594ad2b6e8.jsonl under %LOCALAPPDATA%/ZDriveTests/evidence. Same command with kills verified 100/100 retained-handle kills, seeds 231–330, campaign-93a26aad-5829-4bf1-9380-cb3e4ea17273.jsonl. Before and after each of chunk and EOF 9 times each, rename, commit, checkpoint and close 8 times each. Independent flush records and fresh-process full checks. No host reset, power-loss or kernel-failure claim.

- scripts/quota.ps1 passed on c3e8994c-d5b9-4baa-a671-e666bae3229f, seed 912. Busy unmount refused. CLI waits for the actual host exit status.
- scripts/scratch.ps1 run ddda085d-728a-41ed-be5b-fc23b949393a built successfully, but launching from Z: failed with Windows 1005. Reproduced by scripts/upstream.ps1 -Cases exec_test (6bef14a0-df33-4d5d-bf04-9667d26e967e), unchanged with AllowOpenInKernelMode, reverted. Direct execution remains failed. No global mount or machine changes. Verified the same bytes via NTFS. Run 3cab0044-07e6-499f-b636-b4a103e587ca passed two extraction, parallel build, hash comparison, staged execution, cargo clean, stop and full check cycles. Keep build scripts and executable targets on NTFS.
- scripts/git.ps1 initially failed index-pack (d6a47614-08d1-4c40-9e04-c6929e0c6990). Reproduced on an open writable file marked readonly before flush. WinFsp enforces readonly on new opens. Preserve already-granted writes. In 8a3d11e4-d6f3-41d4-99dc-afc304a6f0aa, closed pack mappings held contexts and unmount refused. Subsequent unclean exit retained, full check passed. Reopening cleaned files for read lets WinFsp release its standby contexts. Trial 3911d9c5-e5ec-4d65-adad-7d0a648e0626 needed a bounded wait for Close. Run 20f7c42c-2c36-4710-ac85-286c27387268 passed clone, restore, clean status, unmount, remount and byte checks.
- cargo test -p zd-core --test engine passed 8 cases including corrupted image copies, missing chunk manifest contrast, wrong owner and cleanup failure.

## Scaled release benchmark after 7b4c9f5

Same host and lock. AMD Ryzen 5 5600G, 34,137,436,160 RAM bytes, High performance power scheme. C: NTFS about 31.5 GB free. Antivirus status unavailable from Get-MpComputerStatus. Release build with cargo build --locked --workspace --release and a process-local CARGO_TARGET_DIR on C:. scripts/bench.ps1 -Count 128 -Seed 231. Series 5c24ba2c-441e-4c97-9c87-986e52c2e941. Test harness in this commit. Installed passthrough.c SHA256 42CB573981497D222D31E2C45EA342EC4092432833BBE8C965ABA15B38F29E7B.

36/36 fresh targets verified. One warmup then five randomized repetitions per condition, OS cache uncontrolled. See results/trials.csv and results/summary.csv. Dataset of 128 synthetic files with sizes 0–32 KiB, one in four incompressible, 2,104,532 initialized bytes. Timed create, write, sync and close only. CPU includes client and host when mounted. Memory columns sample the host or the single client every 10 ms. WAL sampled per file, closed main file size for mounted ZDrive, file allocation for controls, no estimate for missing host I/O counters. No write amplification claim. Final Zstd container 667,648 bytes. Warm per-file durability took substantially longer than plain NTFS. No caching or batching introduced. No go for daily builds. Large metadata, concurrent I/O, representative scratch, sweep and unseen-corpus trials pending.

scripts/native-probe.ps1 compiled the WinFsp 2026 SDK memory sample with bounded owner-only mount and reproduced upstream exec_test error 1005 independently of ZDrive. Direct execution remains unsupported on this session drive.

## Package candidate after 73438d6

Same Windows host, SDK, runtime and lock SHA256 5BEE708BC08A7807B92A7E1AE7F84E903FB9EE2E9B17BC2EA2259DD95A79E079. Repeated cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings (debug and release), cargo test --workspace --locked, sequence and cargo build --workspace --release --locked. All passed. The empty mount test target emits LNK4199, while the actual host imports the DLL with delay load.

- After adding a write latch for ambiguous commit failures, repeated campaign io (2163ae60-1fce-4e3f-b238-651b736fbf36) and kills (c4d580e1-e2dd-4ef2-b7f2-7fc8e5b37040). All 5 injections and 100 kills verified using the same seed ranges and point counts. These are debug instrumented processes. Release builds exclude the hooks.
- Release repeats passed smoke 5e9d5472-49f5-46bd-887c-51a38037446a, quota b885b6df-f666-4237-b2d2-3e4e500d4896, git 78fdd6fa-b973-4a25-b12a-22767d6e15c2 and staged scratch 9e1bb875-18df-4d7e-be8c-a249d5d4bb88. Debug repeats passed matrix b8a0c388-ecb8-4e2d-bd58-98255b751d47 and 38 upstream cases b9f37c73-65b3-404f-9c0d-f2e8cb14a0e6. Of the 40 omitted upstream cases, exec_test separately failed as documented above.

## Final host verification of 5058a25

No production binary changes in the following tests. Same SDK, lock and runtime.

- scripts/package-test.ps1 verified the release manifest, two parallel installation slots of this version, rollback rehearsal, existing-file refusal, offline export bytes and nonrecursive removal. The surviving volume hash matched in 709bd101-e0ef-43c7-99e0-013df4c2bfbd.
- Packaged foreground zdrive mount and recovery copy passed in d494557c-268b-4f95-9d8f-77bf0c344664. Rejected an offline lock conflict and incorrect unmount UUID. Read-only SQLite inspection can create an empty WAL and SHM when the parent permits it.
- scripts/names.ps1 verified 2,048 mixed-case Latin/Arabic names and two simultaneous append-only writers before and after remount. Evidence ae7f047c-836d-4413-bed3-f064ffa61676. CompareStringOrdinal matched all 400 ordered pairs including Turkish I, combining and supplementary characters.
- Expanded upstream subset passed 42 cases in 3598ed10-7c59-4b0f-b5a0-cdbdc4e95bc2 including standby, flip-flop rename and directory notifications. The 36 exclusions in results/upstream.txt include the separate exec_test failure. Repeated cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings and cargo test --workspace --locked (12 passed). No test drive left attached.

## Host qualification after 5b4630e

Same Windows 11 Pro 26300 x64 host, WinFsp 2026 2.2.26323.ada6de1, SDK 10.0.26100.0, stable Rust 1.99.1 MSVC and Cargo.lock SHA256 5BEE708BC08A7807B92A7E1AE7F84E903FB9EE2E9B17BC2EA2259DD95A79E079. All runs used disposable local NTFS fixtures on C: and one session letter. Artifact IDs below are relative to %LOCALAPPDATA%/ZDriveTests/evidence.

- scripts/native-probe.ps1 with the pinned x64 winfsp-tests executable reproduced error 1005. Adding -Mountdev to request a temporary device identity on the native sample changed exec_test to error 2 at ExecHelper. Neither path launched successfully. The host still uses a private local disk drive. No global letter, machine settings or runtime changes.
- scripts/unsupported.ps1 initially observed SetFileSecurityW reporting success for a read-only owner DACL on af92bae6-57a1-4c4c-8d9e-30b9e65e757d. Explicitly returning access denied from SetSecurity fixed that regression. Win32 returned 5 for ACL, 50 for hard link, 1 for symbolic link and 1 for USN query. EA status was 0xc0000010. Extended paths over 260 characters worked and reserved names, trailing space/dot and named streams were rejected.
- Debug campaign io verified six injections, seeds 231–236, campaign-f5b4fecb-46e2-4a4c-9fb7-eb65e8ae5e56.jsonl. The new cleanup case injects a WAL write fault during Win32 deletion, checks the latch and node diagnostic, rejects further mutations, requires shutdown to report failure and verifies original bytes. A successful Win32 delete call alone cannot acknowledge a cleanup error.
- Debug campaign kills passed 100/100, seeds 231–330, campaign-a2c1ca0d-3579-4080-833d-9bab70a3abb1.jsonl with the original twelve point counts. Debug campaign ranges passed 20/20, seeds 231–250, campaign-4c2ec72a-75ff-4c12-af1c-9cb6ac7413d1.jsonl. Five trials each interrupted shrink, regrowth following a flushed shrink, the fifth commit of two concurrent writers and replacement of an existing destination. Each fresh verifier required a whole prefix per writer, no resurrected tail and the expected namespace for its case.

## Measurements at eac9a3c and f90e8de

On the same host, with OS cache uncontrolled, seed 231 and one warmup followed by five shuffled repetitions per condition. No cache purge or reboot. CPU, memory and runtime as above. C: had approximately 31 GB free. Do not infer physical device traffic from process counters.

- scripts/bench.ps1 -Count 128 -Bin <release>, 00060a50-d6af-4b8c-b511-bbe987967940, 36/36 verified. A transient PowerShell drive startup diagnostic in the script caused a parse failure before the run. Removed it in eac9a3c. Refreshed results/trials.csv and results/summary.csv include namespace validation and stat timing. Process write bytes come from GetProcessIoCounters and include non-file I/O. The host_write_bytes field stays empty because device writes were not measured. Median create, write, sync and close time for the corpus was 253.84 ms on plain NTFS, 348.79 ms on passthrough, 1,844.75 ms direct, 1,996.36 ms raw and 2,037.86 ms mounted Zstd. The closed compressed container used 667,648 bytes versus 2,335,528 allocated bytes for NTFS file data.
- scripts/build-bench.ps1 -Bin <release>, 6a899e99-6f19-4603-bcd5-1b68454c4ddb. All 18 rows in results/build.csv verified the same three-package Git tree, offline check, two-job build, leaf edit, incremental build and cleanup. Staged NTFS binaries printed 42 then 43. Cargo reported no hard-link warning. The NTFS and target rows measure target files. The source rows measure only the mounted source checkout. Logical figures are file lengths. The live mounted values include sidecars. NTFS sums per-path allocation and can double-count hard-linked data. No physical savings claim for this build. A local workspace validation also ran during part of the series, so these figures are screening measurements.

| Median milliseconds | All NTFS | Mounted source | Mounted target |
|---|---:|---:|---:|
| Warm Git status | 59.33 | 227.09 | 60.10 |
| Build | 556.67 | 597.41 | 4500.68 |
| Incremental build | 515.75 | 545.44 | 4489.99 |

The target case took 8.71 times the NTFS incremental time. Its median live allocation was 14,413,824 bytes, including a 13,041,664-byte WAL. Warm Git status for mounted sources took 3.83 times the NTFS measurement. Both exceed the proposed cutoffs. Keep daily sources and build outputs on NTFS.

## Release checks at 4fbf973

Same host, SDK, runtime and lock. Ran cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings in debug and release, cargo test --workspace --locked and cargo build --workspace --release --locked. All passed. The empty host test executable still produces LNK4199. Release scripts received -Bin <release>.

- probe.ps1 passed the read-only and collision checks. smoke.ps1 passed on e9be89cf-4963-4437-b6de-29922b905184 with 454,656 allocated bytes, checkpoint 55/55 frames and a 131,072-byte high water mark for callback buffers. matrix.ps1 compared relative paths, lengths and hashes at ten barriers and after remount, be23f4b4-9dd2-4139-9de6-94fde97511f5.
- lifecycle.ps1 passed on 24e63a7b-b6ff-4f6b-a7f9-ef908c4a8047. Two launchers raced on alternate case paths, one mounted. Active rename and maintenance failed. Idle, abandoned and disconnected local control clients did not prevent subsequent stats, clean stop or remount. unsupported.ps1 passed on f2ec679c-9f53-412f-9a87-55b70b14ab2a. paths.ps1 rejected linked main, WAL, SHM and rollback journal paths and a preexisting export destination, 628a48ab-12d0-464e-9801-b0b493115c7a.
- quota.ps1 c897ccf9-c922-48d2-8a32-a7fe2c08893e, names.ps1 83f73798-8842-4476-85d5-9d49956ec35c, git.ps1 c4574261-aea9-45a5-9ff6-c78f189b815f and scratch.ps1 53ecf4a7-b593-4fb5-8393-fd9fb532aebe passed. upstream.ps1 passed 42 cases, with 36 exclusions in results/upstream.txt, 9ede3596-07af-4398-a227-e22378d63f79.
- mixed.ps1 -Seed 231 passed on 75be5150-14c9-4207-8438-2de8d92de943. 14,265,287 bytes of synthetic text, random bytes, imaging patterns and a gzip equivalent. Verified 4 KiB writes at depths 1 and 8, 16 flushes, concurrent reads and enumeration, cooperative reader cancellation, remount, full checks and hash-matched CLI export. 18 reader iterations with a maximum observed 196 ms including enumeration. This does not establish cancellation during a pending kernel I/O.
- package-test.ps1 -Archive artifacts/zdrive-4fbf973-x64.zip -PreviousArchive artifacts/zdrive-023a8ed-x64.zip passed mounted A/B/A interoperability on 9f94159c-6238-4b93-a653-4ec4b936a196, export and tool removal on 40646fb5-e19a-410a-a106-17d8b32866b2. Both are experimental builds of v1. Original and upgraded containers survived removal.

## Parameter trials at 16e4f83

Same host, runtime, toolchain and Cargo.lock. scripts/bench.ps1 -Bin <release> -Sweep -Count 64 -Seed 231 passed 36/36 on a9c26ee9-d9ef-40b6-a53e-59598b4cb83d. results/sweep.csv uses a separate dataset hash because the second file contains one byte. The condition pairs chunk size with level. Each median excludes the initial warmup. Tiny time includes creation, writing one byte, sync and close.

| Chunk | Level | Median corpus ms | Median tiny ms | Closed bytes |
|---|---:|---:|---:|---:|
| 16 KiB | 3 | 1090.13 | 15.65 | 442368 |
| 64 KiB | 3 | 1118.26 | 16.60 | 434176 |
| 128 KiB | 3 | 1140.21 | 17.14 | 434176 |
| 256 KiB | 3 | 1157.47 | 16.40 | 434176 |
| 64 KiB | 1 | 1100.70 | 16.61 | 434176 |
| 64 KiB | 6 | 1104.73 | 14.96 | 434176 |

Ranges overlapped. Retained the original 64 KiB and level 3 defaults. No selected winner to retest. These measurements used bounded synchronous callbacks, a serialized engine and four independent reader connections. They predate the FIFO queue at f119af1. Parallel codec workers, group commit and an application cache were not introduced. These measurements do not qualify daily use.

### Remaining qualification limits

- Launching directly from the private letter remains failed. Running executable replacement, direct Cargo test execution, a separate interactive account, manual Explorer and editor workflows remain unqualified. The shell namespace and anonymous access checks cover only part of that behavior.
- At the end of the trials C: had about 30.3 GB free before reserve. The harness budgets 262,144 bytes per item plus headroom. A single 100,000-file case exceeds the available budget after reserve. Larger flat and sharded trials and 8 GiB workloads with WAL and reference copies were skipped. Mixed, build and allocation figures describe the scaled fixtures only.
- No physical write amplification result, power-loss claim or installer distribution approval. The tests did not change host settings, enable a global mount or access a daily volume.

## FIFO writer and latest candidate

Windows, WinFsp, SDK and Cargo.lock unchanged. f119af1 introduced a bounded seven-ticket writer queue. A callback keeps its own buffer, takes exclusive ownership of state and returns it before waking later requests. SQL executes outside the queue mutex. cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings in debug and release, cargo test --workspace --locked (14 tests), and the locked release build passed. Earlier performance measurements predate this change.

- Campaign 68815199-483f-4c23-8ff3-10c69564854a timed out waiting for BeforeClose at seed 289. The supervisor had not retained the stop reply. The host remained responsive. After verifying PID, UUID and fixture path, a normal stop reached the hook but the debug output pipe was closed. Shutdown reported failure. Independent verification passed. Preserved 0f748fed-90ea-40c6-98c7-5d5395370630 and did not count the failed run. The original timeout cause is unconfirmed.
- 0cf3322 records each stop reply before waiting for a hook and limits the debug pause. Seed 289 deliberately holds the work handle during a stop attempt and verifies busy, then closes and drains. Fresh debug campaigns passed 6/6 io (1d855078-6044-4139-bb94-93fd2227581e), 20/20 ranges (944318e3-4e44-4c6f-9ade-8947ddbcc78d) and 100/100 kills (44751733-a9f4-4f12-b712-30a232f9ce6a). Same seed ranges and hook counts as above. Seed 289 evidence f314fa96-cfe5-47d7-b701-d9f014b64013.
- First release rerun of unsupported.ps1 saw a transient busy reply on 7c51904c-fd24-43e0-9c50-aed8802a579c. Its cleanup retry and both full checks succeeded. 01024e8 fixes the PowerShell helper after a pattern parse failure. Only fixture shutdown retries explicit busy replies for up to five seconds, with identity checks. Production unmount continues to refuse open handles.
- Release rerun with -Bin <release> passed probe, smoke 10a5cf48-e457-4c2d-aae9-61d719098359, matrix ec1954ff-7889-4ba5-bfa3-be3fd8ad8a36, lifecycle cacba07e-693c-4767-b3b6-e845caf0c825, unsupported 60a13944-118d-4207-a339-46108f59563b, quota 1b8266d0-9082-441a-a0d0-3d7abc913152, names 9db5bb9a-d379-40c6-93b1-9106147b43db, git aa3a7c99-80f2-4771-97b8-866fe77fbc43, staged scratch f627824c-bb39-4c89-991d-3c83ab7e8781, mixed 63017ef8-dc1f-42dc-9d93-63301ed1497c and paths 65233a46-cc49-4d63-b88f-9167cb3d29c2.
- scripts/editor.ps1 -Bin <release> saved a file through Git for Windows Vim in silent mode. Explorer Shell CopyHere and remount both matched SHA256 1235F8F435B1D16F7AAC442351F2E29FF1BD2B74652392C4ACCB5EC5565973DA on b5d51928-6a58-4801-9f60-05779ac765f3. No interactive desktop session was automated.
- scripts/upstream.ps1 passed 42 selected cases, 36 excluded, fb79e585-87b1-4c5a-849b-8e8aeda0d11c. Separate -Cases exec_test still failed at ExecHelper with error 1005 on 63779ccc-7281-4711-a0dc-84cc6370b2e5. The stopped volume passed full check. Direct launch and daily use remain unqualified.

## Indexing hints, Shell watches and storage measurements

Same Windows 11 Pro 26300 x64 host, medium integrity, WinFsp 2026 2.2.26323.ada6de1, Windows SDK 10.0.26100.0 and Rust 1.99.1 MSVC. Cargo.lock SHA256 5BEE708BC08A7807B92A7E1AE7F84E903FB9EE2E9B17BC2EA2259DD95A79E079. The golden fixture remains 4F24E08FAEB2A0D0BC30F6BC768C5B18ACB56C3FA2154B81D41600E695767BEF.

- scripts/launch.ps1 exposed an independent CopyFile failure, b2c91b95-9bc7-494b-9b41-5eb48b984f02. scripts/attributes.ps1 reproduced error 50 on a 36-byte NTFS control with NotContentIndexed, f58ebf3e-5253-46f4-b9e5-89ece8f76268. Archive alone succeeded. 22b0118 supports the hint and rejects the encrypted flag. The initial outbound expectation failed on 283cf19a-915d-44b7-87dd-604b8dd22b13. NTFS itself omitted the flag when copying to the evidence directory. The test now checks the stored value before and after remount, and separately compares output to the same NTFS-to-NTFS operation.
- The first metadata run at 49599f7 stopped on two remaining handles, 1a75de91-5507-4c9a-924e-5baeadc45f72. The original controller had exited. LLDB attached to the verified debug host to inspect the control-loop stack. After debugger detach the host was no longer running. The volume was unclean and full validation found only root. Preserved the fixture. The trial is excluded.
- The reduced -Count 8 run stopped with the same count, f0841510-e354-4369-ac1c-1283029cf015. The debug request origins identified both contexts as explorer.exe with access 0x100081 on root. A device query alone left them open. Notifying the Shell for this fixture released both, and ordinary UUID-checked unmount and full verification passed. fe2e182 verifies the current session mapping, Shell process, root identity and exact access before notifying. It waits for Close and restores Shell visibility on failure. No handle is forcibly released.
- scripts/metadata.ps1 -Count 32, fe2e182, 63187bb0-223f-47cc-ad1e-45aab2b842a9, seed 231. All 36 trials passed with fresh fixtures. 23 of 24 mounted trials reached the Shell watch drain. See results/metadata.csv. The preflight skipped 100k, 1M and 5M runs, respectively a38b344c-860e-4437-bd19-793a815ec0f7, 67e1dd16-5ad1-4eda-a0bd-69d58f9aba9a and ad0f4ffa-6185-4d9a-a1a8-fa8c4096bf48, with about 19.3 GB above reserve.
- For each layout the debug host counted successful SQLite main and WAL transfers during directory setup and create/write/flush, before rename and removal. Dividing by 487,079 initialized application bytes gave 3.97× flat and 4.24× sharded with Zstd, 12.16× and 12.44× raw. NTFS records successful payload bytes only. No NTFS metadata, filesystem filter or SSD amplification estimate. CPU and peak working set refer to the host. Timed operations exclude identity checks. Data verification, rename and removal passed on each repetition.
- scripts/group.ps1 -Bin <release>, 3b8975f, 4bb90f00-8f98-4352-8c0d-178dd9bce874, seed 231. All 24 direct-engine trials verified the closed data. results/group.csv times writes to 64 pre-created files plus a final flush. The percentiles are per commit. Eight independent requests were available immediately, with no queue wait. The engine rejects over 1 MiB, over 64 requests or duplicate file IDs. Tests cover failed second writes, rollback of quota and data, and reopening. The mount continues to commit each callback independently. These direct results do not predict Cargo speed.

| Direct condition | Min ms | Median ms | Max ms |
|---|---:|---:|---:|
| Raw, single | 367.04 | 377.84 | 482.04 |
| Raw, eight | 138.27 | 143.22 | 143.45 |
| Zstd, single | 294.05 | 297.41 | 328.14 |
| Zstd, eight | 54.93 | 56.31 | 58.22 |

### Release verification for 3b8975f

- cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings (debug and release), cargo test --workspace --locked (17 passed), and cargo build --workspace --locked (debug and release) succeeded. The empty WinFsp test link still prints LNK4199. Integration used release binaries except instrumented campaigns.
- Repeated the original seeds and point counts. 100/100 kills verified in campaign-258ab502-d78c-4f30-86d1-5e26f8c87bac.jsonl, 20/20 ranges in campaign-56cb83fa-f523-4f85-abf3-0bf98eefb9f7.jsonl and 6/6 I/O cases in campaign-5bbc3035-01e5-4b4e-805e-fa01349b9ebe.jsonl.
- scripts/watch.ps1 b187b23f-5dec-4bcc-b27f-4d1315aad523 held a root handle with the same access mask from a different process. The host refused unmount until the client closed it. scripts/attributes.ps1 716a9448-28f4-4748-9a55-15f77874f1a3 passed both copies and remount checks.
- Passed probe, smoke 6805fec9-0d15-4ea5-9470-1caddfb3c4da, editor cd28bb19-b53d-4741-ade3-57c25d2852a2, matrix 1402006a-688c-4ed7-a2db-e856de2d0135, lifecycle c6cc06f7-e285-4d64-a9e2-8c2c602e1bac, unsupported e4be6dde-42f0-479a-a1ff-dd5c02c0e472, quota 799b770d-26c3-4058-8679-445d5adc1b68, names 6a753272-5627-444c-b2eb-cd7c102633f2, git 4b9efb60-eb95-42a7-8574-921b329ed218, staged scratch 5bd9d406-265f-4629-b3d3-9598a7d730ca, mixed 3e98fac9-be7a-4de2-90ba-2784b793d7ae, paths d8c7b0f2-38ec-45bb-af2f-e731a7134592 and 42 selected upstream cases 61c73552-ddb2-4e15-95b8-e239917f20de. See results/upstream.txt for the 36 exclusions.
- scripts/launch.ps1 -Bin <release> failed on 6ca24ad3-a5db-4af8-9e84-7ec151aec043, after the copies matched. NTFS execution succeeded with either working directory. Drive, extended and device application paths all failed with error 1005. GetFinalPathNameByHandleW returned 1005 for DOS and GUID, with and without FILE_NAME_OPENED. NT and volume-relative resolution worked. This correlation does not establish the internal cause of CreateProcess failure. Full check passed after teardown. The private drive has not been replaced with a globally registered drive.
