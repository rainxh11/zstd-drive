# Rust driver guest validation

I test in an isolated Windows 11 x64 Hyper-V guest with the stock WinFsp 2.2 user-mode library. The historical tests below used the stock WinFsp 2.2 user-mode library. Version 0.2.0 packages that library alongside the Rust driver. Keep this experimental driver away from host volumes, Docker and WSL.

## Repeating a workload

1. Run the [offline checks](README.md) and [link the image](link-kernel.ps1). Save the SHA-256 of the unsigned image, link map and matching PDB. Use [build-compat.ps1](reference/build-compat.ps1) to compile the separate upstream MEMFS test executable if needed. This executable is a user-mode client.
2. Use the [isolated guest procedure](../README.md). Record the original service configuration and firmware state outside the guest. Sign only inside the guest and verify the signature. The scripts require the Rust driver at `C:\ZDriveLab\winfsp-rust-x64.sys` and the WinFsp service running that exact file. Verify the running service and record the signed file's SHA-256 separately.
3. Put [test-vhdx.ps1](../test-vhdx.ps1) beside [VhdWriters.cs](../VhdWriters.cs). Place [test-files.ps1](../test-files.ps1) in the same folder. The application executables belong in `C:\ZDriveLab`. Use empty drive letters X and R. Pass the recorded hash as `$signed` in guest Windows PowerShell.

~~~powershell
.\test-vhdx.ps1 -RustDriver -ExpectedDriverHash $signed -Rounds 1 -MiB 32
.\test-vhdx.ps1 -RustDriver -ExpectedDriverHash $signed -Rounds 2 -MiB 32 -Writers 4 -ExerciseUpdates
.\test-vhdx.ps1 -RustDriver -ExpectedDriverHash $signed -Rounds 3 -MiB 256
.\test-vhdx.ps1 -RustDriver -ExpectedDriverHash $signed -Rounds 4 -MiB 256 -Writers 4
.\test-vhdx.ps1 -RustDriver -ExpectedDriverHash $signed -Rounds 3 -MiB 128 -Writers 4 -ExerciseUpdates
.\test-files.ps1 -ExpectedDriverHash $signed -ManyHandles
~~~

4. Put [test-compat.ps1](reference/test-compat.ps1) next to the compiled `winfsp-tests-x64.exe`. Run `.\test-compat.ps1 -ExpectedDriverHash $signed -ExpectedTestHash $testHash` using the test binary hash from the host. Each process receives one named test. Add `-Extended` for 120 cases per provider, including direct volume transactions, cancellation, file execution, oplocks and Windows file-stat queries. The network tests use a local UNC provider. The file-stat test calls Windows APIs without starting WSL. Each process has a two-minute timeout. Check the per-case results because an upstream assertion failure can still return exit code zero.
5. Save the run logs outside the guest, check for unexpected restarts and bugchecks and restore the original driver path. Remove temporary test certificates and their key. Restore the original test signing and Secure Boot settings, reboot and verify the stock service path and running state. Keep all other guest changes.

6. To compare against stock, use the same client after restoration. Verify the original service, record its signed driver hash in `$stockHash` and run the following in the same guest. The runner checks the running side-by-side service, Secure Boot, test signing and both file hashes. Keep failures visible in both result sets.

~~~powershell
.\test-compat.ps1 -StockReference -Extended -ExpectedDriverHash $stockHash -ExpectedTestHash $testHash
~~~

## Expanded x64 run on 31 December 2026

| File | SHA-256 |
| --- | --- |
| Unsigned Rust image | `FD97E67356416B409D6D740886F3CAFFD3ED9A75B36C685B07822C6E43049C17` |
| Guest-signed image | `4C8A034C91D24C38FF36A2D4124AB6CDCA6C468D20346FCEF508DF6807BFF79A` |
| User-mode client | `9FE334379A2F38C514F292C2164EF05191723D6C6CF9E00387D44EED3A7E28F9` |
| Stock WinFsp reference | `1B4A44A8F84578FEE2A0968B0489D470707D758DD44580661F6C3466854BB1D1` |

I expanded the suite from 28 to 120 cases per provider. I used 118 upstream cases and two additional checks for Linux extended attributes and an exclusive batch oplock. The build adds diagnostics to a private copy of the timeout test and leaves its assertions intact.

I repeated all five VHDX workloads listed below on this image. Final sizes, file counts and check counts matched the earlier table. All 60 SHA-256 digests matched after reattachment, including 16 files on the VHDX that grew to 4,433,379,328 bytes. All 18 VHDX and two direct-file checks reported zero orphaned chunks. The direct test also passed with 4,100 simultaneous open files, 800 Unicode entries, byte-range locking and a persistent DACL update.

The guest stayed on the same boot through the Rust tests. No new minidump appeared. I restored the original service path, removed temporary keys, shut down normally and verified Secure Boot on, test signing off and stock WinFsp running. I did not revert a checkpoint.

I compared each case by provider and test name. All 240 pass/fail outcomes matched. All six extra Rust mixed I/O runs passed.

| Provider | Rust passed | Stock passed | Different outcomes |
| --- | ---: | ---: | ---: |
| Disk | 120/120 | 120/120 | 0 |
| Local UNC | 119/120 | 119/120 | 0 |

The single shared failure was `Network-timeout_transact_test`. The test closed the volume while an open was outstanding and expected Windows error 995 (operation aborted). The opening thread returned error 53 (network path not found) in both full runs, two additional Rust trials and three additional stock trials. Pending-request timeout passed on both. I kept the original assertion and the runner's failure status. This comparison establishes matching outcomes for this suite on this guest. It cannot establish equivalence for every workload.

Earlier expanded runs exposed several issues. An exact filename query enumerated the directory repeatedly and exceeded the two-minute limit. Passing supported filename queries directly to the provider brought the same test down to a few seconds. A batch oplock break also timed out because cleanup waited for the volume rename lock held by the opening thread. Cleanup now uses the file resource and context-table lock. The final run passed both tests, as well as the rename, deletion, stream overwrite, EA, symlink, execution and notification regressions.

## Retest after the cache and network fixes

I ran these checks on 30 December 2026 with a fresh temporary signing key in the guest. The SHA-256 values identify the exact binaries I used.

| File | SHA-256 |
| --- | --- |
| Unsigned Rust image | `CE3BF9D6CCABB2E789F9C861DBC1F825A25683A1ED91D50E75012708A213BFB2` |
| Guest-signed image | `F70FDBEDE5209AC91195C91D0F423293017213CBF4579720D700E5D3F9674218` |
| User-mode MEMFS client | `E7F8A71FE74B5273412BE01FFA234531E42F0B5725E6F874F87D8952D9F851B6` |

All 28 selected [MEMFS cases](reference/test-compat.ps1) passed independently on the disk and network providers. I repeated the mixed cached and unbuffered I/O case three additional times on each. All eight mixed I/O executions passed. This uses local MEMFS with UNC routing. It does not test an external SMB server.

The ZDrive file test opened 4,100 distinct files simultaneously. It checked byte-range locking, sharing, concurrent and mapped writes, flushes, rename, deletion, a DACL update and 800 Unicode directory entries. The digest, ACL and directory contents persisted after remount. Both full offline checks found zero orphaned chunks.

| VHDX workload | Files verified on final attach | Final VHDX bytes | Full offline checks |
| --- | ---: | ---: | ---: |
| 1 × 32 MiB | 1 | 205,520,896 | 2 |
| 2 rounds of 4 × 32 MiB plus updates | 16 | 541,065,216 | 3 |
| 3 × 256 MiB | 3 | 977,272,832 | 4 |
| 4 rounds of 4 × 256 MiB | 16 | 4,433,379,328 | 5 |
| 3 rounds of 4 × 128 MiB plus updates | 24 | 1,916,796,928 | 4 |

All 60 files matched their SHA-256 digests after final reattachment. All 18 VHDX checks and both direct file checks reported zero orphaned chunks. The test boot lasted through all workloads. The latest guest minidump was still the one from the earlier failed image. After the normal shutdown and restart, I verified Secure Boot on, test signing off, temporary keys removed and the original WinFsp driver running.

These results cover this x64 build on one Windows 11 guest. They do not establish full upstream test coverage, behavior under every resource or cancellation failure, or production readiness. I did not run Docker or WSL against the driver.

## Expansion and remount results on 30 December 2026

The initial link lacked the integrity flag and Windows rejected it with error 487. The following run used the corrected image. The guest loaded the Rust image and all four trials started with a new 4 MiB dynamic VHDX.

- Unsigned SHA-256 `F93700F703F583B03334C2776E260E939E364FC8DA7349B33A2A2DF2AF199AA2`
- Guest-signed SHA-256 `CD60D8B099A302AA3A057E5F863B8CFD99DD4BA78EA5DC029611A8B486C80C26`

| Workload | Files verified on final attach | Final VHDX bytes | Full offline checks |
| --- | ---: | ---: | ---: |
| 1 × 32 MiB | 1 | 205,520,896 | 2 |
| 3 × 256 MiB | 3 | 977,272,832 | 4 |
| 4 rounds of 4 × 256 MiB | 16 | 4,433,379,328 | 5 |
| 3 rounds of 4 × 128 MiB plus updates | 24 | 1,916,796,928 | 4 |

All 15 checks found zero orphaned chunks. Every file matched its expected SHA-256 on the final attachment. The last workload included truncation, zero-gap reads, overwrites, mapped writes, flush and rename. No kernel power or bugcheck events appeared during the test boot. I verified the guest returned to Secure Boot on, test signing off and stock WinFsp running. These measurements apply to the image identified above. Later changes require separate validation.

## First compatibility run

I tested unsigned image `181700E79EDD14BD03383C66E2C531BEE5C768FA6DC6911B1CC44BD958F5F53E`, signed in the guest as `51067FA5845AA64843E20A89162BBBB518B51188ACD6B450FCA287F1B73C2A72`. The single 32 MiB expansion and two rounds of four 32 MiB writers with updates passed. All five offline VHDX container checks reported zero orphans.

The direct file test stopped at a PowerShell map-name conversion error. The combined MEMFS run reported assertion failures in create, related opens, sharing, attributes, file and volume information and security. The security update test timed out. PowerShell also lost some process exit codes, so the original pass count is unreliable. Normal shutdown took over five minutes. The guest returned to Secure Boot on, test signing off and the original WinFsp service running without a forced power-off.

The revised runner passes a null map name explicitly, captures both output streams and the process exit code, and checks the completion marker. It runs each named case twice by default. Use `-Provider Disk` or `-Provider Network` to isolate a provider. The build script adds provider selection and timeout diagnostics to private copies under the ignored build directory. The upstream assertions are unchanged. Two additional [user-mode regression cases](reference/compat-extra.c) verify Linux metadata round trips and an exclusive batch oplock break. They only link into the client executable.

## Mixed I/O failure and correction

The next image, unsigned `9AB854AB93AD695EFF5F07F7F7D7A05D48765E46F01BA81C9B21B450580E60A5`, passed both small expansion workloads. On the disk provider 16 cases passed, including sharing, file information, volume information, security queries and mapped reads and writes. A doubled trailing separator and an initial directory search with no matches returned the wrong errors. The direct ZDrive test reached the ACL step, where PowerShell `Set-Acl` reported error 50. The test now requests an explicit DACL update and checks for a distinct ACE after remount.

The guest rebooted with [RESOURCE_NOT_OWNED](https://learn.microsoft.com/en-us/windows-hardware/drivers/debugger/bug-check-0xe3--resource-not-owned) during `rdwr_mixed_test`. The local dump and matching private PDB identified `fast_read`, `fast_transfer`, `guard_CcCopyRead` and `resources::release` on the stack. The fast transfer held the main resource without publishing the fast-I/O marker. A nested paging request could then acquire that resource recursively and transfer ownership to its completion token. I added a scoped marker around cache copies, rejected incompatible nested callbacks and checked the child grant on the WDK IRP layout. The guest was restored to the stock driver and original boot settings.

The first retest used unsigned image `F35DD086E22B7807CCC5888E75DC7DE66BF4F099578470645B71A200695C23E8`. Both small VHDX workloads passed. The file test opened 4,100 files together and verified the digest, sharing, ACL, deletion and 800 Unicode names before and after remount. The disk provider passed 27 of 28 MEMFS cases, including the mixed I/O and security updates. Directory creation using an explicit unnamed data stream still succeeded incorrectly. The network provider passed only two cases. Subsequent changes cover explicit stream types, file-object routing through MUP, network device hints and UNC name queries.

To repeat just the mixed I/O regression on fresh disk and network instances, run this in the guest after verifying the hashes.

~~~powershell
1..3 | ForEach-Object {
    .\test-compat.ps1 -ExpectedDriverHash $signed -ExpectedTestHash $testHash -Case rdwr_mixed_test
}
~~~
