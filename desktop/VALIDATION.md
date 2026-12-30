# Windows desktop validation

These checks used synthetic data on the Windows 11 x64 host on 2026-12-30. They cover experimental scratch use. The full acceptance matrix remains open.

## Inputs

- Desktop source `3e4dda9`, managed process and pipe support `3bbd71c`, format 2 integration `7df006a`. The managed tests used copies of the format 2 tools so that other builds could continue.
- Windows 10.0.26300.0, installed SDK 10.0.26100.0, WinFsp x64 product version 2026. Rust and Cargo 1.100.0 MSVC, GPUI and gpui_platform 0.3.0. The desktop lockfile records the dependency revisions.
- Desktop Cargo.lock SHA-256 `9DCBF508D6D30748447781B8A435730F8E49BB56AE78689916CC7701DA3E49C4`.
- Test zdrive.exe SHA-256 `E6128487C0906F2874DBB892D84748C8D9F2D7027EB7B2DC31989D4EE749BEE3`.
- Test zd-windows.exe SHA-256 `93EE94A903EF8CC85708B171CEC1C6278C5C7783D93D14A3A158C4379A5D0843`.
- Final ZstdDrive.exe SHA-256 `5BA1FEFC36B67AF8F59736222F3470EEABFCB08568AADEFFE5E22981D31FD3ED`.

## Passed

The following commands ran from the desktop workspace and exited with code 0. The default suite passed 14 tests. One mounted test requires an explicit opt-in, covered separately below.

```powershell
cargo fmt --all --check
cargo clippy --release --workspace --all-targets --locked --offline -j 4 -- -D warnings
cargo build --release --locked --offline -j 4
cargo test --release --workspace --locked --offline -j 4
```

The following evidence paths are relative to the private Cargo target. The target and disposable test data stayed on local NTFS with the host reserve in place. No system login, daily volume or existing user mount was used.

| Exercise | Observed result |
| --- | --- |
| Managed controller, `managed.ps1` with Y: | Run `8719edaf-6f55-4698-94d6-bbfb79cea9d3` passed. Created a 2 GiB volume with a Unicode name and 64 KiB chunks. Wrote and flushed 131073 bytes with byte i equal to i modulo 251, renamed and held a handle through a busy exit request. Reconnected to the original host after dropping the controller. Created a second offline volume, stopped the first and retained the second selection. Remounted the first with the same UUID and a fresh mount ID. Compared reads and export to the original, checked both files and verified drive removal. |
| Managed export | `fixtures/evidence/8719edaf-6f55-4698-94d6-bbfb79cea9d3/` contains the reference, export and JSON Lines manifest. The renamed file has BLAKE3 `f837d4254d24ba3d50fe3743d46e4af6db5f5d6ab0469197d94e7ba1e906c4d8`. |
| GUI lifecycle | Windows UI Automation and targeted window messages, profile `42e30681-daad-47c6-82af-fe184adabc47`. Created, mounted Y:, hid the window and wrote 131073 bytes from .NET Random seed 307. Flushed and renamed, requested unmount from the tray popup, observed busy with the handle held, released it and retried. After remount SHA-256 still matched `2890F6F856204A20706617039D7F3C648D7E8672C8FD25562171278C97E65276`. Confirmed tray exit, host closure and letter removal. Full check returned two nodes, three chunks and zero orphans. |
| Editing, dropdowns and startup | Profile `1bd0a3af-4b08-41ff-823e-2df52939a296`. Right-click displayed the five editing commands. Select all and Clear emptied the quota. Keyboard and pointer selection used anchored lists. Created two 16 MiB volumes with 128 KiB chunks on free X: and Y:. Disabled Windows startup, enabled both auto-mounts and restarted using the same isolated profile. Both sessions matched their configured UUID, path and letter with distinct host PIDs and mount IDs. Switched drives, disabled both auto-mounts, unmounted both and confirmed exit. Both full checks passed. TOML retained the startup opt-out and empty list. |
| Startup registration | A fake registry entry covered a missing value, stale value replacement, quoting, removal and repeated opt-out. The isolated process environment bypassed the real Run key. |
| Final staged GUI | `package.ps1` followed by `package-test.ps1` in a fresh stage, with an unrelated working directory, passed. Checked tools, notices, welcome controls, single-instance activation, normal exit code 0 and isolated TOML creation. Evidence under `fixtures/evidence/desktop-f8498053-db3d-4ab3-b45c-5784482e8f05/`. |

The mounted checks were incremental. The final build also binds menu actions to the selected controller, preserves configured letters during reconnect and reports multiple sessions in the tray tooltip. The final package smoke covered startup and exit after these changes. It did not repeat the full mounted sequence.

## Findings and remaining checks

- An early run `62d7e9e9-58ae-4559-a63a-50dbd9086354` exposed a no-byte nonblocking pipe read. After the move to cancellable overlapped I/O the retained host was reconnected and stopped normally. The fresh managed run above passed.
- At 125% scaling the initial 808 × 560 DIP window measured 1010 × 700 pixels. Development captures include `active.png`, `busy.png`, `confirm.png`, `popup.png`, `context.png`, `dropdown.png`, `appearance.png` and `multi.png`. These reflect multiple development builds. Tray tests delivered the notification callback to the app window. One immediate post-remount invocation needed a retry.
- Physical notification-area interaction, Explorer restart and root watches, sign-out and actual Windows login registration remain unverified here. The tests left the real clipboard alone. Clipboard operations have command-state coverage only.
- No complete mixed-DPI, theme, contrast measurement, text scaling, Narrator or reduced-motion matrix was run. Live fault injection for reassigned drives, interrupted launch, host failures, absent WinFsp and interrupted export is also incomplete. The state and offline command tests cover only a subset of those cases.
