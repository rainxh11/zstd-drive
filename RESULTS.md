# ZDrive v2 host ledger

## Sparse engine at 7df006a

2026-12-30, Windows 11 Pro 26300 x64, unelevated, fixed NTFS on C:, WinFsp 2026 2.2.26323.ada6de1 with winfsp 0.13.3 and winfsp-sys 0.12.2. Stable Rust 1.99.1 x86_64-pc-windows-msvc, VS 2022 Build Tools 17.14.37, SDK 10.0.26100.0. Cargo.lock SHA256 AE9F96FDDE35AEF7F6D9F2C7AA8F08BB1D85524009012CD20FD5C0620809CDB9. The previous implementation's ledger is archived separately as RESULTS-v1.md in the checkout. None of those results qualify v2.

No VM, host reset, physical disk exhaustion, or global environment edits. All mounts used fresh disposable containers. The evidence IDs below are relative to %LOCALAPPDATA%\ZDriveTests\evidence. The debug and release executables were built under a process-local CARGO_TARGET_DIR on C:. For reproduction, set $bin to its release subdirectory and $dbg to its debug subdirectory. Run one mounted suite at a time.

~~~powershell
. ./scripts/dev.ps1
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --workspace --locked
cargo build --workspace --release --locked
& "$bin\sequence.exe"
./scripts/sparse.ps1 -Bin $bin
foreach ($test in 'publish','io','ranges','kills') { & "$dbg\campaign.exe" $test }
foreach ($test in 'watch','attributes','probe','smoke','editor','matrix','lifecycle','unsupported','quota','names','git','scratch','mixed','paths') { & "./scripts/$test.ps1" -Bin $bin }
./scripts/upstream.ps1 $exe -Bin $bin
./scripts/bench.ps1 -Bin $bin
./scripts/build-bench.ps1 -Bin $bin
~~~

The format check, warning-denied Clippy, build and 21 Rust tests passed. The empty unit-test host still emits the harmless LNK4199 delay-load linker warning. Tests include seed 47 model operations, a snapshot with 8210 nodes, 520 successive updates, recovery of a copied file with an uncommitted tail, payload and index corruption detection and refusal of an unchanged v1 fixture. The initial seven-process sequence generated fixtures/v2.zdrive with --freeze. Its SHA256 is 6C1551F780AE84707EC01510D90D638362136E10D39C9BAAB0A92EEA92EEC06F.

### Capacity

The platform test gave a 100 GiB sparse file zero initial allocation, then 16,908,288 bytes after writes and 131,072 after releasing 16 MiB in the middle. It reopened and checked every byte including the two adjacent blocks.

The complete mounted storage test used a 100 GiB logical quota and seed 7341. It measured allocated bytes independently of logical file length and verified the NTFS sparse flag and single backing file. Windows reported the full 100 GiB drive capacity. A one-byte write at position 100 GiB minus one survived remount along with the preceding zero and sparse head, while physical allocation remained 128 KiB. After deleting that file the initial 128 KiB grew to 192 KiB with 8 MiB of repeated text, then 17.1875 MiB after a 16 MiB random file and 1 MiB neighbor. Truncation reduced allocation to 2.25 MiB, regrowth increased it to 17.1875 MiB and deletion reduced it to 1.25 MiB. Both remaining files matched after remount. Removing both restored 128 KiB. See results/sparse.csv and evidence 9458639e-7538-4d92-be0c-491bfe2cfbcd. This exercise does not establish that 100 GiB of initialized payloads fit on this host.

### Recovery and Windows integration

All 146 cases reopened from a new process and compared the expected committed contents and flushed sentinel. Each campaign started with seed 231, incrementing by one per case. The following names have a campaign- prefix and a .jsonl extension.

| Cases | Result | Evidence |
| --- | --- | --- |
| Process termination at data sync, root write, root sync, before reclaim and after reclaim | 20/20 | 760d5d77-e69f-43ff-aa27-0b8994eec33a |
| Simulated allocation failure, write, sync, explicit flush, denial, cleanup | 6/6 | 3891c4dd-8f78-4201-8986-3705d78cafb2 |
| Shrink, regrow, concurrent prefix, replacement | 20/20 | 980eb63d-f818-43c0-9876-ab9033b65229 |
| Process termination around chunk, EOF, rename, commit, flush and close | 100/100 | 103c3682-8c4c-4947-b705-6851f55fde90 |

All 14 host scripts listed above returned successfully. Evidence includes smoke 0daff157-d8d2-4cff-bf89-90386192da66, matrix e7d1ca47-60d9-401a-9c9d-ecd444e9eb57, lifecycle 72007371-9840-4c91-b4b3-38224e70aa59, names c25ce9ab-6a48-473d-87e7-7b7ae0a1a1ab, scratch 29a9061b-4703-4900-9db0-a0f78227dc07, mixed 08b2d3d6-389e-4524-8ad0-5b525c5a6669 and recovery paths 924f0576-73bf-4298-afd2-e33dbf339c11. The occupied Z: message during probe was the expected failed second mount.

The official WinFsp 2026 winfsp-tests-x64.exe SHA256 08C8B8F6C56F9147FE9BE7ED8FE437952DC3E6C5F26A519CFD9395DEFF4ADC30 ran 42 selected checks successfully, with exclusions listed in results/upstream-v2.txt and evidence 452861ba-4665-497f-85a7-58750d93f835. Direct process creation on the private session mount previously failed with error 1005, including on the native SDK sample. The separate v2 reproduction with scripts/launch.ps1 -Bin $bin returned the same error 1005 on all four mounted path tests and succeeded on both NTFS controls, evidence 9ab51841-8eee-4c55-8c1f-ac9fdb7c33d8. Scratch builds run a verified copy on NTFS. Interactive second-account isolation, physical power loss, other OS builds and daily use remain unqualified.

### Performance decision

Seed 231. Fresh trials, one warm-up then five timed runs per condition in randomized order. OS cache uncontrolled. Successful content verification on all 36 file trials and 18 Rust workspace trials. Other desktop development was occurring on the host, so these measurements are indicative. No separate VHDX or QCOW workload ran.

- The 128-file dataset used 2,335,528 allocated bytes on NTFS and 851,968 for a closed Zstd volume, a 63.5% reduction. Median file workload time was 270.63 ms NTFS, 383.12 ms passthrough, 2939.72 ms raw, 3235.87 ms mounted Zstd and 2759.14 ms direct. The previous v1 mounted median was 2037.86 ms in an earlier run. A speedup is not established. See results/trials-v2.csv and results/summary-v2.csv, evidence 172f20bb-b531-46a9-a30d-9a1fbece96fe.
- The three-crate offline workspace used 1,507,328 median allocated bytes on the mounted target versus 3,586,976 on NTFS, a 58.0% reduction. Median incremental build time was 6531.12 ms versus 466.70 ms. Warm Git status with mounted source took 222.56 ms versus 54.70 ms. Both latency gates failed. See results/build-v2.csv and evidence 0b576210-129a-4a74-b3e2-b2ac0946f33c.
- Retain NTFS for active builds. Large metadata populations, sustained 8 GiB datasets, the full chunk sweep and other projects remain pending on v2.
## Portable desktop integration

The CLI-only stage at 9574011 passed scripts/package-test.ps1 against a second extraction, evidence ed6e95e8-f8e9-4393-aa5d-7ad46abe3a0b. An initial combined stage created with scripts/package.ps1 -Bin $bin -Gui $gui and tested with scripts/package-test.ps1 -Archive $zip -PreviousArchive artifacts/zdrive-9574011-x64.zip passed in b9baba26-df9c-4667-a467-6d8aeb7a6f5d. Both stages use v2 storage. The test verified the manifest hashes, independent working directory, GUI startup and single-instance activation, orderly exit, mounted A to B to A read/write continuity, legacy rejection with an unchanged hash, standalone recovery export, duplicate-create refusal and container preservation after removal. The archive at this point was a development stage. The GUI uses a separate Cargo workspace and toolchain.

## Large file reclamation at 591bcc3

Same Windows host and engine toolchain. Cargo.lock SHA256 91CA264116CE1A125D48EACA082C993FBFAFF3EB30F56A8D252C19981B0D3418. The test harness now references the same Zstd library as the codec. The compressed input is a concatenation of complete independently verified Zstd frames. The frame headers contribute to its length. No second host payload copy is kept.

~~~powershell
foreach ($kind in 'text','random','archive') { & "$bin\capacity.exe" $kind 8192 }
~~~

One direct-engine trial per condition, 16 MiB batches, BLAKE3 reference manifests on NTFS, seed 231, separate fresh 100 GiB containers. The initial run of each exercised the 7df006a storage code. After reopening, all input lengths and hashes matched and a separate full check passed. Deleting the payload left 6,029,312 bytes for text, 6,422,528 for random and 6,291,456 for archives until clean shutdown. Evidence 2036a371-fcf3-4dfe-8cc5-7a6ae9c30331, 4ff0a3f7-5c22-4368-a116-a6eea398a07f and b5800c1f-56c5-4d70-bde2-3f2b5733605e.

The revised snapshot omits descriptors for removed ranges. The test now requires at most 1 MiB while open after deletion. See results/capacity-v2.csv for measured allocations, lengths, times and run IDs. The write timer covers engine write calls alone. These are capacity checks, with concurrent host regressions, and do not qualify mounted throughput or random update latency.

The workspace passed formatting, warning-denied Clippy, locked debug and release builds, 22 tests and the seven-process sequence. The new regression simulates a failure after publishing a large truncate and before reclaiming space, checks the surviving prefix and neighbor, and verifies that regrowth returns zeros. Repeated the four independent process campaigns with identical seed ranges and verified their ledger counts.

| Suite | Verified | Evidence |
| --- | --- | --- |
| publish | 20 | ddc867bc-71aa-4d28-a47c-1ae65a0f6d50 |
| io | 6 | ddf1fec4-bb5c-43c3-aeb9-b580d1ca6a89 |
| ranges | 20 | f589f648-72a1-4cf7-9810-5479defa7a3c |
| kills | 100 | c04f9c70-c19b-497c-9920-16312c5b5dba |

The repeated mounted 100 GiB test passed including the last-byte sentinel, regrowth and reclamation. Evidence fa93c5d8-a996-4634-9cd2-88bbfc6e75e5.

The 14 mounted scripts and all 42 selected upstream checks passed again, including scratch evidence 46038a85-e4c7-4085-9491-767f1ae91602, mixed 76a05b31-37d0-4f98-9fe3-107ca80e6b91 and upstream ad9d51f2-5cc2-45e7-ab62-9934b224feb3. The 36 excluded upstream cases remain listed explicitly. The revised direct runs each verified 512 external hashes and returned to exactly 131,072 allocated bytes immediately after deletion and again after close. Tests used disposable test data only. Mounted 8 GiB random updates at queue depths 1 and 8 remain unmeasured.

## Windows controller

The desktop release uses a separate GPUI 0.3.0 workspace and Rust 1.100.0 MSVC toolchain. The desktop lockfile SHA256 is 9DCBF508D6D30748447781B8A435730F8E49BB56AE78689916CC7701DA3E49C4. The controller agent reported 14 passing tests plus the explicit managed-host integration run. Its two-volume test brought up independent drives with matching UUIDs, mount identifiers, processes and mappings after restarting the isolated desktop, switched between them, disabled automatic mounts, unmounted each and verified both offline. An initial nonblocking pipe test needed a correction to cancellable overlapped I/O. The interrupted fixture was reconnected and closed normally. Configuration tests isolate both profile directories and skip the real Run key. A fake registry exercises repair and opt-out. The Windows interactive sign-in and complete multi-display accessibility matrix remain pending.

The integrated 3e4dda9 desktop stage used the 591bcc3 storage binaries and ZstdDrive.exe SHA256 5BA1FEFC36B67AF8F59736222F3470EEABFCB08568AADEFFE5E22981D31FD3ED. The combined package and rollback test against the earlier 9574011 v2 CLI package passed in e98a52e1-42fc-4ed4-ba00-51efab73e04f. The GUI test used --isolated-test with child-only USERPROFILE and LOCALAPPDATA pointing to the same disposable folder. Its TOML had startup enabled and an empty auto-mount list. No registration or real profile was needed.

## Final local package 189b1e8

Windows host and lockfiles as above. The portable ZIP is artifacts/zdrive-189b1e8-x64.zip, 11,151,292 bytes, SHA256 2F6F9E71F93B1E9993577AEEABA4B4977F8C2023FCD2A3581105937471B05859. The stage contains 23 hashed entries plus manifest.json. The release host SHA256 is EDC7039ADC96FC9B9F96208D8A79EBC015C922B6C7DDE573E32193AC6D2099A6 and the CLI and recovery executable both match 37595B8C9BA7CFD4DC76EE8A671FEC1E795E3062541CDEE140C1E803D6A26CD6.

- scripts/package.ps1 -Bin $bin -Gui $gui and scripts/package-test.ps1 -Archive artifacts/zdrive-189b1e8-x64.zip -PreviousArchive artifacts/zdrive-9574011-x64.zip passed. Evidence d0bf21b3-8cc4-42a6-85c1-00478432b3ea and mounted fixture evidence 7e140037-50c6-4e92-bc5e-8fe2df35d9b0. No real profile config or ZstdDrive Run value was present before or after isolated testing.
- desktop/managed.ps1 -Bin artifacts/zdrive-189b1e8-x64 -Drive Y: passed with the final packaged host and CLI, including busy stop, reconnect, secondary selection, remount, full check and export. Run 50a4502d-95f9-4ea8-8749-fc2c05d4b044 under %LOCALAPPDATA%\ZDriveDesktopTests. The test letter was released.
- See desktop/VALIDATION.md for detailed UI Automation coverage, earlier binary hashes, and remaining manual checks.
