//! Per-volume maintenance. Draft changes follow the slider immediately. Only
//! completed gestures or committed number edits change the persisted schedule.
use crate::{
    desktop::{Desktop, Do, Page, Select, filename},
    input::TextInput,
    theme::*,
};
use gpui::{prelude::*, *};
use std::{
    f32::consts::PI,
    path::{Path, PathBuf},
    time::SystemTime,
};
use uuid::Uuid;
use zd_control::{SHRINK_MAX_MINUTES, SHRINK_MIN_MINUTES, ShrinkSchedule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Minutes,
    Hours,
    Days,
}
impl Period {
    const ALL: [Self; 3] = [Self::Minutes, Self::Hours, Self::Days];
    pub fn labels() -> Vec<String> {
        Self::ALL.map(|u| u.label().to_owned()).to_vec()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Minutes => "Minutes",
            Self::Hours => "Hours",
            Self::Days => "Days",
        }
    }
    fn minutes(self) -> u32 {
        match self {
            Self::Minutes => 1,
            Self::Hours => 60,
            Self::Days => 1440,
        }
    }
    fn best(minutes: u32) -> Self {
        if minutes.is_multiple_of(1440) {
            Self::Days
        } else if minutes.is_multiple_of(60) {
            Self::Hours
        } else {
            Self::Minutes
        }
    }
    fn min(self) -> u16 {
        SHRINK_MIN_MINUTES.div_ceil(self.minutes()) as u16
    }
    fn max(self) -> u16 {
        (SHRINK_MAX_MINUTES / self.minutes()) as u16
    }
    fn amount(self, minutes: u32) -> u16 {
        minutes
            .clamp(SHRINK_MIN_MINUTES, SHRINK_MAX_MINUTES)
            .div_ceil(self.minutes()) as u16
    }
    fn duration(self, amount: u16) -> u32 {
        u32::from(amount.clamp(self.min(), self.max())) * self.minutes()
    }
    // Give short intervals enough travel even in the 43,200-minute range.
    fn fraction(self, amount: u16) -> f32 {
        let lo = f32::from(self.min());
        let hi = f32::from(self.max());
        let n = f32::from(amount.clamp(self.min(), self.max()));
        if self == Self::Days {
            (n - lo) / (hi - lo)
        } else {
            (n / lo).ln() / (hi / lo).ln()
        }
    }
    fn dial_amount(self, ratio: f32) -> u16 {
        let ratio = ratio.clamp(0., 1.);
        let lo = f32::from(self.min());
        let hi = f32::from(self.max());
        let n = if self == Self::Days {
            lo + ratio * (hi - lo)
        } else {
            lo * (hi / lo).powf(ratio)
        };
        (n.round() as u16).clamp(self.min(), self.max())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn summary(minutes: u32) -> String {
    let unit = Period::best(minutes);
    let n = unit.amount(minutes);
    let name = unit.label().to_lowercase();
    format!(
        "Every {n} {}",
        if n == 1 {
            name.trim_end_matches('s')
        } else {
            &name
        }
    )
}

pub struct Picker {
    pub unit: Period,
    number: Entity<TextInput>,
    track: ScrollHandle,
    saved: Option<(Uuid, PathBuf, u32)>,
    dragging: bool,
}

impl Picker {
    pub fn new(w: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let number = cx.new(|cx| {
            let mut input = TextInput::new("1", "Interval value", cx);
            input.numeric_max = Some(Period::Days.max());
            input
        });
        cx.observe(&number, |_, _, cx| cx.notify()).detach();
        cx.on_blur(&number.focus_handle(cx), w, |s, w, cx| {
            s.apply_amount(w, cx)
        })
        .detach();
        Self {
            unit: Period::Days,
            number,
            track: ScrollHandle::new(),
            saved: None,
            dragging: false,
        }
    }
    fn value(&self, cx: &App) -> u16 {
        self.number
            .read(cx)
            .content
            .parse::<u16>()
            .unwrap_or(self.unit.min())
            .clamp(self.unit.min(), self.unit.max())
    }
    fn set(&self, amount: u16, w: &mut Window, cx: &mut Context<Desktop>) {
        let value = amount.clamp(self.unit.min(), self.unit.max()).to_string();
        let max = Some(self.unit.max());
        let input = self.number.read(cx);
        if input.content.as_ref() != value || input.numeric_max != max {
            self.number.update(cx, |input, cx| {
                input.numeric_max = max;
                input.set(&value, w, cx);
            });
        }
    }
}

impl Desktop {
    fn target(&self) -> Option<(Uuid, &Path)> {
        if matches!(self.page, Page::Active | Page::Volumes) {
            if let Some(session) = self.state.session.as_ref().filter(|s| s.verified())
                && (self.page == Page::Active || self.state.selected.is_none())
            {
                return Some((session.id.uuid, &session.id.path));
            }
            if let Some(v) = &self.state.selected {
                return Some((v.info.uuid, &v.path));
            }
        }
        None
    }
    pub fn prepare_interval(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let scheduled = self.target().and_then(|(id, path)| {
            self.settings
                .value
                .shrink_for(id, path)
                .and_then(|s| s.interval_minutes.map(|m| (id, path, m)))
        });
        let Some((uuid, path, minutes)) = scheduled else {
            self.interval.saved = None;
            self.interval.dragging = false;
            return;
        };
        if self
            .interval
            .saved
            .as_ref()
            .is_some_and(|(id, p, m)| *id == uuid && path == p && *m == minutes)
        {
            return;
        }
        self.interval.saved = Some((uuid, path.to_owned(), minutes));
        self.interval.unit = Period::best(minutes);
        self.interval.dragging = false;
        self.interval.set(self.interval.unit.amount(minutes), w, cx);
    }
    pub fn toggle_schedule(&mut self, cmd: Do) {
        let Some((id, path)) = self.target() else {
            return;
        };
        let mut next = self.settings.value.clone();
        let mut schedule = next
            .shrink_for(id, path)
            .cloned()
            .unwrap_or_else(|| ShrinkSchedule::new(id, path, now()));
        match cmd {
            Do::AfterUnmount => schedule.after_unmount = !schedule.after_unmount,
            Do::Periodic => {
                schedule.interval_minutes = if schedule.interval_minutes.is_some() {
                    None
                } else {
                    Some(1440)
                };
                schedule.enabled_at = now();
            }
            _ => return,
        }
        next.update_shrink(schedule);
        self.configure(next);
    }
    fn apply_amount(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let amount = self.interval.value(cx);
        self.interval.set(amount, w, cx);
        let minutes = self.interval.unit.duration(amount);
        let Some((id, path, previous)) = &mut self.interval.saved else {
            return;
        };
        if minutes == *previous {
            return;
        }
        let mut next = self.settings.value.clone();
        if let Some(item) = next
            .shrink
            .iter_mut()
            .find(|s| s.matches(*id, path) && s.interval_minutes.is_some())
        {
            item.interval_minutes = Some(minutes);
            item.enabled_at = now();
            *previous = minutes;
            self.configure(next);
            cx.notify();
        }
    }
    pub fn set_period(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let minutes = self.interval.unit.duration(self.interval.value(cx));
        self.interval.unit = Period::ALL[index];
        self.interval.set(self.interval.unit.amount(minutes), w, cx);
        self.apply_amount(w, cx);
    }
    fn adjust(&mut self, delta: i32, w: &mut Window, cx: &mut Context<Self>) {
        let n = (i32::from(self.interval.value(cx)) + delta).clamp(0, i32::from(u16::MAX));
        self.interval.set(n as u16, w, cx);
        self.apply_amount(w, cx)
    }
    fn drag_dial(&mut self, pos: Point<Pixels>, w: &mut Window, cx: &mut Context<Self>) {
        let b = self.interval.track.bounds();
        let dx = f32::from(pos.x - b.center().x);
        let dy = f32::from(b.bottom() - px(12.) - pos.y).max(0.);
        if dx.abs() + dy < 1. {
            return;
        }
        let fraction = 1. - dy.atan2(dx) / PI;
        let n = self.interval.unit.dial_amount(fraction);
        self.interval.set(n, w, cx);
    }
    fn end_dial(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.interval.dragging) {
            self.apply_amount(w, cx);
        }
    }
    fn interval_arrow(&self, up: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.t;
        let (name, icon, delta) = if up {
            ("Increase interval", "up", 1)
        } else {
            ("Decrease interval", "down", -1)
        };
        let p = &self.interval;
        let at_bound = p.value(cx) == if up { p.unit.max() } else { p.unit.min() };
        t.focus(row().id(name).role(Role::Button).aria_label(name))
            .justify_center()
            .w(px(30.))
            .h(px(18.))
            .rounded(px(3.))
            .when(!up, |d| d.border_t_1().border_color(tint(t.fg, 0.18)))
            .when(at_bound, |d| d.opacity(0.4))
            .cursor_pointer()
            .hover(move |d| d.bg(tint(t.fg, 0.12)))
            .on_click(cx.listener(move |s, _, w, cx| s.adjust(delta, w, cx)))
            .child(glyph(icon).size(px(17.)).text_color(rgb(t.fg)))
    }

    fn interval_fields(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let number = row()
            .id("interval-number")
            .gap_0()
            .bg(rgb(t.rail))
            .border_1()
            .border_color(rgb(t.edge))
            .rounded(px(6.))
            .in_focus(move |d| d.border_color(rgb(t.accent)))
            .font(t.font(true))
            .pl(px(10.))
            .w(px(65. * t.scale + 30.))
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let delta = match e.keystroke.key.as_str() {
                    "up" => 1,
                    "down" => -1,
                    "enter" => 0,
                    _ => return,
                };
                cx.stop_propagation();
                s.adjust(delta, w, cx)
            }))
            .child(div().flex_1().min_w_0().child(self.interval.number.clone()))
            .child(
                col()
                    .border_l_1()
                    .border_color(rgb(t.edge))
                    .child(self.interval_arrow(true, cx))
                    .child(self.interval_arrow(false, cx)),
            );
        row()
            .justify_center()
            .flex_wrap()
            .child(number)
            .child(self.selector(Select::Period, cx))
    }

    fn dial(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.interval;
        let unit = p.unit;
        let t = self.t;
        let amount = p.value(cx);
        let fraction = unit.fraction(amount);
        let weak = cx.weak_entity();
        let accessible = weak.clone();
        let arc = t
            .focus(div().id("interval-dial"))
            .role(Role::Slider)
            .aria_label("Shrink interval")
            .aria_numeric_value(f64::from(amount))
            .aria_numeric_value_step(1.)
            .aria_min_numeric_value(f64::from(unit.min()))
            .aria_max_numeric_value(f64::from(unit.max()))
            .aria_description(unit.label())
            .on_a11y_action(AccessibleAction::SetValue, move |data, w, cx| {
                if let Some(accesskit::ActionData::NumericValue(n)) = data
                    && n.is_finite()
                {
                    let _ = accessible.update(cx, |s, cx| {
                        s.interval.set(n.round() as u16, w, cx);
                        s.apply_amount(w, cx);
                    });
                }
            })
            .w_full()
            .h(px(176.))
            .track_scroll(&p.track)
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let delta = match e.keystroke.key.as_str() {
                    "left" | "down" => -1,
                    "right" | "up" => 1,
                    "home" => -65535,
                    "end" => 65535,
                    "pageup" => 10,
                    "pagedown" => -10,
                    _ => return,
                };
                cx.stop_propagation();
                s.adjust(delta, w, cx)
            }))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    s.interval.dragging = true;
                    s.drag_dial(e.position, w, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.end_dial(w, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.end_dial(w, cx)),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, _| {
                        paint_arc(b, t, fraction, w);
                        w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                            if phase.bubble() && e.pressed_button == Some(MouseButton::Left) {
                                let _ = weak.update(cx, |s, cx| {
                                    if s.interval.dragging {
                                        s.drag_dial(e.position, w, cx)
                                    }
                                });
                            }
                        });
                    },
                )
                .size_full(),
            );
        let controls = col()
            .block_mouse_except_scroll()
            .gap(px(8.))
            .items_center()
            .child(t.help("Repeat every"))
            .child(self.interval_fields(cx));
        let inside = t.scale <= 1.15 && !self.stacked;
        let min = match unit {
            Period::Minutes => "30 min",
            Period::Hours => "1 hour",
            Period::Days => "1 day",
        };
        let max = match unit {
            Period::Minutes => "43,200 min",
            Period::Hours => "720 hours",
            Period::Days => "30 days",
        };
        let mut ring = col().relative().w_full().max_w(px(328.)).child(arc).child(
            row()
                .justify_between()
                .child(t.help(min))
                .child(t.help(max)),
        );
        if inside {
            ring = ring.child(
                row()
                    .absolute()
                    .bottom(px(36.))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .child(controls),
            );
        } else {
            ring = ring.child(controls.mt(px(10.)));
        }
        row().w_full().justify_center().child(ring)
    }

    pub fn shrink_controls(&self, id: Uuid, path: &Path, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let item = self.settings.value.shrink_for(id, path);
        let periodic = item.is_some_and(|s| s.interval_minutes.is_some());
        let after = item.is_some_and(|s| s.after_unmount);
        let mut panel = t
            .panel()
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Automatic shrink"),
                    )
                    .when(periodic, |d| {
                        d.child(
                            t.help(summary(
                                self.interval.unit.duration(self.interval.value(cx)),
                            ))
                            .text_color(rgb(t.accent)),
                        )
                    }),
            )
            .child(self.toggle("After every clean unmount", after, Do::AfterUnmount, cx))
            .child(self.toggle("On a schedule", periodic, Do::Periodic, cx));
        if periodic {
            let help = "Choose 30 minutes to 30 days. Keep ZstdDrive running. If the volume is mounted when due, shrink waits for a clean unmount.";
            panel = panel.child(self.dial(cx)).child(t.help(help));
        } else {
            panel = panel.child(t.help(
                "Reclaim unused space while the volume is offline. The logical quota stays the same.",
            ));
        }
        panel
    }

    pub fn saved_schedules(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut panel=t.panel().child("Automatic shrink")
            .child(t.help("Change timing on the volume page. Remove a schedule here even if the file is unavailable."));
        for item in &self.settings.value.shrink {
            let mut summary = item.interval_minutes.map(summary).unwrap_or_default();
            if item.after_unmount {
                if !summary.is_empty() {
                    summary.push_str(" · ");
                }
                summary.push_str("After unmount");
            }
            panel = panel.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(t.data(filename(&item.path)).truncate())
                            .child(t.help(item.path.display().to_string()).truncate())
                            .child(t.help(summary)),
                    )
                    .child(self.button("Remove", Do::RemoveShrink(item.uuid), false, cx)),
            );
        }
        panel
    }
}

fn paint_arc(b: Bounds<Pixels>, t: Theme, fraction: f32, w: &mut Window) {
    let center = point(b.center().x, b.bottom() - px(12.));
    let radius = (b.size.width * 0.5 - px(12.))
        .min(b.size.height - px(24.))
        .max(px(1.));
    let at = |ratio: f32, r: Pixels| {
        let angle = PI * ratio;
        point(center.x - r * angle.cos(), center.y - r * angle.sin())
    };
    let dot = |center: Point<Pixels>, size_px: f32, color: Rgba, w: &mut Window| {
        let r = px(size_px * 0.5);
        let bounds = Bounds::new(point(center.x - r, center.y - r), size(r * 2., r * 2.));
        w.paint_quad(fill(bounds, color).corner_radii(r));
    };
    let mut ticks = PathBuilder::stroke(px(1.25));
    for i in 0..=24 {
        let n = i as f32 / 24.;
        ticks.move_to(at(n, radius - px(10.)));
        ticks.line_to(at(n, radius - px(if i % 4 == 0 { 18. } else { 14. })));
    }
    if let Ok(path) = ticks.build() {
        w.paint_path(path, tint(t.sub, 0.5));
    }
    for (end, color) in [(1., t.edge), (fraction, t.accent)] {
        if end <= 0. {
            continue;
        }
        let mut arc = PathBuilder::stroke(px(6.));
        arc.move_to(at(0., radius));
        for i in 1..=100 {
            arc.line_to(at(i as f32 * end / 100., radius));
        }
        if let Ok(path) = arc.build() {
            w.paint_path(path, rgb(color));
        }
        for n in [0., end] {
            dot(at(n, radius), 6., rgb(color), w)
        }
    }
    let knob = at(fraction, radius);
    dot(knob, 22., tint(t.accent, 0.18), w);
    dot(knob, 15., rgb(t.accent), w);
    dot(knob, 6., rgb(t.on), w);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn range_and_dial() {
        for unit in Period::ALL {
            assert_eq!(unit.fraction(unit.min()), 0.);
            assert_eq!(unit.fraction(unit.max()), 1.);
            assert_eq!(unit.dial_amount(-1.), unit.min());
            assert_eq!(unit.dial_amount(2.), unit.max());
            for n in unit.min()..=unit.max() {
                assert_eq!(unit.dial_amount(unit.fraction(n)), n);
                assert!((30..=43200).contains(&unit.duration(n)));
            }
        }
        assert_eq!(Period::Minutes.duration(0), 30);
        assert_eq!(Period::Hours.duration(721), 43200);
        assert_eq!(Period::Days.duration(31), 43200);
        assert_eq!(Period::Hours.amount(90), 2);
        assert_eq!(Period::Minutes.amount(1440), 1440);
    }
}
