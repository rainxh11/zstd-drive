//! Windows owns the frame interactions. The dashboard draws the caption and
//! controls and DWM supplies the desktop acrylic behind the transparent client.
use egui::*;

use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{Dwm::*, Gdi::ScreenToClient},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::MARGINS,
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const CAPTION: f32 = 44.;
const BUTTON: f32 = 46.;
const SUBCLASS: usize = 0x5a45;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub opacity: u8,
    pub reduce_transparency: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            opacity: 78,
            reduce_transparency: false,
        }
    }
}
impl Appearance {
    fn tint(self, allowed: bool) -> u8 {
        if self.reduce_transparency || !allowed {
            100
        } else {
            self.opacity.clamp(60, 100)
        }
    }
}

fn transparency_allowed() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    if unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        )
    } == 0
        || contrast.dwFlags & HCF_HIGHCONTRASTON != 0
    {
        return false;
    }
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_u32("EnableTransparency"))
        .unwrap_or(1)
        != 0
}

// Match the old GPUI Blurred surface. An alpha of 1 enables the system's
// acrylic blur while leaving the visible tint to our renderer.
fn accent(hwnd: HWND, enable: bool) -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    #[repr(C)]
    struct Attribute {
        kind: u32,
        data: *mut u32,
        bytes: usize,
    }
    type Setter = unsafe extern "system" fn(HWND, *mut Attribute) -> i32;
    unsafe {
        let user32 = GetModuleHandleA(c"user32.dll".as_ptr().cast());
        let Some(entry) = GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr().cast())
        else {
            return false;
        };
        let setter: Setter = std::mem::transmute(entry);
        // ACCENT_POLICY: state, flags, ABGR tint, animation ID.
        let mut policy = if enable {
            [4u32, 0, 0x01000000, 0]
        } else {
            [0, 2, 0, 0]
        };
        let mut data = Attribute {
            kind: 19,
            data: policy.as_mut_ptr(),
            bytes: size_of_val(&policy),
        };
        setter(hwnd, &mut data) != 0
    }
}

pub fn acrylic(hwnd: HWND, enable: bool) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let set = |key: i32, value: i32| unsafe {
        DwmSetWindowAttribute(
            hwnd,
            key as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
    let backdrop = accent(hwnd, enable);
    if backdrop || !enable {
        return enable;
    }
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let extended = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) } >= 0;
    let kind = if enable && extended {
        DWMSBT_TRANSIENTWINDOW
    } else {
        DWMSBT_NONE
    };
    set(DWMWA_SYSTEMBACKDROP_TYPE, kind) && kind == DWMSBT_TRANSIENTWINDOW
}

fn region(p: POINT, size: RECT, zoomed: bool, scale: f32) -> u32 {
    let edge = if zoomed {
        0
    } else {
        (6. * scale).round() as i32
    };
    let side = if p.x < edge {
        -1
    } else if p.x >= size.right - edge {
        1
    } else {
        0
    };
    let end = if p.y < edge {
        -1
    } else if p.y >= size.bottom - edge {
        1
    } else {
        0
    };
    match (side, end) {
        (-1, -1) => HTTOPLEFT,
        (1, -1) => HTTOPRIGHT,
        (-1, 1) => HTBOTTOMLEFT,
        (1, 1) => HTBOTTOMRIGHT,
        (-1, _) => HTLEFT,
        (1, _) => HTRIGHT,
        (_, -1) => HTTOP,
        (_, 1) => HTBOTTOM,
        _ if p.y < (CAPTION * scale).round() as i32
            && p.x < size.right - (3. * BUTTON * scale).round() as i32 =>
        {
            HTCAPTION
        }
        _ => HTCLIENT,
    }
}
unsafe extern "system" fn frame_proc(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    // winit already removes the non-client area, including the maximized
    // monitor work-area adjustment. Keep native move/resize and double click.
    unsafe {
        match msg {
            WM_NCHITTEST => {
                let mut p = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                let mut size = RECT::default();
                if ScreenToClient(h, &mut p) != 0 && GetClientRect(h, &mut size) != 0 {
                    return region(
                        p,
                        size,
                        IsZoomed(h) != 0,
                        GetDpiForWindow(h).max(96) as f32 / 96.,
                    ) as isize;
                }
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(frame_proc), SUBCLASS);
            }
            _ => {}
        }
        DefSubclassProc(h, msg, w, l)
    }
}

pub struct Chrome {
    hwnd: HWND,
    pub prefs: Appearance,
    last_check: Instant,
    allowed: bool,
    requested: Option<bool>,
    pub tint: u8,
    grain: TextureHandle,
}
impl Chrome {
    pub fn new(cc: &crate::desktop::View, home: &Path) -> Self {
        let hwnd = cc.hwnd;
        if !hwnd.is_null() {
            unsafe {
                SetWindowSubclass(hwnd, Some(frame_proc), SUBCLASS, 0);
            }
        }
        let prefs = std::fs::read(home.join("appearance.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut seed = 17u32;
        let pixels = (0..512 * 512)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                Color32::from_white_alpha((seed >> 30) as u8)
            })
            .collect();
        let grain = cc.ctx.load_texture(
            "acrylic grain",
            ColorImage::new([512, 512], pixels),
            TextureOptions::NEAREST,
        );
        let mut chrome = Self {
            hwnd,
            prefs,
            grain,
            allowed: transparency_allowed(),
            last_check: Instant::now(),
            requested: None,
            tint: 100,
        };
        chrome.refresh();
        chrome
    }
    pub fn refresh(&mut self) {
        if self.last_check.elapsed() >= Duration::from_secs(2) {
            self.allowed = transparency_allowed();
            self.last_check = Instant::now();
        }
        let tint = self.prefs.tint(self.allowed);
        let request = tint < 100;
        if self.requested != Some(request) {
            self.requested = Some(request);
            self.tint = if acrylic(self.hwnd, request) {
                tint
            } else {
                100
            };
        } else if self.tint < 100 {
            self.tint = tint;
        }
    }
    pub fn decorate(&self, ui: &Ui, rect: Rect, can_hide: bool) {
        let zoomed = unsafe { IsZoomed(self.hwnd) != 0 };
        if self.tint < 100 {
            ui.painter().image(
                self.grain.id(),
                rect,
                Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.)),
                Color32::WHITE,
            );
        }
        if !zoomed {
            ui.painter().rect_stroke(
                rect,
                9.,
                Stroke::new(1f32, Color32::from_white_alpha(36)),
                StrokeKind::Inside,
            );
        }
        for (i, (cmd, name)) in [
            (SC_MINIMIZE, "Minimize"),
            if zoomed {
                (SC_RESTORE, "Restore")
            } else {
                (SC_MAXIMIZE, "Maximize")
            },
            (SC_CLOSE, if can_hide { "Close to tray" } else { "Close" }),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                pos2(rect.right() - BUTTON * (3 - i) as f32, rect.top()),
                vec2(BUTTON, CAPTION),
            );
            let response = ui
                .interact(r, ui.id().with(("caption", i)), Sense::click())
                .on_hover_text(name);
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
            let highlight =
                response.hovered() || response.has_focus() || response.is_pointer_button_down_on();
            if highlight {
                let bg = if cmd == SC_CLOSE {
                    Color32::from_rgb(195, 42, 55)
                } else {
                    Color32::from_white_alpha(if response.is_pointer_button_down_on() {
                        52
                    } else {
                        30
                    })
                };
                ui.painter().rect_filled(r.shrink(3.), 5., bg);
            }
            let stroke = Stroke::new(
                1.3f32,
                if highlight {
                    Color32::WHITE
                } else {
                    Color32::from_gray(216)
                },
            );
            let c = r.center();
            let icon = Rect::from_center_size(c, Vec2::splat(11.));
            let p = ui.painter();
            match cmd {
                SC_MINIMIZE => {
                    p.hline(icon.x_range(), c.y, stroke);
                }
                SC_MAXIMIZE => {
                    p.rect_stroke(icon, 1., stroke, StrokeKind::Middle);
                }
                SC_RESTORE => {
                    let rear = Rect::from_min_size(icon.min + vec2(2., -1.), Vec2::splat(10.));
                    let front = rear.translate(vec2(-3., 3.));
                    p.add(Shape::line(
                        vec![
                            pos2(rear.left(), front.top()),
                            rear.left_top(),
                            rear.right_top(),
                            rear.right_bottom(),
                            pos2(front.right(), rear.bottom()),
                        ],
                        stroke,
                    ));
                    p.rect_stroke(front, 1., stroke, StrokeKind::Middle);
                }
                _ => {
                    p.line_segment([icon.left_top(), icon.right_bottom()], stroke);
                    p.line_segment([icon.left_bottom(), icon.right_top()], stroke);
                }
            }
            if response.clicked() {
                unsafe {
                    PostMessageW(self.hwnd, WM_SYSCOMMAND, cmd as usize, 0);
                }
            }
        }
    }
}

pub fn tint(color: Color32, percent: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (percent as u16 * 255 / 100) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caption_and_resize_targets_survive_dpi_and_maximize() {
        for scale in [1., 1.25, 1.5, 2.] {
            let size = RECT {
                right: 1600,
                bottom: 1100,
                ..Default::default()
            };
            let hit = |x, y, zoom| region(POINT { x, y }, size, zoom, scale);
            assert_eq!(hit(1, 1, false), HTTOPLEFT);
            assert_eq!(hit(1598, 1098, false), HTBOTTOMRIGHT);
            assert_eq!(hit(1, 200, true), HTCLIENT);
            assert_eq!(hit(200, 27, false), HTCAPTION);
            assert_eq!(hit(1590, 30, true), HTCLIENT);
            assert_eq!(hit(300, 100, false), HTCLIENT);
        }
    }
    #[test]
    fn transparency_is_optional() {
        let mut p = Appearance::default();
        assert_eq!(p.tint(true), 78);
        assert_eq!(p.tint(false), 100);
        p.reduce_transparency = true;
        assert_eq!(p.tint(true), 100);
    }
}
