# ZstdDrive · Windows desktop design plan

**Design review only.** This folder contains the proposed visual system, a static [design sheet](specimen.html), fonts and tray artwork. Open the sheet locally with the repository's assets folder alongside this one. All values on it are examples. There is no application code, working menu, storage connection or change to the CLI here.

The first screen answers three questions in order. Which container is mounted, how much can I write, and how can I open or safely disconnect it? Use a dark acrylic window with a quiet navigation rail, one bright action and a compact meter. Keep the most common tray actions one click away. Bring the main window forward for decisions that need a path, a drive letter or confirmation.

| Design reference | What it covers |
|---|---|
| [Foundations](01-foundations.md) | Logo treatment, measured colors, acrylic recipe, type and motion |
| [Desktop and components](02-desktop.md) | GPUI and GPUIKit responsibilities, component states, storage flows and copy |
| [Tray menu](03-tray.md) | Layout, commands, keyboard navigation, busy states, exit and recovery |
| [Design tokens](tokens.json) | Proposed sRGB values, logical dimensions and transition times |
| [Review checklist](04-review.md) | Asset checks, proposed acceptance tests and evidence sources |

### Brand assets

| App logo | Tray artwork |
|:--:|:--:|
| <img src="../assets/logo.png" width="144" alt="ZstdDrive full logo"> | <img src="tray/ZstdDrive-tray.png" width="112" alt="Drive emblem with no wordmark"> |
| [Original PNG](../assets/logo.png) | [Transparent PNG](tray/ZstdDrive-tray.png) · [Windows ICO](tray/ZstdDrive-tray.ico) |

Use **ZstdDrive** as the visible app name, matching the supplied logo. Keep the existing `.zdrive` extension, `zdrive.exe` command and 50LAB ZDrive product identifiers intact. This plan targets Windows 11 and the experimental storage model described in the [project README](../README.md) and [release notes](../RELEASE.md).

### Proposed scope

- Design around one selected container and one foreground mount under this window's control. Other sessions may exist. Never select a different drive just because it acquired the same letter.
- Closing the main window hides it to the tray while it owns a mount. Exit requires a clean unmount first. No background service, auto-mount, deletion, migration or automatic repair.
- Use GPUI for windows and layout. Build each control locally using GPUIKit interaction patterns and these visual roles. Use MPC-BE's current font pair and Canopy material proportions. The yellow and charcoal come from ZstdDrive.
- The dark palette is the initial design. Respect Windows contrast themes, text scaling, reduced transparency and reduced motion. The static sheet simulates the desktop behind the glass. Native behavior remains to be verified during implementation.
