# 01 · Foundations

## Identity

Place the **unaltered [app logo](../assets/logo.png)** on a flat warm gray plate in the rail, welcome view and About. The 1254 × 1254 source includes transparent space. Fit the whole square at 116 DIP in a 134 × 116 plate, radius 8. Use a 180 DIP square on the welcome view. Preserve its aspect ratio, colors and original wordmark. Avoid shadows inside the art, lettering overlays and a second typed brand beside the lockup. The accessible name is “ZstdDrive”.

The [tray variant](tray/ZstdDrive-tray.png) is a transparent, centered reinterpretation of the emblem with the wordmark removed. Keep its Z, two yellow panels, open seam and two lights. It is a generated variation, so its outline and color differ slightly from the original. Use the [multi-size ICO](tray/ZstdDrive-tray.ico) in the notification area. Use the PNG for the 38 DIP menu emblem on a 44 DIP plate. Never crop the full logo into the tray. Keep status in the tooltip and menu, leaving the small silhouette unobstructed.

## Palette

The source is textured. Median RGB values across 80 × 40 pixel interior samples starting at (370,370) and (760,465) both give **#FDF402**. The drive face at (320,710) gives **#2F2E2F**, with the lid one blue level lower. Those are the two brand anchors. The neutrals below extend graphite. Status colors are separate functional choices.

| Role | sRGB | Use |
|---|---|---|
| Acid yellow | `#FDF402` | Primary action, selected rail indicator, logical usage, keyboard ring |
| On yellow | `#1B1A1C` | Primary text and glyphs |
| Graphite | `#2F2E2F` | Raised controls and solid cards |
| Rail / panel / popup | `#171619` / `#201F21` / `#222123` | Tints and solid equivalents |
| Recess / meter track | `#19181A` / `#555456` | Quota block and unfilled segments |
| Primary / supporting text | `#F7F6F3` / `#C5C3BF` | Labels and secondary copy |
| Control outline | `#989695` | Edges that identify input fields or an off switch |
| Logo plate | `#87847E` | Background behind supplied art |
| Mounted / caution / error | `#86E1BA` / `#FFD18A` / `#FF9B97` | Dot, triangle or crossed circle accompanied by a status label |

Keep one filled yellow command per decision area. Never use yellow alone to signal failure. Give focus a 2 DIP yellow ring after a 2 DIP gap, including on the yellow primary action, where the gap must be opaque charcoal. When text overlays an unpredictable background, first add a local solid inset.

**Measured solid pairs** use the sRGB relative luminance ratio. Ink on yellow is 14.96:1. Main and secondary text on panel are 15.19:1 and 9.33:1. Yellow and graphite against the logo plate are 3.22:1 and 3.63:1. Check the final composited colors against at least 4.5:1 for body text and 3:1 for meaningful controls and focus. Thin decorative separators can be subtler. For example, error text on a brightened `#515052` panel measures only 3.97:1, so place it on opaque graphite.

## Acrylic

Follow MPC-BE's Canopy settings material. From back to front, use a desktop blur targeting 24 DIP, a dark area tint at 78%, static monochrome grain at 1.2%, and a 1 DIP white inner rim at 14%. Shadow offset (0,12), blur 36, black at 28%. Apply the rail and content tints in adjacent regions. Keep every letter, icon and focus ring sharp. Use one backdrop per surface. The recessed stats area can be nearly opaque.

Allow 60–100% tint in 1% steps, keyboard page step 5%. For the menu, use the greater of the requested opacity and 90% to stabilize text above arbitrary wallpaper. Use opaque panels if blur is unavailable, a contrast check fails, transparency is reduced or the user chooses 100%. Remove noise in solid mode. Follow system foreground, background, highlight and highlight text in Windows contrast themes. Retain text, check marks and geometry.

## Typography

Use the [Geist variable face](fonts/Geist/Geist.ttf) and [JetBrainsMono Nerd Font Mono Regular](fonts/JetBrainsMono/JetBrainsMonoNerdFontMono-Regular.ttf) from MPC-BE's Canopy 1.1 FontPlan. This matches its current typography crate. Preserve the [Geist OFL](fonts/Geist/OFL.txt), [Mono OFL](fonts/JetBrainsMono/OFL.txt) and [Nerd Fonts notices](fonts/JetBrainsMono/Nerd-Fonts-LICENSE.txt).

| Role | Family | Size / line in DIP | Weight |
|---|---|---|---|
| Page / window title | Geist | 22 / 28 · 16 / 22 | 600 · 500 |
| Group heading | Geist | 15 / 20 | 600 |
| Navigation, button, menu item | Geist | 14 / 20 | 500 |
| Body / help / tooltip | Geist | 14 / 20 · 13 / 18 · 12 / 16 | 400 · 400 · 500 |
| Capacity values | Mono | 14 / 20 | 400 |
| Paths, UUID, percentages and counts | Mono | 13 / 18 | 400 |

[Token](tokens.json) type entries are family, size, line height and weight. Resolve the bundled faces before measuring. Fall back to system sans for Geist, then try JetBrainsMono NFM, Consolas and system monospace for the fixed-width roles. Use zero tracking, disable ligatures on data and preserve LTR order for paths and drive letters. Avoid synthetic bold. Reserve the widest formatted value in a metric column. Show full paths on focus and allow copying.

## Rhythm and motion

Start on a 4 DIP grid. Use 8 between glyph and button label, 12 between related controls, 16 inside blocks and 24 around the body. Radii are 6 for controls, 8 for groups, 12 for surfaces. Outline icons use a 24-unit viewBox and 1.75 strokes, rounded ends, drawn at 18 DIP. Avoid font glyphs for functional icons.

Hover and press take 90 and 60 ms. Toggle travel takes 120 ms. Pages fade and rise 4 DIP in 150 ms. Reveal and hide use 140 and 180 ms, with at most 4 DIP travel. Enter with cubic-bezier(.2,0,0,1), exit with (.4,0,1,1). Menus take input immediately and release focus immediately on dismissal. Never delay an operation for a transition. Either Windows or the app can request reduced motion. Drop travel, cap fades at 60 ms and replace spinning indicators with status text.
