# 03 · Tray icon and custom context menu

Use [the text-free ICO](tray/ZstdDrive-tray.ico) for the Windows notification area. Its 16, 20, 24, 28, 32, 40, 48, 64 and 256 px frames share the transparent [PNG master](tray/ZstdDrive-tray.png). Select the closest device-pixel frame at the icon's monitor scale. Keep the artwork stable through state changes.

**Left click or keyboard activation** restores and focuses the main window. **Right click, Menu key or Shift+F10** opens one custom GPUI popup next to the tray icon. Repeating the gesture dismisses the open menu. No command requires a double click. A concise tooltip reads “ZstdDrive · Z: mounted · 819.2 MiB available”, “ZstdDrive · No drive mounted” or “ZstdDrive · Status unavailable”. Omit container paths, UUIDs and filenames from the Windows tooltip.

## Geometry and appearance

The [second study on the sheet](specimen.html) shows the mounted state at 100% scale. Use a titleless, non-resizable popup with its own focus scope and no taskbar entry. Use the monitor containing the tray anchor. Align the trailing edge toward the icon, with an 8 DIP gap to its rectangle. Prefer the side facing the work area. Flip or clamp inside that work area with 8 DIP clearance. Handle side taskbars, overflow flyouts and monitors with negative coordinates. If the rectangle is unavailable, use the invocation point.

| Part | Specification in DIP |
|---|---|
| Shell | 316 wide at normal scale, 8 inset, 12 radius, 90% minimum menu tint, standard shadow and rim |
| Summary | Noninteractive, 62 minimum height. 44 square plate, 38 emblem, 12 gap. First line has filename and status. Second has drive letter and writable bytes. |
| Row | 34 minimum, 6 radius, 10 horizontal padding, 18 outline glyph, 10 gap, Geist 14/20 medium |
| Pointed row | 9% white wash, yellow glyph and 3 × 16 yellow bar on the leading edge. Press increases the wash to 15%. |
| Keyboard focus | 2 yellow ring and 2 dark gap. Keep focus visible when the pointer is elsewhere. |
| Divider | 1 white at 14%, 8 horizontal inset, 6 above and below. Exclude from navigation. |

Grow the header for long status labels. Truncate only the middle of the filename, keeping its extension and the full accessible name. Permit wider rows and wrapping under scaling. Limit height to the lesser of 620 DIP or the available work area. Scroll commands into view. Never shrink text to force a fit.

## Mounted menu

| Order | Row | Effect |
|---|---|---|
| Header | **dev.zdrive** · Mounted / **Z: · 819.2 MiB** available | Read-only summary refreshed on opening |
| 1 | Show ZstdDrive | Restore the selected volume view |
| 2 | Open Z: in Explorer | Recheck the current binding, then open the drive root |
| 3 | Unmount Z:… | Bring the main window forward with the named confirmation |
| Divider | | |
| 4 | New volume… | Open the creation form, retaining the active mount. Do not auto-mount the result. |
| 5 | Settings… | Restore the Appearance page |
| Divider | | |
| 6 | Exit ZstdDrive… | Show the unmount-and-exit decision |

## State changes

Always keep Show ZstdDrive and Settings reachable. Replace only the volume-specific group and the exit label as follows. Never let a row change command under a pressed pointer or focused key. Cancel pending activation if its target or eligibility changes.

| Session | Summary and commands |
|---|---|
| No selection | “No volume selected”. Offer **Open container…**. Keep New volume. Exit directly when no operation is outstanding. |
| Selected, offline | “dev.zdrive · Offline”. Offer **Mount…** to choose a letter and **Recovery…**. Hide Explorer and Unmount. |
| Checking or mounting | “Checking dev.zdrive…” or “Mounting Z:…”. Show **View progress**. Suppress a second operation and explain why Exit must wait. |
| Open handles | Show the count in the summary. Keep Unmount available for confirmation. On a host busy reply, show “Z: is still in use. Close open files and retry.” Never force-close a handle. |
| Host space exhausted | “No writable space”. Keep Open and Unmount. **View storage details** explains freeing space on the host outside the volume. |
| Unmounting | “Waiting for Z: to close…”. Replace drive commands with **View progress**. Block duplicate stop, mount and exit. |
| Stale stats, wrong UUID or uncertain shutdown | “Status unavailable”. Offer **Refresh status** and **View details**. Remove drive-targeted commands. Never send stop to a replacement volume. |
| Latched error | “Storage error”. Prioritize **View details** and a verified controlled unmount. Offer offline recovery only after closure. Do not report a clean result on a failed exit. |

**Exit policy.** While mounted, offer **Keep running** by default and **Unmount Z: and exit**. Acknowledge that the container stays on disk. If the user accepts, keep the icon present until the matching host exits successfully. On timeout, error or a busy reply, remain open and explain the next step. With no owned mount or active work, **Exit ZstdDrive** closes immediately. Closing the window with an active mount or operation hides it to the tray and explains this once. If tray registration fails, keep a reachable window.

## Input and accessibility

- Open by keyboard with the first enabled row focused. Up/Down wrap over enabled commands. Home/End select the first/last. Type-ahead matches labels. Enter or Space runs the focused action once.
- Escape, outside click, loss of activation or Tab dismiss without dispatch. Restore focus to the invoker on keyboard cancellation. Do not steal focus from another app after an outside click.
- Close the popup before opening a dialog or Explorer. Require a press and release on the same enabled command. Suppress the opening pointer release. A delayed result belongs to the original UUID and operation.
- Expose menu and menu-item roles, status description, names and disabled reasons. Read the volume identity once on entry. Announce meaningful state transitions without announcing every stats refresh.
- After Explorer restarts, restore a single icon and current tooltip. If placement or acrylic fails, keep the same menu layout with solid colors. If the popup cannot open, restore the main window.
