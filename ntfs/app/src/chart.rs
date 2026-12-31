use crate::engine::{Stats, rate};
use eframe::egui::*;
use std::collections::VecDeque;
pub const WRITE: Color32 = Color32::from_rgb(253, 244, 2);
pub const READ: Color32 = Color32::from_rgb(103, 224, 199);

// Group the integer part after rounding, preserving large counters exactly.
fn group(mut digits: String) -> String {
    let start = usize::from(digits.starts_with('-'));
    let mut end = digits.find('.').unwrap_or(digits.len());
    while end > start + 3 {
        end -= 3;
        digits.insert(end, ',');
    }
    digits
}
pub fn count(value: impl ToString) -> String {
    group(value.to_string())
}
pub fn decimal(value: f64, precision: usize) -> String {
    group(format!("{value:.precision$}"))
}

const PLAIN: Color32 = Color32::from_rgb(251, 191, 36);
const INDEXED: Color32 = Color32::from_rgb(45, 212, 191);
const TRACK: Color32 = Color32::from_rgb(40, 62, 80);

/// Each operation uses the slower of its two times as the full track width.
pub fn latency_pair(ui: &mut Ui, operation: &str, plain: f64, indexed: f64) {
    let ceiling = plain.max(indexed);
    ui.strong(operation);
    let value_font = FontId::monospace(13.);
    let name_font = FontId::proportional(13.);
    let value_width = ui
        .painter()
        .layout_no_wrap(
            format!("{} µs", decimal(ceiling, 2)),
            value_font.clone(),
            Color32::WHITE,
        )
        .size()
        .x
        .max(88.);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        for (name, value, color) in [
            ("Plain NTFS", plain, PLAIN),
            ("Indexed Zstd", indexed, INDEXED),
        ] {
            let (row, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::hover());
            let track = Rect::from_min_max(
                pos2(row.left() + 101., row.center().y - 6.),
                pos2(row.right() - value_width - 14., row.center().y + 6.),
            );
            let painter = ui.painter();
            let amount = format!("{} µs", decimal(value, 2));
            let text_color = ui.visuals().strong_text_color();
            painter.text(
                row.left_center(),
                Align2::LEFT_CENTER,
                name,
                name_font.clone(),
                text_color,
            );
            painter.text(
                row.right_center(),
                Align2::RIGHT_CENTER,
                &amount,
                value_font.clone(),
                text_color,
            );
            if track.is_positive() {
                painter.rect_filled(track, 4., TRACK);
                if value > 0. && ceiling > 0. {
                    let width = (track.width() * (value / ceiling) as f32)
                        .max(1.)
                        .min(track.width());
                    painter.rect_filled(
                        Rect::from_min_size(track.min, vec2(width, track.height())),
                        4.,
                        color,
                    );
                }
            }
            response.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Label,
                    true,
                    format!("{operation}, {name}, {amount}"),
                )
            });
        }
    });
}

/// The upper vertices follow the samples. Transparent bottom vertices let
/// the grid show through. A break in sampling starts a new strip.
fn area(points: &[(u64, Pos2)], floor: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    let mut prev = None;
    for &(time, p) in points {
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(p, color.gamma_multiply(0.48));
        mesh.colored_vertex(pos2(p.x, floor), Color32::TRANSPARENT);
        if let Some(last) = prev
            && time - last < 3000
        {
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i, i - 1, i + 1);
        }
        prev = Some(time);
    }
    mesh
}

#[derive(Default)]
pub struct History {
    points: VecDeque<(u64, [f64; 2])>,
    previous: Option<(u64, u64, u64)>,
    pub live: [f64; 2],
    pub peak: [f64; 2],
}
impl History {
    pub fn push(&mut self, s: &Stats) {
        let t = s.heartbeat;
        if let Some((old, a, b)) = self.previous {
            if old == t {
                return;
            }
            if old > t || a > s.input || b > s.output {
                *self = Self::default()
            } else {
                let elapsed = (t - old) as f64 / 1000.;
                self.live = [rate(s.input - a, elapsed), rate(s.output - b, elapsed)];
                for i in 0..2 {
                    self.peak[i] = self.peak[i].max(self.live[i]);
                }
                self.points.push_back((t, self.live));
                while self.points.front().is_some_and(|p| t - p.0 > 3600000) {
                    self.points.pop_front();
                }
            }
        }
        self.previous = Some((t, s.input, s.output));
    }
    pub fn plot(&self, ui: &mut Ui, minutes: u64, now: u64) {
        let span = minutes * 60000;
        let (bounds, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 164.), Sense::hover());
        let painter = ui.painter();
        let samples = self
            .points
            .iter()
            .filter(|v| now.saturating_sub(v.0) <= span);
        let high = samples.clone().flat_map(|s| s.1).fold(1f64, f64::max);
        let ceil = 2f64.powf(high.log2().ceil());
        let axis_width = painter
            .layout_no_wrap(decimal(ceil, 1), FontId::monospace(11.), Color32::WHITE)
            .size()
            .x
            + 12.;
        let chart = Rect::from_min_max(
            bounds.min + vec2(0., 9.),
            bounds.max - vec2(axis_width, 24.),
        );
        let grid = Stroke::new(1f32, Color32::from_gray(57));
        let x = |f: f32| chart.left() + f * chart.width();
        let y = |f: f32| chart.bottom() - f * chart.height();
        let text = |pos, align, label: String| {
            painter.text(
                pos,
                align,
                label,
                FontId::monospace(11.),
                Color32::from_gray(164),
            );
        };
        for i in 0..=12 {
            painter.vline(x(i as f32 / 12.), chart.y_range(), grid);
        }
        for i in 0..=4 {
            let f = i as f32 / 4.;
            painter.hline(chart.x_range(), y(f), grid);
            text(
                pos2(chart.right() + 7., y(f)),
                Align2::LEFT_CENTER,
                decimal(ceil * f as f64, 1),
            );
            let secs = minutes * 15 * (4 - i);
            let label = if secs == 0 {
                "Now".to_owned()
            } else if secs.is_multiple_of(60) {
                format!("{}m", secs / 60)
            } else {
                format!("{}s", secs)
            };
            text(
                pos2(x(f), chart.bottom() + 6.),
                if i == 0 {
                    Align2::LEFT_TOP
                } else {
                    Align2::CENTER_TOP
                },
                label,
            );
        }
        let px = |t: u64| x(1. - now.saturating_sub(t) as f32 / span as f32);
        let series = [0, 1].map(|i| {
            samples
                .clone()
                .map(|&(t, r)| (t, pos2(px(t), y((r[i] / ceil) as f32))))
                .collect::<Vec<_>>()
        });
        // Draw both fills before either outline so crossings stay legible.
        for (points, color) in series.iter().zip([WRITE, READ]) {
            let mesh = area(points, chart.bottom(), color);
            if !mesh.indices.is_empty() {
                painter.add(Shape::mesh(mesh));
            }
        }
        for (points, color) in series.iter().zip([WRITE, READ]) {
            for pair in points.windows(2) {
                let [(old, q), (t, p)] = [pair[0], pair[1]];
                if t - old < 3000 && (p.y < chart.bottom() || q.y < chart.bottom()) {
                    painter.line_segment([q, p], Stroke::new(1.8f32, color));
                }
            }
        }
        if let Some(cursor) = response.hover_pos()
            && chart.contains(cursor)
            && let Some((t, r)) = samples.min_by_key(|(t, _)| (px(*t) - cursor.x).abs() as i32)
        {
            painter.vline(px(*t), chart.y_range(), Stroke::new(1f32, Color32::GRAY));
            response.on_hover_text(
                RichText::new(format!(
                    "Compress {} MiB/s\nRead     {} MiB/s",
                    decimal(r[0], 1),
                    decimal(r[1], 1)
                ))
                .monospace(),
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_statistics() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(u64::MAX), "18,446,744,073,709,551,615");
        assert_eq!(decimal(999.999, 2), "1,000.00");
        assert_eq!(decimal(12345.67, 2), "12,345.67");
    }
    #[test]
    fn area_fades_to_zero_and_never_bridges_missing_samples() {
        let mesh = area(
            &[
                (1, pos2(0., 2.)),
                (201, pos2(1., 3.)),
                (3201, pos2(2., 1.)),
                (3401, pos2(3., 0.)),
            ],
            10.,
            READ,
        );
        assert_eq!(mesh.indices.len(), 12);
        assert!(mesh.indices[..6].iter().all(|&i| i < 4));
        assert!(mesh.indices[6..].iter().all(|&i| i >= 4));
        for pair in mesh.vertices.chunks(2) {
            assert!(pair[0].color.a() > 0);
            assert_eq!(pair[1].pos.y, 10.);
            assert_eq!(pair[1].color.a(), 0);
        }
    }
    #[test]
    fn rates_and_reset() {
        let mut h = History::default();
        let mut s = Stats {
            heartbeat: 1000,
            ..Default::default()
        };
        h.push(&s);
        s.input = 4 << 20;
        s.output = 2 << 20;
        s.heartbeat += 500;
        h.push(&s);
        assert_eq!(h.live, [8., 4.]);
        s.heartbeat += 500;
        h.push(&s);
        assert_eq!(h.live, [0.; 2]);
        assert_eq!(h.peak, [8., 4.]);
        s.input = 0;
        s.heartbeat += 500;
        h.push(&s);
        assert_eq!(h.peak, [0.; 2]);
    }
}
