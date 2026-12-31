# Build from source

For ZstdDrive 0.3.0, follow the [NTFS app and minifilter build guide](ntfs/README.md#build-on-windows). The commands below build the legacy virtual drive.

## Legacy 0.2.x build

Use stable x86_64-pc-windows-msvc, VS 2022 C++ Build Tools, Windows SDK, LLVM with libclang and WinFsp 2026. WinFsp is a build-time SDK dependency. The packaged application uses a local user-mode library and the bundled Rust kernel driver. Run from the repository root in PowerShell 7. The developer helper applies include paths to this process only.

~~~powershell
. .\scripts\dev.ps1
$env:RUSTC_WRAPPER=''
# First prepare the pinned WDK as described in winfsp/rust/README.md.
.\winfsp\rust\check-kernel.ps1
.\winfsp\rust\link-kernel.ps1 -ZstdDrive
# Use the pinned upstream Git repository at target\upstream (see scripts/driver-runtime.ps1).
.\scripts\driver-runtime.ps1
# Review the unsigned image and use the SHA-256 printed by the link script.
$env:ZDRIVE_DRIVER_KIT = Join-Path $PWD "target\driver-kit-$([guid]::NewGuid())"
.\scripts\driver-kit.ps1 -Out $env:ZDRIVE_DRIVER_KIT -ExpectedImageHash '<reviewed image SHA-256>' -ExpectedRuntimeHash '<reviewed DLL SHA-256>'
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
cargo build --workspace --locked --release
.\scripts\package.ps1
~~~

The kit script signs with a temporary non-exportable test key in the current user store, then removes that key. It neither installs trust nor changes boot settings. Keep the same kit environment variable for all builds including setup. Signing again changes the expected image hash. The build embeds both image and runtime hashes. Use a fresh output directory for each runtime build. Without a kit, Cargo can build offline tools and tests but packaging and mounting are unavailable.

### Windows compatibility tests

Reserve a free drive letter and choose a local NTFS test folder. Run the first command in a normal terminal. For the second, open an elevated terminal in the same checkout. The script creates a fresh fixture, checks file identity, sparse writes, ACL isolation, VM access grants, shrink, remount and export. The elevated pass also checks DOS and volume GUID paths, execution and relative links. No Docker installation, WSL registration or running VM is needed.

~~~powershell
.\scripts\windows-metadata.ps1 -Bin .\target\release -Root D:\ZDriveTests -Drive X:
.\scripts\windows-metadata.ps1 -Bin .\target\release -Root D:\ZDriveTests -Drive X: -MountManager
~~~

To test link resolution independently of the Windows symlink creation privilege, run the ignored host test with `ZD_LINK_TEST_DRIVE` set to a free letter and `ZD_LINK_TEST_HOST` set to the full path of your `zd-windows.exe` build. Use `cargo test -p zd-tests --lib mounted_relative_links -- --ignored`.

For the desktop, build the separate workspace from `desktop` using its pinned toolchain. Pass the release executable to the root script with `-Gui` to include the app, embedded assets and notices. Run `scripts/package-test.ps1 -Archive <zip> -Drive Y:` with a free test letter. Test the creation controls with `desktop/quota-test.ps1 -Bin <extracted-folder> -Root <test-folder>`. Run `desktop/shrink-test.ps1 -Bin <extracted-folder> -Root <test-folder> -Drive Y:` with WinFsp and a free drive letter to verify mounted refusal, offline packing, remount integrity and automatic shrink after unmount. Run `desktop/window-test.ps1` and `desktop/removal-test.ps1` with the same `-Bin` and `-Root` arguments to test the native caption buttons, tray lifecycle, missing entries, list removal, UUID changes and permanent deletion. The UI tests use disposable profiles and a separate instance event. Run them one at a time.

The portable codec, store, core and recovery tests are also selectable with `cargo test -p zd-codec -p zd-store -p zd-core -p zd-tests`. The Windows platform module owns Win32 calls. Only the mount executable imports WinFsp, using delay loading and the local DLL. The ZstdDrive runtime is built from WinFsp 2.2 with a private product name, fixed service lookup and device mapping for the SDK bindings. Its DLL filename preserves the delay-load ABI. The kernel release feature isolates control devices, device classes and registry settings. The [v2 binary layout](STORAGE.md) uses address-bound BLAKE3 checksums, an ordered in-memory index and copy-on-write updates. Reads are serialized with mutations, so reclaimed space cannot race an in-progress read. Six synchronous dispatcher threads bound concurrent work. The mount host processes large requests in segments of up to 8 MiB. The writer queue admits up to seven requests in order, one per dispatcher plus the foreground control loop. The active callback owns the engine while it runs. A per-volume Rayon pool compresses complete chunks in parallel in windows of up to 64 frames or 8 MiB. Each synchronous write joins all tasks and stages frames in order before committing. Single chunks and partial writes run on the caller. The raw mount option changes future writes for baseline comparisons.

## Package a Windows release

Use the [GPU build steps](GPU.md) to compile the host, DirectStorage and compute helpers, and the desktop. Use a fresh output directory. In the same PowerShell session, keep CARGO_TARGET_DIR pointed at the desktop cache and run the commands below instead of the final package.ps1 step.

~~~powershell
.\scripts\release.ps1 -Bin $bin -Gui "$base\ui\release\ZstdDrive.exe" -Out "$base\release"
.\scripts\package-test.ps1 -Archive "$base\release\v0.2.1\ZstdDrive-0.2.1-portable.zip"
~~~

Match the versions in Cargo.toml and desktop/zd-gui/Cargo.toml. Use the setup feature only to package or test the installer. The release script embeds the verified portable ZIP, tests extraction, checks the no-overwrite behavior and creates a temporary Shell shortcut. Run the setup executable with --verify to repeat this without touching your desktop. Keep the ZIP, installer and checksums together in the GitHub release. Use the portable ZIP digest in bucket/zstd-drive.json.

## Reproduce the tests

Run one mounted suite at a time. The test harness uses new UUIDs under the runs and evidence subdirectories of %LOCALAPPDATA%\ZDriveTests and retains artifacts. It never needs a daily volume. Free space and case selection matter. Do not run tests against valuable data.

~~~powershell
.\scripts\probe.ps1
.\scripts\sparse.ps1
.\scripts\smoke.ps1
.\scripts\matrix.ps1
.\scripts\lifecycle.ps1
.\scripts\attributes.ps1
.\scripts\watch.ps1
.\scripts\unsupported.ps1
.\scripts\paths.ps1
.\scripts\editor.ps1
.\scripts\mixed.ps1
.\scripts\quota.ps1
.\scripts\names.ps1
.\scripts\git.ps1
cargo run -p zd-tests --bin sequence
.\target\debug\campaign.exe io
.\target\debug\campaign.exe publish
.\target\debug\campaign.exe kills
.\target\debug\campaign.exe ranges
.\scripts\scratch.ps1 -Bin .\target\release
.\scripts\bench.ps1 -Bin .\target\release
.\scripts\bench.ps1 -Bin .\target\release -Sweep -Count 64
.\scripts\build-bench.ps1 -Bin .\target\release
.\scripts\metadata.ps1 -Count 32
.\scripts\group.ps1 -Bin .\target\release
~~~

The optional direct storage exercise, `capacity.exe text 8192`, streams 8 GiB in 16 MiB batches. Repeat separately with `random` and `archive`. Use `64` for a reduced run. Each run checks free space, creates a new private container, records external hashes, verifies every batch after reopening and measures reclamation after deleting only its own verified payload.

Run `scripts/launch.ps1 -Bin .\target\release` separately to reproduce the known launch failure. It verifies the same executable hash on both filesystems and records the Windows errors for each path type. A failure returns a nonzero exit code after cleanup.

The metadata trial requires the debug host and reports bytes written and successful syncs on the container handle. The separate group benchmark measures already available direct-engine requests. For writes larger than 8 MiB, each completed segment has a separate commit. A failed later segment can leave a committed prefix.

The debug supervisor arms named faults only in newly created test hosts. It verifies a successful Win32 flush before each kill, waits for the exact child to pause and checks the stopped fixture in a fresh process. On a failure, retain the run ID, event log, container file. The release package omits this machinery. The scratch script runs only the hash-checked copy staged to NTFS. The benchmark builds the installed passthrough sample and uses a process-local test harness.

WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. [Project and license](https://github.com/winfsp/winfsp).
