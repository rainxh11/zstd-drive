# 2 · Desktop and tray implementation

[Roadmap](README.md) · [Controller](01-controller.md) · [Acceptance](03-acceptance.md)

Use the [desktop specification](../ui-design-system/02-desktop.md) and [tray specification](../ui-design-system/03-tray.md) as the interaction contract. Compare the implementation with the [static specimen](../ui-design-system/specimen.html). Use actual controller data for every field.

## Build the shell

- Add `crates/zd-gui` with a Windows subsystem binary named `ZstdDrive.exe`. First prove that a pinned GPUI revision can host a resizable window and a focusable, titleless popup on the target Windows toolchain. Test keyboard focus, Windows accessibility exposure, mixed DPI and tray message delivery before building the full control set. Keep native adapters small and keep the core crates portable.
- Implement local controls following the GPUIKit patterns in [the design handoff](../ui-design-system/04-review.md). Resolve compatible revisions during the first build and record them in Cargo.lock. Preserve notices for any reused code. Use native file pickers and Explorer.
- Share one controller snapshot and action dispatcher. Derive enabled state, disabled reasons, current target and labels once. Route mouse, keyboard, tray and toolbar commands through the same checks. Keep process waits, JSON decoding, pipe requests and file I/O off the UI thread.
- Bind the theme to [revision 1 tokens](../ui-design-system/tokens.json). Parse and validate them at build time or generate typed constants with a parity test. Follow [Foundations](../ui-design-system/01-foundations.md) for typography, acrylic, motion, contrast and focus. Embed the supplied art and fonts so the extracted app works away from the checkout.

| Surface | Implementation target |
|---|---|
| Desktop | 808 × 560 DIP initially, 440 × 440 minimum. Use the 158 DIP rail, 44 DIP caption, native window behaviors and scrolling content. Move navigation above content below 660 DIP. Stack actions and metrics below 328 DIP of usable body width. |
| Identity | Keep the [full logo](../assets/logo.png) intact on the rail, welcome and About. Use the [ICO](../ui-design-system/tray/ZstdDrive-tray.ico) for the tray and the [transparent emblem](../ui-design-system/tray/ZstdDrive-tray.png) for the popup. |
| Type and controls | Load [Geist](../ui-design-system/fonts/Geist/Geist.ttf) for interface text and [JetBrainsMono Nerd Font Mono](../ui-design-system/fonts/JetBrainsMono/JetBrainsMonoNerdFontMono-Regular.ttf) for data before measuring. Provide fallbacks, copyable LTR paths, named outline icons and visible keyboard focus. |
| Material | Use the graphite surfaces, one yellow primary command per decision area, 78% default tint and at least 90% popup tint. Fall back to solid surfaces when needed. Respect system contrast colors and reduced motion. Always pair status color with text and shape. |

## Desktop flows and data

Run the [CLI](../crates/zd-cli/src/main.rs) for file operations. Capture stdout and stderr separately, check exit status and validate the expected result. Preserve paths with spaces and Unicode. Distinguish a missing tool, bad input, busy volume and incomplete result. Never infer success from partial stdout.

| View | Action and result |
|---|---|
| Welcome / Volumes | Explain that only data written to the drive participates. Show **Open container…** and **New volume…**. Opening runs `inspect <path>` on a closed volume. Keep the independent-copy and NTFS execution warnings visible. |
| New volume | Default to `create <path> --quota 2GiB --chunk 64KiB --level 3`. Support 16/64/128/256 KiB and levels 1–9. Convert quota to checked positive bytes. Explain logical capacity reserves no disk. Validate local fixed NTFS, private parent or creatable new parent and absence of existing files or sidecars. Let the CLI enforce final checks. Focus the first invalid field. |
| Offline summary | Bind returned `uuid`, `quota`, `chunk`, `level` and `clean` to that selection. Offer a free drive letter, explicit **Mount** and **Check volume…**. Inspection alone cannot establish mount permission. Explain missing WinFsp, owner mismatch, incompatible format and occupied letters with a next action. |
| Mounted | Show filename, status, path, capacity, available bytes and host allocation, then compression, chunk size and handle count. Offer **Open drive** and **Unmount…**. Confirm the actual letter and filename with Cancel focused. Keep raw diagnostics in Details. |
| New volume while mounted | Preserve the active binding and tray summary. Allow creation at a separate eligible path. Show the new volume's offline result with Mount disabled until the original closes. Keep a visible way back to the active drive. Never issue stop using the new selection. |
| Recovery | On a closed volume offer inspect, `check <path> --full` and `export <path> <new-folder>`. Show check scope, node and chunk counts, logical bytes and orphans. For abnormal closure, advise preserving the entire directory and working on a duplicate. Never advertise repair. |
| Settings / About | Persist only opacity (60–100% in 1% steps), Reduce transparency and Reduce motion as preferences. Apply to both surfaces immediately. Reset to 78% and Windows accessibility defaults. Show experimental status, version and notices. |

For export, require a fresh destination outside mounts and the source directory. Explain possible sparse expansion and loss of original permissions and timestamps. Stream JSON Lines to a new user-accessible manifest outside the output tree. Treat it as private user data. Retain partial files and manifest on interruption, an aborted record, stream failure or nonzero exit. Offer **Open manifest** and a retry to a fresh location. Keep the standalone recovery CLI usable without the GUI.

### Mounted statistics

| Display | Source and behavior |
|---|---|
| Logical quota | Use `logical / quota` including open orphans. Clip the 40-segment read-only meter to the exact fraction. Avoid rounding up to full. Show **Unavailable** for invalid quota. |
| Available to write | Use `available` from the host. At zero, distinguish exhausted quota from insufficient host headroom. In the latter case advise freeing space outside the drive. |
| Allocated on host | Use `allocated`. Show `main`, `wal`, `shm` and `host_free` in Details. Sparse files and WAL make a simple savings ratio misleading. |
| Compression and chunk | Use cached create or inspect metadata for the bound volume. If `raw` is set, label future writes accordingly. Omit unknown settings after reconnect. Never inspect the live database. |
| Health | `handles` is advisory. `latched` overrides healthy status. Failed identity or stale stats suppress drive actions and replace healthy status with **Status unavailable**. |

Keep integer byte counts, show binary units and expose exact values in Details. Announce lifecycle changes and actionable faults once. Avoid announcing every poll.

## Tray behavior

1. Register one notification icon and restore it after Explorer restarts. Left click or keyboard activation restores the window. Right click, Menu or Shift+F10 toggles one custom GPUI popup. Keep filenames, paths and UUIDs out of the Windows tooltip.
2. Use a 316 DIP popup, 8 DIP anchor gap, 34 DIP minimum rows and 620 DIP maximum height constrained by the monitor work area. Recompute on DPI changes. Flip or clamp near edges and fall back to the invocation point. If popup creation fails, restore the main window.
3. Follow the [exact menu order and state substitutions](../ui-design-system/03-tray.md#mounted-menu). In the mounted state show the read-only summary, Show ZstdDrive, Open in Explorer, Unmount, New volume, Settings and Exit. Refresh on open. Replace drive commands with progress or status actions when the session is unresolved.
4. Focus the first enabled row for keyboard entry. Support arrows, Home/End, type-ahead, Enter and Space. Escape, Tab, outside click and lost activation dismiss. Suppress the opening release and cancel a pending activation if its target changes. Dismiss before showing dialogs or opening Explorer.
5. Closing the window with an active mount or job hides it and explains this once. Keep a reachable window if tray registration fails. When idle with no owned session, Close may exit. Explicit Exit while mounted defaults to **Keep running**. **Unmount and exit** waits for verified shutdown. Busy, failure or uncertainty keeps the app reachable. Never terminate the host as a shortcut.
