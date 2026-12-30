use crate::{
    desktop::{Desktop, Select},
    theme::*,
};
use gpui::{prelude::*, *};
use zd_control::offline::QuotaUnit;

const MAX: u16 = QuotaUnit::MAX;
fn from_position(fraction: f32) -> u16 {
    1 + (fraction.clamp(0., 1.) * f32::from(MAX - 1)).round() as u16
}

impl Desktop {
    pub fn quota_value(&self, cx: &App) -> u16 {
        self.quota.read(cx).content.parse().unwrap_or(1)
    }

    pub fn set_quota(&mut self, value: u16, w: &mut Window, cx: &mut Context<Self>) {
        let value = value.clamp(1, MAX).to_string();
        if self.quota.read(cx).content.as_ref() != value {
            self.quota.update(cx, |input, cx| input.set(&value, w, cx));
        }
    }

    fn quota_step(&mut self, delta: i16, w: &mut Window, cx: &mut Context<Self>) {
        self.set_quota(self.quota_value(cx).saturating_add_signed(delta), w, cx)
    }

    fn move_quota(&mut self, x: Pixels, w: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.quota_track.bounds();
        let fraction = (x - bounds.left() - px(8.)) / (bounds.size.width - px(16.)).max(px(1.));
        self.set_quota(from_position(fraction), w, cx)
    }

    fn step_button(&self, up: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.t;
        let (label, icon, delta) = if up {
            ("Increase quota", "up", 1)
        } else {
            ("Decrease quota", "down", -1)
        };
        let at_limit = self.quota_value(cx) == if up { MAX } else { 1 };
        t.focus(row().id(icon).role(Role::Button).aria_label(label))
            .justify_center()
            .w(px(30.))
            .h(px(18.))
            .when(!up, |d| d.border_t_1().border_color(tint(t.fg, 0.18)))
            .rounded(px(3.))
            .cursor_pointer()
            .when(at_limit, |d| d.opacity(0.4))
            .hover(move |d| d.bg(tint(t.fg, 0.11)).text_color(rgb(t.accent)))
            .on_click(cx.listener(move |s, _, w, cx| s.quota_step(delta, w, cx)))
            .child(glyph(icon).size(px(17.)).text_color(rgb(t.fg)))
    }

    pub fn quota_controls(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let value = self.quota_value(cx);
        let fraction = f32::from(value - 1) / f32::from(MAX - 1);
        let weak = cx.weak_entity();
        let accessible = weak.clone();
        let slider = t
            .focus(row().id("quota-slider"))
            .role(Role::Slider)
            .aria_label("Logical quota")
            .aria_numeric_value(f64::from(value))
            .aria_numeric_value_step(1.)
            .on_a11y_action(AccessibleAction::SetValue, move |data, w, cx| {
                if let Some(accesskit::ActionData::NumericValue(n)) = data
                    && n.is_finite()
                {
                    let _ = accessible.update(cx, |s, cx| s.set_quota(n.round() as u16, w, cx));
                }
            })
            .aria_min_numeric_value(1.)
            .aria_max_numeric_value(f64::from(MAX))
            .aria_description(format!("{:?}", self.unit))
            .track_scroll(&self.quota_track)
            .h(px(38.))
            .px(px(8.))
            .min_w(px(88.))
            .flex_1()
            .cursor_pointer()
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let delta = match e.keystroke.key.as_str() {
                    "left" | "down" => -1,
                    "right" | "up" => 1,
                    "home" => -(MAX as i16),
                    "end" => MAX as i16,
                    "pageup" => 10,
                    "pagedown" => -10,
                    _ => return,
                };
                cx.stop_propagation();
                s.quota_step(delta, w, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    s.quota_drag = true;
                    s.move_quota(e.position.x, w, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.quota_drag = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.quota_drag = false),
            )
            .child(
                row()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .bg(rgb(t.edge))
                    .rounded_full()
                    .child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .bg(rgb(t.accent))
                            .rounded_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(relative(fraction))
                            .ml(px(-7.))
                            .size(px(14.))
                            .rounded_full()
                            .bg(rgb(t.accent)),
                    ),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        // Keep dragging when the pointer crosses the track ends.
                        w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                            if phase.bubble() && e.pressed_button == Some(MouseButton::Left) {
                                let _ = weak.update(cx, |s, cx| {
                                    if s.quota_drag {
                                        s.move_quota(e.position.x, w, cx)
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );

        let number = row()
            .id("quota-number")
            .gap_0()
            .bg(rgb(t.inset))
            .border_1()
            .border_color(rgb(t.edge))
            .rounded(px(6.))
            .in_focus(move |d| d.border_color(rgb(t.accent)))
            .font(t.font(true))
            .pl(px(10.))
            .w(px(62. * t.scale + 30.))
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let delta = match e.keystroke.key.as_str() {
                    "up" => 1,
                    "down" => -1,
                    "enter" => 0,
                    _ => return,
                };
                cx.stop_propagation();
                s.quota_step(delta, w, cx)
            }))
            .child(div().flex_1().min_w_0().child(self.quota.clone()))
            .child(
                col()
                    .border_l_1()
                    .border_color(rgb(t.edge))
                    .child(self.step_button(true, cx))
                    .child(self.step_button(false, cx)),
            );
        row()
            .w_full()
            .when(self.stacked, |r| r.flex_col().items_start())
            .child(
                row()
                    .when(self.stacked, |r| r.w_full())
                    .when(!self.stacked, |r| r.flex_1())
                    .child(slider),
            )
            .child(row().child(number).child(self.selector(Select::Unit, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn slider_round_trip_and_endpoints() {
        assert_eq!(from_position(-0.5), 1);
        assert_eq!(from_position(1.5), 1024);
        for n in 1..=MAX {
            assert_eq!(from_position(f32::from(n - 1) / 1023.), n);
        }
    }
}
