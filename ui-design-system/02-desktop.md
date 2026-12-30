# 02 · Desktop and custom controls

## Window

Start at 808 × 560 DIP, minimum 440 × 440. A 158 DIP rail holds the complete app logo, Volumes, New volume, Recovery and bottom-aligned Settings. The right side starts with a 44 DIP draggable caption with standard Windows minimize, maximize and close behaviors. Keep resize borders and caption hit targets clear. Use 24 DIP content padding and a separately scrolling body.

Read down the [mounted example](specimen.html) from filename and explicit “Mounted on Z:” status to container path, logical quota, available bytes and host allocation. Put compression, chunk size and handle count below. Finish with **Open Z:**, **Unmount…** and the experimental storage warning. Keep raw diagnostics in a details disclosure. When another container is needed, return to Volumes to select it. Do not silently switch the target of an active mount.

Below 660 DIP, move navigation to a horizontal strip. Use the full logo in the welcome and About views, preserve a compact logo in the strip when space permits, and give icon-only controls names and tooltips. Keep system caption actions available. Below 328 DIP usable body width, stack metrics and actions. Let text wrap and rows grow at large text sizes. Scroll vertically before truncating actions. The narrow sheet is a composition study, with window chrome omitted.

## GPUI and GPUIKit

GPUI owns the desktop window, transient popup, layout, focus, keyboard actions and presentation. Follow MPC-BE's approach to GPUIKit, where the controls adapt input, switch, slider and icon-button behavior to locally owned state. Use the GPUIKit 0.9.0 adaptations in MPC-BE as the design reference. The exact dependency and compatible GPUI revision remain implementation choices. Retain applicable MIT notices for any reused code.

Every visible control uses the ZstdDrive metrics and colors, including hover, validation, disabled, focus and context menu states. Treat the quota display and drive status as custom read-only elements. A single presentation model should provide the selected path, verified UUID and drive, mount lifecycle, latest stats, operation and last error to both windows. A menu command and its matching toolbar command use the same eligibility rule. File pickers and Explorer remain Windows surfaces.

| Proposed component | Anatomy and behavior |
|---|---|
| Acrylic surface | Single tinted region, inner rim, solid fallback. Do not blur descendants. |
| Navigation item | 38 high with 10 inset and gap. Selected item uses yellow text, 11% yellow wash and a 3 × 16 leading mark. One selected page. |
| Button / icon button | 34 high and 12 side padding, or 36 square hit area. Primary uses yellow, hover #FFF853, pressed #E2DA02. Secondary uses an outlined neutral surface. Icon buttons have accessible names and a 450 ms tooltip. |
| Text and path field | 34 minimum, 10 inset, 6 radius. Keep selection, IME and paste behavior. Browse sits beside the field. Explain invalid input inline and move focus to the first error after submission. |
| Drive and chunk selectors | Show chosen value and chevron. Popup rows have a leading check for selection. Up/Down moves, Enter accepts, Escape restores. Report letter collisions without choosing another letter automatically. |
| Switch and opacity slider | Switch 40 × 22, thumb 16, inset 3. One target includes the caption. Space toggles. Slider has a 36 high hit area, 3 high track, 12 thumb and stable numeric percentage. Arrows adjust, Home/End reach bounds. |
| Quota meter | 12 high, 40 segments, 2 gap. Fill clipped to the exact fraction, even inside a segment. Show percentage and used / total as text. No thumb or pointer action. |
| Status and notice | Shape, label and optional next step. Unknown values say “Unavailable”. Reserve live announcements for lifecycle changes and actionable faults. |
| Dialog | One focused decision, 420 DIP preferred width, 20 padding. Name the specific file and drive. Keep Cancel first in focus for disruption. Escape cancels before dispatch. |
| Tray command | Shared outline glyph, readable label and highlight. Use the [tray spec](03-tray.md) for grouping and input. |

Neutral hover and press overlay the text color at 9% and 15%. Disabled glyphs use 45% opacity. Keep the reason in readable supporting text. Busy controls keep their width and use a verb such as “Checking…” with duplicate activation suppressed. Separate hover, keyboard focus and selection. Disabled actions never dispatch.

## Screen decisions

1. **Welcome / Volumes.** Offer **Open container…** and **New volume…**. Explain “Only files written to this drive are included. Keep independent copies.” Keep direct program execution on NTFS. Do not scan the computer for volumes.
2. **New volume.** Request a new local fixed NTFS path, default 2 GiB logical quota, 64 KiB chunks and compression level 3. Offer 16, 64, 128 and 256 KiB and levels 1–9. Explain that quota reserves no disk space. Validate private parent, path and units. Never overwrite. **Create volume** ends on the offline summary with the path and UUID. Mount is explicit.
3. **Offline summary.** Inspect a closed container. Show its UUID, quota, chunk and compression level. Offer a free drive letter, **Mount**, and **Check volume…**. Explain a missing WinFsp runtime, incompatible format or owner mismatch. Leave offline tools reachable. An unclean volume must pass the host's checks before the UI reports writable status.
4. **Mounting.** Show the requested drive and a phase label. Do not invent progress or claim success on launch. Require a matching UUID from the mounted host. If the letter is taken, return to the selector with the original settings intact.
5. **Mounted.** Open the verified drive root in Explorer. For **Unmount…**, show “Unmount Z:? Close files using dev.zdrive first. The container stays on disk.” Provide **Cancel** and **Unmount Z:**. Revalidate identity, use the bound UUID and wait for host exit. A busy response keeps the mount visible and offers **Retry**. A shutdown timeout leaves status unconfirmed.
6. **Offline recovery.** Offer Inspect, Full check and Export to new folder. Preserve the full backing directory with sidecars after abnormal shutdown. Advise working on a duplicate. Require a fresh destination outside the mount. Keep the manifest accessible and retain partial output on error. Explain that sparse files can expand and export does not restore NTFS permissions or timestamps. Never imply repair.
7. **Settings.** Limit initial preferences to acrylic opacity, Reduce transparency and Reduce motion. Show the current effect on both surfaces. Reset to 78% and Windows accessibility preferences. About carries the original logo, the experimental-build label and font notices.

## Data labels

| Label | Source and interpretation |
|---|---|
| Logical quota | Mounted `logical / quota` including open orphans. Bound the drawing to 0–100%. Show unavailable for absent or invalid quota. Avoid rounding a non-full value up to 100%. |
| Available to write | Use `available` directly. The host accounts for reserve and write headroom. If it is zero while quota remains, explain the host-space constraint. |
| Allocated on host | `allocated` includes `main + wal + shm`. Show the parts in Details. Sparse holes and log overhead make a simple “compression savings” label misleading. |
| Compression / chunk | Use format metadata from create or offline inspect keyed to UUID. Mounted `raw` overrides the label for future writes. Omit unknown values. Never inspect a live backing database to fill a gap. |
| Open handles / health | Use `handles` as an advisory count. The host decides whether stopping is possible. A set `latched` flag takes precedence over a healthy badge. Offer diagnostics and a controlled stop. |

Keep bytes exact internally, use binary units and expose raw bytes in details. The design sheet rounds to two decimals in GiB and one in MiB. If stats fail, mark the last sample stale with its timestamp, remove the healthy badge and disable drive-targeted actions until identity is confirmed.
