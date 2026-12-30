# 3 · Acceptance and portable delivery

[Roadmap](README.md) · [Controller](01-controller.md) · [Desktop and tray](02-desktop-and-tray.md)

**Status: planned, unrun.** Follow the [Windows host workflow](../plan/07-host-scratch.md). Use a new private directory, a free session letter and disposable data for each run. Preserve unrelated mounts. Use simulated space limits and faults. Never exhaust the host disk or modify the user's daily volume.

## Automated checks

Run the existing workspace gates after each milestone. Keep the GUI dependencies Windows-specific. Exercise the controller against a fake transport independently of GPUI and the installed WinFsp runtime.

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

| Case | Required evidence |
|---|---|
| Lifecycle transitions | Table-driven tests cover every [controller state](01-controller.md#one-lifecycle-for-both-windows). A duplicated click, delayed reply or stale operation never dispatches a second command. |
| Identity | Script wrong UUID, identical UUID with a new mount ID, changed mapping, different pipe server, reused PID, incompatible protocol and malformed stats. No Explorer launch or stop reaches a replacement. Verify rejection before writing a stop to the wrong server. |
| Timing | Delay readiness, stall a pipe read, drop a stop reply and deliver a late exit. No frozen window, runaway requests, automatic second stop or false clean result. |
| Data presentation | Test absent quota, zero headroom, nearly full and full meter, large byte counts, raw writes, unknown metadata, latched errors and a stale timestamp. Check both surfaces render the same meaning. |
| Offline commands | Test non-ASCII paths, spaces, invalid units, collisions, lock refusal, rejected parents, missing binaries and partial JSON. Include interrupted export, manifest write failure and nonzero exit after valid records. |
| Theme and actions | Test token parity, missing fonts, invalid preferences, state-based menu order, disabled reasons, keyboard focus and a state change between press and release. |

## Windows integration

Extend the [lifecycle harness](../scripts/lifecycle.ps1) and [fixture helpers](../scripts/fixture.ps1) with dedicated managed-host cases. Keep current CLI cases running unchanged. Drive the real GUI with Windows UI Automation where supported and record manual checks separately.

| ID | Exercise | Pass condition |
|---|---|---|
| W1 | Create → mount → write across a chunk boundary → rename → flush → unmount → remount | Same UUID, new mount ID, identical file hashes. Closing the window leaves the drive usable. Clean exit leaves no owned host or icon. |
| W2 | Occupied letter, missing runtime, owner mismatch, swapped container between inspect and launch, unclean volume | Clear next action, original selection retained, no silent fallback letter. Swapped volume remains untouched. Unclean volume passes host checks before Mounted. |
| W3 | Hold an application handle, request tray exit, close the handle and retry | Busy leaves the drive and icon available. Retry succeeds after closure. Test Explorer root watches separately. |
| W4 | Interrupt only the disposable GUI during launch and again after a verified mount. Start the GUI twice. | Original host survives. Exactly one controller reconnects to the right process, including the pending-record case. No duplicate mount or icon. |
| W5 | Reassign a letter, mount a copy with the same UUID, corrupt a test session record or start a separate CLI volume | Controller refuses an ambiguous binding. No unrelated drive is opened, stopped or selected. Verify the independent volume remains readable. |
| W6 | Simulate low host space, latched failure, drain timeout, abnormal host exit and an externally requested clean CLI stop | Display the correct fault or exit state. Retain sidecars and wait for closure before recovery. Never present an uncertain exit as clean. |
| W7 | Create a second volume while mounted, then unmount the first via the tray | Second volume stays offline. Confirmation names the first volume. Verify both containers independently. |
| W8 | Inspect, fully check and export a closed copy without WinFsp. Repeat with an interrupted export. | Compare exported hashes and manifest to originals. Partial output survives. A retry requires a fresh folder. Standalone recovery still works. |

## Visual and accessibility review

Use the [design review checklist](../ui-design-system/04-review.md) alongside the [specimen](../ui-design-system/specimen.html). Capture the default dashboard, minimum window, tray menu, confirmation, stale status and recovery failure using synthetic filenames. Record DPI, text scale, theme and input method with each capture.

- Compare the original lockup and text-free tray icon on light and dark taskbars at 100%, 125%, 150%, 175%, 200% and 250%. Check mixed-DPI and negative-coordinate displays, overflow, side taskbars, Explorer restart and failed tray registration.
- Check 100–200% text, long names, focus visibility, screen-reader names and reading order with Narrator. Reach all actions without a pointer. Verify a popup dismissal cannot trigger a command or steal focus.
- Check acrylic against dark, white and patterned backgrounds. Measure at least 4.5:1 for body text and 3:1 for controls and focus. Test solid fallback, Windows contrast themes and reduced motion. Verify settings persist and reset affects both surfaces.

## Release gate

1. Extend [package.ps1](../scripts/package.ps1) with the GUI, embedded assets or packaged resources, attribution and a hashed manifest. Preserve `zdrive.exe`, `zd-windows.exe` and `recovery\zdrive.exe`. Include the [Geist OFL](../ui-design-system/fonts/Geist/OFL.txt), [Mono OFL](../ui-design-system/fonts/JetBrainsMono/OFL.txt), [Nerd Fonts notices](../ui-design-system/fonts/JetBrainsMono/Nerd-Fonts-LICENSE.txt) and applicable dependency notices. Keep WinFsp separate.
2. Extend [package-test.ps1](../scripts/package-test.ps1). Launch from a fresh extraction outside the checkout with a different working directory. Verify GUI and host compatibility, standalone recovery, manifest hashes, upgrade and rollback with closed format-v1 copies. Test a missing or mismatched sibling. Removing package files leaves containers intact.
3. Update the [README](../README.md) and [release notes](../RELEASE.md) with startup, safe exit, reconnect, recovery and known limitations. Preserve the direct-execution error 1005 warning and daily-workload restrictions.
4. Record commit, Windows build, SDK, WinFsp, Cargo.lock hash, dependency revisions, commands, test data seed, exit codes and evidence locations. Report passed, failed and unrun cases separately. Exclude private paths and user file data from diagnostics.

Block release on a data mismatch, wrong-target operation, false successful shutdown, inaccessible running mount, lost manifest evidence or broken standalone recovery. A successful GUI demonstration does not qualify the underlying storage for daily builds or sole copies.
