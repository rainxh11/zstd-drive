//! A separate, focusable egui viewport for the notification area. All
//! callbacks run on the dashboard's event loop, outside the Win32 subclass.
use super::{ADD, BENCH, EXIT, FOLDERS, ID, OPEN, SCAN, SETTINGS, Summary, Window};
use crate::chrome;
use egui::{self, *};
use std::{cell::Cell, rc::Rc, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect},
        WindowsAndMessaging::*,
    },
};

const ACCENT: Color32 = Color32::from_rgb(253, 244, 2);
const FG: Color32 = Color32::from_rgb(247, 246, 243);
const MUTED: Color32 = Color32::from_rgb(197, 195, 191);
const ROWS: [(usize, &str, Key); 7] = [
    (OPEN, "Open ZstdDrive", Key::O),
    (FOLDERS, "Folders", Key::F),
    (ADD, "Add folder…", Key::A),
    (SCAN, "Scan now", Key::S),
    (BENCH, "Benchmark", Key::B),
    (SETTINGS, "Settings", Key::T),
    (EXIT, "Exit ZstdDrive", Key::X),
];
const WIDTH: f32 = 316.;
const ROW: f32 = 35.;
const GAP: f32 = 13.;

fn placement(icon: RECT, work: RECT, scale: f32, height: f32) -> RECT {
    let dip = |n: f32| (n * scale).round() as i32;
    let gap = dip(8.);
    let w = dip(WIDTH).min((work.right - work.left - 2 * gap).max(1));
    let h = dip(height).min((work.bottom - work.top - 2 * gap).max(1));
    let mut x = icon.right - w;
    let mut y = if icon.top - gap - h >= work.top + gap {
        icon.top - gap - h
    } else {
        icon.bottom + gap
    };
    if icon.right <= work.left || icon.left >= work.right {
        x = if icon.right <= work.left {
            icon.right + gap
        } else {
            icon.left - gap - w
        };
        y = icon.bottom - h;
    }
    x = x.max(work.left + gap).min(work.right - gap - w);
    y = y.max(work.top + gap).min(work.bottom - gap - h);
    RECT {
        left: x,
        right: x + w,
        top: y,
        bottom: y + h,
    }
}
fn anchor(hwnd: HWND, location: usize) -> (RECT, RECT, f32) {
    unsafe {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: ID as u32,
            ..Default::default()
        };
        let mut icon = RECT::default();
        if Shell_NotifyIconGetRect(&id, &mut icon) < 0 {
            let mut point = POINT {
                x: location as i16 as i32,
                y: (location >> 16) as i16 as i32,
            };
            if location == 0 || (point.x == -1 && point.y == -1) {
                GetCursorPos(&mut point);
            }
            icon = RECT {
                left: point.x,
                top: point.y,
                right: point.x,
                bottom: point.y,
            };
        }
        let monitor = MonitorFromRect(&icon, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut mi);
        let (mut x, mut y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (icon, mi.rcWork, x.max(96) as f32 / 96.)
    }
}
pub(super) struct Menu {
    rect: RECT,
    handle: Cell<HWND>,
    opened: Instant,
    focused: Cell<bool>,
    selected: Cell<usize>,
    keyboard: Cell<bool>,
    acrylic: Cell<bool>,
    last_tint: Cell<u8>,
    online: bool,
}
impl Menu {
    pub fn new(hwnd: HWND, location: usize, online: bool) -> Self {
        let (icon, work, scale) = anchor(hwnd, location);
        let height = 18. + ROWS.len() as f32 * ROW + 3. * GAP + if online { 86. } else { 62. };
        Self {
            rect: placement(icon, work, scale, height),
            handle: Cell::new(std::ptr::null_mut()),
            opened: Instant::now(),
            focused: Cell::new(false),
            selected: Cell::new(0),
            keyboard: Cell::new(false),
            acrylic: Cell::new(false),
            last_tint: Cell::new(0),
            online,
        }
    }
    pub fn hide(&self) {
        let hwnd = self.handle.get();
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
    pub fn place(&self, hwnd: HWND, tint: u8) {
        if self.handle.get().is_null() {
            unsafe {
                self.handle.set(hwnd);
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                SetWindowLongW(
                    hwnd,
                    GWL_EXSTYLE,
                    ((ex | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW) as i32,
                );
                let r = self.rect;
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_SHOWWINDOW | SWP_FRAMECHANGED,
                );
                SetForegroundWindow(hwnd);
            }
        }
        let hwnd = self.handle.get();
        if self.last_tint.replace(tint) != tint {
            self.acrylic.set(chrome::acrylic(hwnd, tint < 100));
        }
    }
    pub fn render(&self, ctx: &Context, parent: &Rc<Window>) {
        let tint = self.last_tint.get();
        let focused = unsafe { GetForegroundWindow() == self.handle.get() };
        let info = parent.summary.borrow().clone();
        if focused {
            self.focused.set(true)
        }
        if (!focused && (self.focused.get() || self.opened.elapsed().as_secs() >= 1))
            || info.online != self.online
            || ctx.input(|i| {
                i.viewport().close_requested()
                    || i.key_pressed(Key::Escape)
                    || i.key_pressed(Key::Tab)
            })
        {
            parent.dismiss_menu();
            return;
        }
        let mut selected = self.selected.get();
        let enabled = |idx: usize| ROWS[idx].0 != SCAN || info.can_scan;
        if !enabled(selected) {
            selected = 0
        }
        let mut command = None;
        let mut moved = false;
        ctx.input(|i| {
            if i.pointer.delta() != Vec2::ZERO {
                self.keyboard.set(false)
            }
            if i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowUp) {
                let step = if i.key_pressed(Key::ArrowUp) {
                    ROWS.len() - 1
                } else {
                    1
                };
                loop {
                    selected = (selected + step) % ROWS.len();
                    if enabled(selected) {
                        break;
                    }
                }
                moved = true;
            } else if i.key_pressed(Key::Home) {
                selected = 0;
                moved = true
            } else if i.key_pressed(Key::End) {
                selected = ROWS.len() - 1;
                moved = true
            } else if i.key_pressed(Key::Enter) || i.key_pressed(Key::Space) {
                command = Some(ROWS[selected].0)
            } else if let Some((_, &(id, _, _))) = ROWS
                .iter()
                .enumerate()
                .find(|(idx, (_, _, key))| enabled(*idx) && i.key_pressed(*key))
            {
                command = Some(id);
            }
        });
        if moved {
            self.keyboard.set(true)
        }
        let opacity = if self.acrylic.get() {
            tint.max(90)
        } else {
            100
        };
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(chrome::tint(Color32::from_rgb(34, 33, 35), opacity))
                    .stroke(Stroke::new(1f32, Color32::from_white_alpha(36)))
                    .corner_radius(11)
                    .inner_margin(8),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                summary(ui, &info, &parent.emblem);
                divider(ui);
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        for (idx, &(id, title, key)) in ROWS.iter().enumerate() {
                            if id == BENCH || id == EXIT {
                                divider(ui);
                            }
                            let label = if id == EXIT && info.online {
                                "Exit and keep filter running"
                            } else {
                                title
                            };
                            let active = enabled(idx);
                            let (rect, r) = ui.allocate_exact_size(
                                vec2(ui.available_width(), ROW),
                                if active {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            r.widget_info(|| {
                                WidgetInfo::labeled(WidgetType::Button, active, label)
                            });
                            if active && r.hovered() && !self.keyboard.get() {
                                selected = idx;
                            }
                            let hot = active
                                && (if self.keyboard.get() {
                                    selected == idx
                                } else {
                                    r.hovered()
                                });
                            if active && r.clicked() {
                                command = Some(id);
                            }
                            if active && r.hovered() {
                                ctx.set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if moved && selected == idx {
                                r.scroll_to_me(None)
                            }
                            let p = ui.painter();
                            if hot {
                                p.rect_filled(
                                    rect,
                                    6.,
                                    Color32::from_white_alpha(if r.is_pointer_button_down_on() {
                                        38
                                    } else {
                                        23
                                    }),
                                );
                                p.rect_filled(
                                    Rect::from_center_size(
                                        pos2(rect.left() + 2., rect.center().y),
                                        vec2(3., 16.),
                                    ),
                                    2.,
                                    ACCENT,
                                );
                                if self.keyboard.get() {
                                    p.rect_stroke(
                                        rect.shrink(1.),
                                        6.,
                                        Stroke::new(1.5f32, ACCENT),
                                        StrokeKind::Inside,
                                    );
                                }
                            }
                            let fg = if active { FG } else { Color32::from_gray(130) };
                            glyph(
                                p,
                                id,
                                pos2(rect.left() + 20., rect.center().y),
                                if hot { ACCENT } else { fg },
                            );
                            p.text(
                                pos2(rect.left() + 40., rect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                FontId::proportional(14.),
                                fg,
                            );
                            p.text(
                                pos2(rect.right() - 12., rect.center().y),
                                Align2::RIGHT_CENTER,
                                key.name(),
                                FontId::monospace(11.),
                                if hot { ACCENT } else { Color32::from_gray(144) },
                            );
                        }
                    });
            });
        self.selected.set(selected);
        if let Some(id) = command {
            parent.choose(id);
        }
    }
}
fn divider(ui: &mut Ui) {
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), GAP));
    ui.painter().hline(
        r.x_range().shrink(8.),
        r.center().y,
        Stroke::new(1f32, Color32::from_white_alpha(36)),
    );
}
fn summary(ui: &mut Ui, info: &Summary, icon: &TextureHandle) {
    let (r, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), if info.online { 86. } else { 62. }),
        Sense::hover(),
    );
    let p = ui.painter();
    let c = pos2(r.left() + 30., r.center().y);
    p.rect_filled(
        Rect::from_center_size(c, Vec2::splat(44.)),
        8.,
        Color32::from_rgb(135, 132, 126),
    );
    p.image(
        icon.id(),
        Rect::from_center_size(c, Vec2::splat(38.)),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
    let x = r.left() + 64.;
    let line = |y, text: &str, font, color| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap.max_width = (r.right() - x - 4.).max(1.);
        job.wrap.max_rows = 1;
        let g = p.layout_job(job);
        p.galley(pos2(x, y - g.size().y / 2.), g, color);
    };
    let y = r.center().y;
    if info.online {
        line(y - 20., &info.status, FontId::proportional(15.), FG);
        line(y, &info.throughput, FontId::monospace(11.), ACCENT);
        line(
            y + 19.,
            &info.cache.replace(" / ", "/").replace("Cache ", ""),
            FontId::monospace(11.),
            MUTED,
        );
    } else {
        line(y - 10., &info.status, FontId::proportional(15.), FG);
        line(
            y + 10.,
            "Connect from Overview",
            FontId::proportional(13.),
            MUTED,
        );
    }
}
fn glyph(p: &Painter, id: usize, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5f32, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    let path = |points: &[(f32, f32)]| {
        p.add(Shape::line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    match id {
        OPEN => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(16., 14.)),
                2.,
                stroke,
                StrokeKind::Middle,
            );
            path(&[(-8., -3.), (8., -3.)]);
            path(&[(-3., -3.), (-3., 7.)]);
        }
        FOLDERS => path(&[
            (-8., 6.),
            (-8., -6.),
            (-2., -6.),
            (0., -4.),
            (8., -4.),
            (8., 6.),
            (-8., 6.),
        ]),
        ADD => {
            path(&[(-7., 0.), (7., 0.)]);
            path(&[(0., -7.), (0., 7.)]);
        }
        SCAN => {
            for sign in [-1., 1.] {
                let arc = (0..=16)
                    .map(|i| c + Vec2::angled(0.18 + i as f32 * 0.14) * 6.8 * sign)
                    .collect();
                p.add(Shape::line(arc, stroke));
                path(&[
                    (-5.2 * sign, 0.8 * sign),
                    (-5.2 * sign, 4.6 * sign),
                    (-1.4 * sign, 4.6 * sign),
                ]);
            }
        }
        BENCH => {
            for (x, y) in [(-6., 0.), (0., -7.), (6., -3.)] {
                path(&[(x, 7.), (x, y)])
            }
        }
        SETTINGS => {
            p.circle_stroke(c, 4.8, stroke);
            p.circle_stroke(c, 1.5, stroke);
            for i in 0..8 {
                let dir = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + dir * 5., c + dir * 8.], stroke);
            }
        }
        EXIT => {
            path(&[(-1., -7.), (-7., -7.), (-7., 7.), (-1., 7.)]);
            path(&[(-2., 0.), (8., 0.)]);
            path(&[(4., -4.), (8., 0.), (4., 4.)]);
        }
        _ => {}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_clamped_to_monitor() {
        let work = RECT {
            left: -1920,
            top: -100,
            right: 0,
            bottom: 980,
        };
        for (x, y) in [(-68, 980), (-1910, -120), (-1930, 60), (0, 470)] {
            let r = placement(
                RECT {
                    left: x,
                    top: y,
                    right: x + 10,
                    bottom: y + 10,
                },
                work,
                1.5,
                380.,
            );
            assert!(
                r.left >= work.left + 12
                    && r.right <= work.right - 12
                    && r.top >= work.top + 12
                    && r.bottom <= work.bottom - 12
            );
            assert_eq!(r.right - r.left, 474);
        }
    }
}
