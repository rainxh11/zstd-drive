use crate::{
    native,
    theme::{token::*, *},
};
use gpui::{prelude::*, *};
use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use windows_sys::Win32::Foundation::RECT;
use zd_control::{Action, Row, Snapshot};

pub type Choice = (Action, u64, u64);
pub struct Popup {
    slot_epoch: u64,
    snap: Snapshot,
    rows: Vec<Row>,
    theme: Theme,
    focus: FocusHandle,
    selected: usize,
    pressed: Option<(usize, String)>,
    prefix: String,
    typed: Instant,
    scroll: crate::scroll::ScrollArea,
    send: Option<Sender<Choice>>,
}
fn header(s: &Snapshot, t: Theme) -> f32 {
    let rates = s.session.as_ref().is_some_and(|v| v.verified());
    TRAY_HEADER.max(16. + (38. + if rates { 18. } else { 0. }) * t.scale)
}
fn row_height(t: Theme) -> f32 {
    TRAY_ROW.max(20. * t.scale + 8.)
}
pub fn height(s: &Snapshot, t: Theme) -> f32 {
    let rows = s.menu();
    let hint = rows.iter().find_map(|r| r.disabled).map_or(0., |text| {
        let lines =
            (text.chars().count() as f32 * 6.6 * t.scale / (TRAY_WIDTH - 2. * TRAY_INSET)).ceil();
        lines * 18. * t.scale
    });
    let dividers = rows.iter().filter(|r| r.divider).count() as f32;
    (header(s, t)
        + 2. * (TRAY_INSET + 1.)
        + rows.len() as f32 * row_height(t)
        + 13. * dividers
        + hint)
        .ceil()
        .min(TRAY_MAXHEIGHT)
}
pub fn open(
    snap: Snapshot,
    slot_epoch: u64,
    t: Theme,
    rect: RECT,
    send: Sender<Choice>,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<Popup>>> {
    let bounds = Bounds::centered(None, size(px(TRAY_WIDTH), px(height(&snap, t))), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                ..Default::default()
            }),
            is_resizable: false,
            is_movable: false,
            is_minimizable: false,
            show: false,
            focus: false,
            window_background: t.background(),
            ..Default::default()
        },
        move |w, cx| {
            w.set_window_title("ZstdDrive menu");
            let fallback = send.clone();
            let view = cx.new(|cx: &mut Context<Popup>| {
                let focus = cx.focus_handle();
                w.focus(&focus, cx);
                cx.observe_window_activation(w, |p, w, _| {
                    if !w.is_window_active() {
                        p.dismiss(w)
                    }
                })
                .detach();
                Popup {
                    slot_epoch,
                    rows: snap.menu(),
                    snap,
                    theme: t,
                    selected: 0,
                    focus,
                    pressed: None,
                    prefix: String::new(),
                    typed: Instant::now(),
                    scroll: Default::default(),
                    send: Some(send),
                }
            });
            w.defer(cx, move |w, _| {
                if !native::popup(w, rect) {
                    w.remove_window();
                    let _ = fallback.send((Action::Show, 0, slot_epoch));
                }
            });
            view
        },
    )
}
fn next(rows: &[Row], current: usize, back: bool) -> usize {
    let n = rows.len();
    (1..=n)
        .map(|i| {
            if back {
                (current + n - i) % n
            } else {
                (current + i) % n
            }
        })
        .find(|i| rows[*i].disabled.is_none())
        .unwrap_or(0)
}
fn short(name: &str) -> String {
    if name.chars().count() <= 23 {
        return name.to_owned();
    }
    format!(
        "{}…{}",
        name.chars().take(12).collect::<String>(),
        name.chars()
            .skip(name.chars().count() - 9)
            .collect::<String>()
    )
}
impl Popup {
    pub fn sync(&mut self, s: &Snapshot, t: Theme, w: &mut Window, cx: &mut Context<Self>) {
        if self.rows != s.menu()
            || self.snap.generation != s.generation
            || self.snap.blocked != s.blocked
        {
            self.dismiss(w);
        } else {
            self.snap = s.clone();
            self.theme = t;
            cx.notify();
        }
    }
    pub fn dismiss(&mut self, w: &mut Window) {
        if self.send.take().is_some() {
            w.remove_window()
        }
    }
    fn choose(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let r = &self.rows[i];
        if r.disabled.is_some() {
            return;
        }
        if let Some(tx) = self.send.take() {
            let choice = (r.action, self.snap.generation, self.slot_epoch);
            w.remove_window();
            cx.defer(move |_| {
                let _ = tx.send(choice);
            });
        }
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = e.keystroke.key.as_str();
        match k {
            "tab" | "escape" | "menu" => return self.dismiss(w),
            "enter" | "space" => {
                if !e.is_held {
                    self.pressed = Some((self.selected, k.into()))
                }
                return;
            }
            "up" | "down" => self.selected = next(&self.rows, self.selected, k == "up"),
            "home" => self.selected = 0,
            "end" => self.selected = next(&self.rows, 0, true),
            _ if k.chars().count() == 1 => {
                if self.typed.elapsed() > Duration::from_millis(850) {
                    self.prefix.clear()
                }
                self.typed = Instant::now();
                self.prefix.push_str(&k.to_lowercase());
                if let Some(i) = self.rows.iter().position(|r| {
                    r.disabled.is_none() && r.label.to_lowercase().starts_with(&self.prefix)
                }) {
                    self.selected = i
                }
            }
            _ => return,
        }
        self.pressed = None;
        self.scroll.handle.scroll_to_item(self.selected + 1);
        cx.notify();
    }
    fn summary(&self) -> (String, String) {
        let s = &self.snap;
        if let Some(n) = s.retry {
            return (
                "Restarting zd-windows.exe".into(),
                format!("{} · Retry {n} of 5", s.letter),
            );
        }
        if let Some(session) = &s.session {
            let name = crate::filename(&session.id.path);
            let mut line = session.id.drive.clone();
            if session.verified()
                && let Some(v) = &session.stats
            {
                line.push_str(&format!(" · {} available", zd_control::bytes(v.available)));
                if v.handles > 0 {
                    line.push_str(&format!(" · {} handles", v.handles))
                }
            }
            return (format!("{} · {}", short(&name), session.status()), line);
        }
        if s.blocked {
            return (
                "Status unavailable".into(),
                "View details to resolve".into(),
            );
        }
        if let Some(v) = &s.selected {
            return (
                short(&crate::filename(&v.path)),
                s.operation.clone().unwrap_or("Offline".into()),
            );
        }
        (
            "ZstdDrive".into(),
            s.operation.clone().unwrap_or("No volume selected".into()),
        )
    }
}
impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (top, sub) = self.summary();
        let full = self
            .snap
            .session
            .as_ref()
            .map(|s| crate::filename(&s.id.path))
            .or_else(|| {
                self.snap
                    .selected
                    .as_ref()
                    .map(|v| crate::filename(&v.path))
            })
            .unwrap_or_default();
        let mut menu = t
            .text(col(), 14., 20.)
            .id("menu")
            .role(Role::Menu)
            .aria_label("ZstdDrive")
            .aria_description(format!("{full} {top} {sub}"))
            .track_focus(&self.focus)
            .size_full()
            .bg(tint(
                if t.contrast { t.bg } else { MENU },
                t.alpha.max(ALPHA_MENUTINTMIN),
            ))
            .rounded(px(RADIUS_MENU))
            .border_1()
            .border_color(tint(t.fg, ALPHA_RIM))
            .p(px(TRAY_INSET))
            .font(t.font(false))
            .text_color(rgb(t.fg))
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(|p, e: &KeyUpEvent, w, cx| {
                if p.pressed.take() == Some((p.selected, e.keystroke.key.clone())) {
                    p.choose(p.selected, w, cx)
                }
            }))
            .on_mouse_down_out(cx.listener(|p, _, w, _| p.dismiss(w)))
            .child(
                row()
                    .flex_none()
                    .h(px(header(&self.snap, t)))
                    .p(px(8.))
                    .gap(px(12.))
                    .child(logo(true, 38.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(top))
                            .child(t.help(sub).truncate())
                            .when_some(
                                self.snap.session.as_ref().filter(|s| s.verified()),
                                |d, s| {
                                    let (r, w) = s.history.rates();
                                    d.child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                t.help(format!("Read {r}"))
                                                    .text_size(px(11. * t.scale))
                                                    .truncate()
                                                    .text_color(rgb(t.accent)),
                                            )
                                            .child(
                                                t.help(format!("Write {w}"))
                                                    .text_size(px(11. * t.scale))
                                                    .truncate()
                                                    .text_color(rgb(t.fg)),
                                            ),
                                    )
                                },
                            ),
                    ),
            );
        for (i, r) in self.rows.iter().enumerate() {
            let active = self.selected == i;
            let disabled = r.disabled;
            let item = row()
                .id(("item", i))
                .role(Role::MenuItem)
                .aria_label(r.label.clone())
                .min_h(px(row_height(t)))
                .gap(px(TRAY_ICONGAP))
                .px(px(TRAY_ROWINSET))
                .rounded(px(6.))
                .when(active, |d| {
                    d.aria_active_descendant()
                        .border_2()
                        .border_color(rgb(t.accent))
                })
                .when_some(disabled, |d, reason| {
                    d.aria_description(reason).text_color(rgb(t.sub))
                })
                .when(disabled.is_none(), |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(tint(t.fg, ALPHA_HOVER)).text_color(rgb(t.accent)))
                        .active(|s| s.bg(tint(t.fg, ALPHA_PRESSED)))
                        .on_click(cx.listener(move |p, _, w, cx| p.choose(i, w, cx)))
                })
                .child(glyph(icon(r.action)).text_color(rgb(if active { t.accent } else { t.fg })))
                .child(div().flex_1().child(r.label.clone()));
            menu = menu.child(
                col()
                    .flex_none()
                    .when(r.divider, |d| {
                        d.child(
                            div()
                                .h(px(1.))
                                .mx(px(8.))
                                .my(px(6.))
                                .bg(tint(t.fg, ALPHA_RIM)),
                        )
                    })
                    .child(item),
            );
        }
        if let Some(reason) = self.rows.iter().find_map(|r| r.disabled) {
            menu = menu.child(t.help(reason))
        }
        self.scroll.attach(menu, t)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn skip_disabled_and_wrap() {
        let s = Snapshot {
            operation: Some("Checking".into()),
            ..Default::default()
        };
        let r = s.menu();
        let last = next(&r, 0, true);
        assert_eq!(r[last].action, Action::Settings);
        assert_eq!(next(&r, last, false), 0);
        assert!(short("very long example document.zdrive").ends_with(".zdrive"));
    }
    #[::core::prelude::v1::test]
    fn negative_monitor() {
        let work = RECT {
            left: -1920,
            right: 0,
            top: -200,
            bottom: 830,
        };
        let icon = RECT {
            left: -77,
            right: -52,
            top: 830,
            bottom: 873,
        };
        let r = native::placement(icon, work, 1.5, 310.);
        assert_eq!(r.right - r.left, 474);
        assert_eq!(r.bottom, 818);
    }
}
