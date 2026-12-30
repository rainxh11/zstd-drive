# 04 · Review and handoff

## Evidence behind the design

The supplied logo is the source of the brand colors and the app lockup. The desktop and popup are static visual studies. The sample assumes an inspected 2 GiB container on Z: with 60% logical usage, 819.2 MiB available and 512 MiB allocated on NTFS. These are illustrative values.

| Local reference | Decision |
|---|---|
| [MPC-BE typography](../../mpc-be/crates/typography/src/lib.rs) and [Canopy 1.1](../../mpc-be/ui-design-system/FontPlan/README.md) | Use Geist and JetBrainsMono Nerd Font Mono with the current text roles. |
| [Canopy surfaces](../../mpc-be/ui-design-system/03-Components.md) and [settings window](../../mpc-be/crates/preferences/src/window.rs) | Use the acrylic recipe, opacity control, keyboard focus and motion proportions. |
| [MPC-BE GPUIKit adaptations](../../mpc-be/crates/preferences/src/gpuikit/mod.rs) and [tray popup](../../mpc-be/src/tray_menu.rs) | Use locally styled controls and a separate popup. Command grouping and storage decisions are specific to ZstdDrive. |
| [CLI](../crates/zd-cli/src/main.rs), [host](../crates/zd-windows/src/adapter.rs), [Windows control](../crates/zd-platform/src/win.rs) and [release limits](../RELEASE.md) | Existing commands, stats fields, busy handling, UUID checks and shutdown outcome. |

The MPC-BE references assume a sibling checkout at `D:\WebProjects\mpc-be`. The included fonts and notices are local copies. The design sheet only needs this folder and the original logo. It has no scripts, external network resources or active controls.

## Future acceptance checks

These checks are for a later implementation. The static specimen cannot establish Windows behavior.

- **Brand.** Confirm the full app logo on welcome, rail and About. Compare the unobstructed text-free tray mark on light and dark taskbars at 100%, 125%, 150%, 175%, 200% and 250%. Inspect the two lights and gap at 16 px. Consider optical adjustment only if the smallest frames lose recognition.
- **Legibility.** Verify both loaded faces and the fallback path with fonts unavailable. Check 100–200% text, long file paths, translated labels, keyboard focus and Narrator reading order. Compare dark, white and patterned wallpapers, solid fallback and Windows contrast themes. Measure rendered foreground/background pairs.
- **Desktop.** Review first launch, invalid path, missing WinFsp, occupied drive letter, normal mount, zero quota headroom, low host space, stale response and latched failure. Confirm the quota meter never implies physical savings. Test the narrowest window with every command reachable.
- **Tray.** Test pointer and keyboard invocation, mixed-DPI displays, overflow area, Explorer restart, lost focus and a menu open during an external state change. Verify one invocation causes at most one dispatch and no unexpected main-window activation.
- **Lifecycle.** With disposable data, exercise busy handles, mount identity changes, shutdown timeout, nonzero host exit, clean exit and failed tray registration. No silent unmount, host termination or false success. Confirm unrelated mounts stay untouched.
- **Recovery.** Verify offline check and export to a fresh folder, including interrupted export and access to its manifest. No automatic repair, deletion or overwriting. Retain the experimental-use warning.

No GPUI dependency, native event handler, runtime preference, executable or packaging change is part of this design delivery.
