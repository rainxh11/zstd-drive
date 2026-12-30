use crate::native;
use gpui::{prelude::*, *};
use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};
use zd_control::{Action, Preferences};
#[allow(dead_code)]
pub mod token {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}
use token::*;

include!(concat!(env!("OUT_DIR"), "/icons.rs"));
pub struct Art;
impl AssetSource for Art {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(icon_bytes(path).map(Cow::Borrowed))
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
pub fn glyph(name: &'static str) -> Svg {
    svg().path(name).size(px(CONTROL_ICON)).flex_none()
}
pub fn icon(action: Action) -> &'static str {
    use Action::*;
    match action {
        Show => "app",
        New => "plus",
        Settings => "tools",
        Exit => "exit",
        Stop => "eject",
        Recovery => "recover",
        Refresh => "retry",
        Export => "export",
        OpenDrive | OpenContainer => "folder",
        Check => "check",
        Mount | ChooseDrive => "drive",
        _ => "info",
    }
}
pub fn logo(tray: bool, side: f32) -> Div {
    static BRAND: OnceLock<Arc<Image>> = OnceLock::new();
    static EMBLEM: OnceLock<Arc<Image>> = OnceLock::new();
    let image = if tray {
        EMBLEM.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../../ui-design-system/tray/ZstdDrive-tray.png").to_vec(),
            ))
        })
    } else {
        BRAND.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../../assets/logo.png").to_vec(),
            ))
        })
    };
    let plate = if tray { 44. } else { side };
    row()
        .justify_center()
        .flex_none()
        .h(px(plate))
        .w(px(if side == 116. { 134. } else { plate }))
        .rounded(px(8.))
        .bg(rgb(LOGOPLATE))
        .child(
            div()
                .id("logo")
                .role(Role::Image)
                .aria_label("ZstdDrive")
                .child(img(image.clone()).size(px(side))),
        )
}
pub fn row() -> Div {
    div().flex().items_center().gap(px(8.))
}
pub fn col() -> Div {
    div().flex().flex_col().min_w_0()
}
pub fn tint(rgb: u32, opacity: f32) -> Rgba {
    rgba((rgb << 8) | ((opacity * 255.).round() as u32))
}
static FACES: OnceLock<(&str, &str)> = OnceLock::new();
fn resolve(families: &[String]) -> (&'static str, &'static str) {
    let has = |name: &str| families.iter().any(|s| s == name);
    (
        if has("Geist") {
            "Geist"
        } else {
            ".SystemUIFont"
        },
        [
            "JetBrainsMono Nerd Font Mono",
            "JetBrainsMono NFM",
            "Consolas",
        ]
        .into_iter()
        .find(|v| has(v))
        .unwrap_or("Courier New"),
    )
}
pub fn fonts(cx: &App) {
    let ts = cx.text_system();
    for bytes in [
        &include_bytes!("../../../ui-design-system/fonts/Geist/Geist.ttf")[..],
        &include_bytes!(
            "../../../ui-design-system/fonts/JetBrainsMono/JetBrainsMonoNerdFontMono-Regular.ttf"
        )[..],
    ] {
        let _ = ts.add_fonts(vec![Cow::Borrowed(bytes)]);
    }
    FACES.get_or_init(|| resolve(&ts.all_font_names()));
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub fg: u32,
    pub sub: u32,
    pub bg: u32,
    pub card: u32,
    pub rail: u32,
    pub inset: u32,
    pub accent: u32,
    pub on: u32,
    pub edge: u32,
    pub ok: u32,
    pub warning: u32,
    pub error: u32,
    pub scale: f32,
    pub alpha: f32,
    pub animate: bool,
    pub contrast: bool,
}
impl Theme {
    pub fn new(p: Preferences) -> Self {
        let scale = native::registry(r"Software\Microsoft\Accessibility", "TextScaleFactor", 100)
            .clamp(100, 225) as f32
            / 100.;
        if let Some([bg, fg, accent, on]) = native::contrast() {
            return Self {
                fg,
                sub: fg,
                bg,
                card: bg,
                rail: bg,
                inset: bg,
                accent,
                on,
                edge: fg,
                ok: fg,
                warning: fg,
                error: fg,
                scale,
                alpha: 1.,
                animate: false,
                contrast: true,
            };
        }
        let solid = p.reduce_transparency
            || native::registry(
                r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "EnableTransparency",
                1,
            ) == 0;
        Self {
            fg: TEXT,
            sub: SECONDARY,
            bg: PANEL,
            card: GRAPHITE,
            rail: RAIL,
            inset: INSET,
            accent: ACCENT,
            on: ONACCENT,
            edge: CONTROLEDGE,
            ok: MOUNTED,
            warning: WARNING,
            error: ERROR,
            scale,
            alpha: if solid { 1. } else { p.opacity as f32 / 100. },
            animate: !p.reduce_motion && native::animations(),
            contrast: false,
        }
    }
    pub fn background(&self) -> WindowBackgroundAppearance {
        if self.alpha >= 1. {
            WindowBackgroundAppearance::Opaque
        } else {
            WindowBackgroundAppearance::Blurred
        }
    }
    pub fn font(&self, mono: bool) -> Font {
        let (ui, data) = *FACES.get().unwrap_or(&(".SystemUIFont", "Consolas"));
        if mono {
            let mut f = font(data);
            f.features = FontFeatures::disable_ligatures();
            f
        } else {
            font(ui)
        }
    }
    pub fn text(&self, d: Div, size: f32, line: f32) -> Div {
        d.text_size(px(self.scale * size))
            .line_height(px(self.scale * line))
    }
    #[track_caller]
    pub fn help(&self, s: impl Into<String>) -> Div {
        let loc = std::panic::Location::caller();
        self.text(div(), 13., 18.)
            .text_color(rgb(self.sub))
            .child(text!(s.into()).with_id(("help", loc.line() as usize)))
    }
    pub fn title(&self, s: impl Into<String>) -> Div {
        self.text(div(), 22., 28.)
            .font_weight(FontWeight::SEMIBOLD)
            .child(text!(s.into()))
    }
    pub fn data(&self, s: impl Into<String>) -> Div {
        self.text(div(), 13., 18.)
            .font(self.font(true))
            .child(text!(s.into()))
    }
    pub fn panel(&self) -> Div {
        col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(8.))
            .bg(rgb(self.inset))
            .border_1()
            .border_color(tint(self.fg, ALPHA_RIM))
    }
    pub fn focus(&self, d: Stateful<Div>) -> Stateful<Div> {
        let t = *self;
        d.focusable().tab_stop(true).focus_visible(move |s| {
            s.shadow(vec![
                BoxShadow {
                    inset: false,
                    color: rgb(t.bg).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                },
                BoxShadow {
                    inset: false,
                    color: rgb(t.accent).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(4.),
                },
            ])
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn fallback() {
        assert_eq!(resolve(&[]), (".SystemUIFont", "Courier New"));
        assert_eq!(
            resolve(&["Geist".into(), "Consolas".into()]),
            ("Geist", "Consolas")
        );
        assert_eq!(ACCENT, 0xfdf402);
        assert_eq!(TRAY_WIDTH, 316.);
    }
}
