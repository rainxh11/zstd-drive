use super::{MUTED, WRITE, note};
use egui::{style::HandleShape, *};

const MAX: usize = 32;

/// Zero follows the available CPU count. Keep it out of the numeric range
/// so the thumb always represents the number of threads that will run.
pub fn control(ui: &mut Ui, threads: &mut usize, effective: usize) {
    let mut auto = *threads == 0;
    let mut value = effective.clamp(1, MAX);
    let heading = ui
        .horizontal(|ui| {
            let heading = ui.label(RichText::new("Compression threads").size(17.).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let unit = if value == 1 { "thread" } else { "threads" };
                ui.label(
                    RichText::new(format!("{value} {unit}"))
                        .monospace()
                        .color(WRITE),
                );
                if ui.checkbox(&mut auto, "Auto").changed() {
                    *threads = if auto { 0 } else { value };
                }
            });
            heading.id
        })
        .inner;

    let rail = slider(ui, &mut value, 1..=MAX).labelled_by(heading);
    if rail.changed() {
        *threads = value;
    }
    // Match the circular handle's travel, inset by its radius at each end.
    let travel = rail.rect.x_range().shrink(rail.rect.height() / 2.5);
    let (_, labels) = ui.allocate_space(vec2(ui.available_width(), 13.));
    for n in [1, 8, 16, 24, MAX] {
        let x = lerp(travel, (n - 1) as f32 / (MAX - 1) as f32);
        ui.painter().text(
            pos2(x, labels.center().y - 3.),
            Align2::CENTER_CENTER,
            n.to_string(),
            FontId::monospace(12.),
            if value == n { WRITE } else { MUTED },
        );
    }
    note(
        ui,
        "Auto uses up to 32 logical processors. Drag the slider to set a fixed count.",
    );
}

pub(super) fn slider(
    ui: &mut Ui,
    value: &mut usize,
    range: std::ops::RangeInclusive<usize>,
) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = ui.available_width();
        ui.spacing_mut().slider_rail_height = 6.;
        ui.spacing_mut().interact_size.y = 24.;
        let visuals = ui.visuals_mut();
        visuals.selection.bg_fill = WRITE;
        let widgets = &mut visuals.widgets;
        widgets.inactive.bg_fill = Color32::from_rgb(69, 69, 75);
        widgets.inactive.corner_radius = CornerRadius::same(3);
        widgets.inactive.fg_stroke = Stroke::new(3f32, WRITE);
        for state in [&mut widgets.hovered, &mut widgets.active] {
            state.bg_fill = WRITE;
            state.fg_stroke = Stroke::new(2f32, Color32::WHITE);
            state.expansion = 1.;
        }
        let response = ui.add(
            Slider::new(value, range)
                .step_by(1.)
                .smart_aim(false)
                .handle_shape(HandleShape::Circle)
                .trailing_fill(true)
                .show_value(false),
        );
        if response.drag_started() || response.is_pointer_button_down_on() {
            response.request_focus();
        }
        response
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_then_step_with_keyboard_and_restore_auto() {
        let ctx = Context::default();
        let mut threads = 0;
        let frame = |threads: &mut usize, events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(540., 160.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let effective = if *threads == 0 { 12 } else { *threads };
                        control(ui, threads, effective);
                    });
                },
            )
        };
        let out = frame(&mut threads, vec![]);
        assert_eq!(threads, 0);
        let thumb = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Circle(c) if c.stroke.color == WRITE => Some(c.center),
                _ => None,
            })
            .unwrap();
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(
            &mut threads,
            vec![Event::PointerMoved(thumb), press(thumb, true)],
        );
        let end = pos2(535., thumb.y);
        frame(&mut threads, vec![Event::PointerMoved(end)]);
        frame(&mut threads, vec![press(end, false)]);
        assert_eq!(threads, MAX);
        let out = frame(
            &mut threads,
            vec![Event::Key {
                key: Key::ArrowLeft,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(threads, MAX - 1);
        let auto = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Auto" => Some(t.pos + t.galley.size() / 2.),
                _ => None,
            })
            .unwrap();
        frame(
            &mut threads,
            vec![Event::PointerMoved(auto), press(auto, true)],
        );
        frame(&mut threads, vec![press(auto, false)]);
        assert_eq!(threads, 0);
    }
}
