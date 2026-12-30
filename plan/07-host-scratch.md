# Windows 11 host runbook

## Separate daily use from testing

Use an existing user-writable, local, nonsynced NTFS directory. No separate partition is required. Keep the program, logs, supervisor, source repositories and reference hashes outside all mounts. Use three distinct locations under the chosen root.

| Location | Lifetime | Permissions for the harness |
|---|---|---|
| daily/dev.zdrive | Persistent across mounts | Never open, kill, corrupt or delete |
| runs/<random-id>/ | One disposable volume and its sidecars | Create exclusively, verify identity before each destructive step |
| evidence/<random-id>/ | Inputs, manifests, event logs and results | Retain independently of fixture cleanup |

Select a free letter for each mount. Z: and T: are examples. Fail on collision, including stale mappings. Bind the test supervisor to a new child process handle, volume UUID and run ID via a private control channel. Verify the mount identity before writing. Never kill by executable name or detach an existing mapping. If identity changes or a path crosses a junction, stop. Keep automation cleanup bounded to registered artifacts inside the verified run directory. Never recursively erase a drive letter. Preserve failures for diagnosis.

## Capacity and load defaults

- Start with one test mount, 2 compression workers, a 512 MiB application memory target and a 2 GiB logical fixture quota. A quota is no guarantee of physical space. Include WAL, host copies, temporary files and evidence in the budget.
- Default host reserve is the larger of 10 GiB or 5% of the backing volume. Before each run estimate worst-case raw bytes plus metadata, WAL, copies and transaction headroom. Skip oversized runs. Monitor actual free bytes before each batch and during long jobs. Stop new writes, report the reason and drain safely if headroom runs low. Never schedule a test whose goal is exhausting the physical disk.
- Use a tiny logical quota for filesystem quota tests. Separately use a test-only SQLite VFS wrapper scoped to the fixture connections to return SQLITE_FULL during file growth and appropriate I/O errors for write, sync and checkpoint failures. Fail on a selected operation count. Assert the injection was hit, no false success occurred and unaffected data matches. Keep fault hooks out of release builds.

## Host correctness loop

1. Build an independent NTFS reference tree and run the same deterministic operation stream against the test mount. Include create, append, boundary overwrites, truncate and regrow, rename over target, delete while open, mapped writes and parallel temporary files. Compare supported results, namespace, lengths and hashes after each barrier. Record expected differences explicitly.
2. For crash tests flush a sentinel through a Win32 client and record its successful return in the supervisor before arming the next fault. Pause the child at a selected hook, terminate only that child using its retained process handle, wait for exit and verify mount disappearance. On timeout stop the suite and capture diagnostics. Never restart WinFsp globally.
3. Reopen the stopped fixture with all sidecars in a fresh process. Run full validation and compare to the independent committed state as described in 04-recovery.md. For success require all 100 process-kill cases plus each fault class to pass. Never average away one mismatch.
4. For intentionally damaged copies, require explicit detection or a manifest mismatch. Never count a missing row interpreted as zeros as a correct read. Keep external hashes for test fixtures even when daily files are disposable.
5. Run a real extraction, parallel compile and cleanup cycle. Repeat after ordinary unmount and remount. Verify no unexpected writes outside the designated test roots by checking surrounding sentinel files. Log skipped tests as pending.

## Daily usage after qualification

Choose a logical quota based on measured headroom. Create once, mount explicitly and verify volume identity. Keep source and the toolchain on NTFS. From a disposable project checkout, use a process-scoped example like the following after verifying Z: is the intended volume. Use a unique target directory per project.

~~~powershell
$oldTarget = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = 'Z:\\cargo-target\\example'
    cargo test --offline
    if ($LASTEXITCODE -ne 0) { throw 'Scratch build failed' }
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
}
~~~

Keep global TEMP, TMP and Cargo configuration unchanged. Close applications before normal unmount. If a daily volume fails verification, report the failure and leave it intact. A user may explicitly create a fresh volume at a new path and regenerate artifacts. Never silently initialize over an existing file. Backup and snapshot features are optional.
