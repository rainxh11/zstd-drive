//! Overlay scrollbars shared by the desktop, menus, dialogs and setup.
//! The canvas is absolutely positioned so the thumb never changes the scroll range.
use crate::theme::{Theme, tint};
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct ScrollArea {
    pub handle: ScrollHandle,
    state: Rc<State>,
}
#[derive(Default)]
struct State {
    last: Cell<Option<Instant>>,
    previous: Cell<Option<(Pixels, Pixels, Pixels)>>,
    drag: Cell<Option<Pixels>>,
    hover: Cell<bool>,
    timer: Cell<bool>,
}

fn dimensions(view: Pixels, max: Pixels, offset: Pixels) -> Option<(Pixels, Pixels, Pixels)> {
    let height = view - px(12.);
    // Ignore subpixel overflow from rounding a popup to a physical pixel.
    if max <= px(1.) || height <= px(24.) {
        return None;
    }
    let length = (height * (view / (view + max))).max(px(24.));
    let travel = height - length;
    Some((length, travel, travel * (-offset / max).clamp(0., 1.)))
}

impl ScrollArea {
    pub fn attach(&self, body: Stateful<Div>, t: Theme) -> Stateful<Div> {
        let handle = self.handle.clone();
        let scroll = handle.clone();
        let state = self.state.clone();
        let bar = canvas(
            move |_, w, _| {
                let b = handle.bounds();
                let max = handle.max_offset().y;
                let (len, travel, top) = dimensions(b.size.height, max, handle.offset().y)?;
                let track = Bounds::new(
                    point(b.right() - px(12.), b.top() + px(6.)),
                    size(px(12.), b.size.height - px(12.)),
                );
                let hit = w.insert_hitbox(track, HitboxBehavior::BlockMouseExceptScroll);
                Some((hit, len, travel, top, max))
            },
            move |_, geometry, w, cx| {
                let Some((hit, len, travel, top, max)) = geometry else {
                    state.previous.set(None);
                    state.drag.set(None);
                    return;
                };
                let now = Instant::now();
                let current = (scroll.bounds().size.height, max, scroll.offset().y);
                let hovered = hit.is_hovered(w);
                let hover_changed = state.hover.replace(hovered) != hovered;
                if state.previous.replace(Some(current)) != Some(current) || hover_changed {
                    state.last.set(Some(now));
                }
                let active = hovered || state.drag.get().is_some();
                let age = state
                    .last
                    .get()
                    .map_or(2., |start| start.elapsed().as_secs_f32());
                let opacity = if active || age < 1. {
                    1.
                } else if t.animate {
                    (1. - (age - 1.) / 0.18).max(0.)
                } else {
                    0.
                };
                if !active && age < 1. && !state.timer.replace(true) {
                    let state = state.clone();
                    w.spawn(cx, async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_secs_f32(1. - age))
                            .await;
                        state.timer.set(false);
                        let _ = cx.update(|w, _| w.refresh());
                    })
                    .detach();
                }
                if !active && age >= 1. && opacity > 0. {
                    w.request_animation_frame();
                }
                let start = hit.bounds.top();
                if opacity > 0. {
                    let width = if active { px(7.) } else { px(4.) };
                    let thumb = Bounds::new(
                        point(hit.bounds.center().x - width * 0.5, start + top),
                        size(width, len),
                    );
                    let color = if active { t.accent } else { t.sub };
                    w.paint_quad(
                        fill(thumb, tint(color, opacity * if active { 1. } else { 0.8 }))
                            .corner_radii(width * 0.5),
                    );
                }
                w.set_cursor_style(CursorStyle::PointingHand, &hit);
                let jump = move |y: Pixels, grab: Pixels, w: &mut Window| {
                    let fraction = ((y - start - grab) / travel).clamp(0., 1.);
                    scroll.set_offset(point(px(0.), -max * fraction));
                    w.refresh();
                };
                let hot = hit.clone();
                let drag = state.clone();
                let click = jump.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase.bubble() && e.button == MouseButton::Left && hit.is_hovered(w) {
                        let local = e.position.y - start - top;
                        let grab = if (px(0.)..=len).contains(&local) {
                            local
                        } else {
                            len * 0.5
                        };
                        drag.drag.set(Some(grab));
                        click(e.position.y, grab, w);
                        cx.stop_propagation();
                    }
                });
                let pointer = state.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, _| {
                    if !phase.capture() {
                        return;
                    }
                    if hot.is_hovered(w) != pointer.hover.get() {
                        w.refresh()
                    }
                    if let Some(grab) = pointer.drag.get() {
                        if e.pressed_button == Some(MouseButton::Left) {
                            jump(e.position.y, grab, w)
                        } else {
                            pointer.drag.set(None);
                            w.refresh()
                        }
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, _| {
                    if phase.capture()
                        && e.button == MouseButton::Left
                        && state.drag.take().is_some()
                    {
                        state.last.set(Some(Instant::now()));
                        w.refresh();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0();
        body.overflow_y_scroll()
            .track_scroll(&self.handle)
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn thumb_tracks_viewport() {
        assert!(dimensions(px(200.), px(0.), px(0.)).is_none());
        assert!(dimensions(px(200.), px(0.8), px(0.)).is_none());
        let (length, travel, y) = dimensions(px(200.), px(200.), px(-100.)).unwrap();
        assert_eq!((length, travel, y), (px(94.), px(94.), px(47.)));
        let (length, travel, y) = dimensions(px(200.), px(10000.), px(-10000.)).unwrap();
        assert_eq!(length, px(24.));
        assert_eq!(travel, y);
    }
}
