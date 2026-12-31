use crate::engine::{Stats, rate};
use eframe::egui::*;
use std::collections::VecDeque;
pub const WRITE: Color32 = Color32::from_rgb(253, 244, 2);
pub const READ: Color32 = Color32::from_rgb(103, 224, 199);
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
        let chart = Rect::from_min_max(bounds.min + vec2(0., 9.), bounds.max - vec2(44., 24.));
        let painter = ui.painter();
        let samples = self
            .points
            .iter()
            .filter(|v| now.saturating_sub(v.0) <= span);
        let high = samples.clone().flat_map(|s| s.1).fold(1f64, f64::max);
        let ceil = 2f64.powf(high.log2().ceil());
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
                format!("{:.1}", ceil * f as f64),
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
        for (i, col) in [WRITE, READ].into_iter().enumerate() {
            let mut prev: Option<(u64, Pos2)> = None;
            for &(t, r) in samples.clone() {
                let p = pos2(px(t), y((r[i] / ceil) as f32));
                if let Some((old, q)) = prev
                    && t - old < 3000
                    && (p.y < chart.bottom() || q.y < chart.bottom())
                {
                    painter.line_segment([q, p], Stroke::new(1.8f32, col));
                }
                prev = Some((t, p));
            }
        }
        if let Some(cursor) = response.hover_pos()
            && chart.contains(cursor)
            && let Some((t, r)) = samples.min_by_key(|(t, _)| (px(*t) - cursor.x).abs() as i32)
        {
            painter.vline(px(*t), chart.y_range(), Stroke::new(1f32, Color32::GRAY));
            response.on_hover_text(format!(
                "Compress {:.1} MiB/s\nRestore {:.1} MiB/s",
                r[0], r[1]
            ));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
