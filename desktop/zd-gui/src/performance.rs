use crate::{desktop::*, theme::*};
use gpui::{prelude::*, *};
use std::time::Instant;
use zd_control::{Session, bytes};

impl Desktop {
    pub(crate) fn thread_control(&self, id: Option<uuid::Uuid>, cx: &mut Context<Self>) -> Div {
        let config = &self.settings.value;
        let n = id.map_or(config.compression_threads, |id| config.threads(id));
        let effective = if n == 0 {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(32)
        } else {
            n as usize
        };
        let kind = if id.is_some() {
            Select::VolumeThreads
        } else {
            Select::Threads
        };
        let help = if id.is_some() {
            format!(
                "Up to {effective} threads for this volume. Global follows Settings. Auto uses available CPU threads."
            )
        } else {
            format!(
                "Up to {effective} threads per volume. Auto uses available CPU threads, up to 32. Small writes may use fewer."
            )
        };
        self.t
            .panel()
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child("Compression threads")
                    .child(self.selector(kind, cx)),
            )
            .child(self.t.help(help))
    }

    pub(crate) fn gpu_default(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let explanation = "Applies to volumes using the global setting. DirectStorage checks large reads in parallel. CPU output is used until a faster GPU path qualifies.";
        t.panel()
            .child(self.toggle(
                "GPU decompression",
                self.settings.value.gpu_enabled,
                Do::GlobalGpu,
                cx,
            ))
            .child(t.help(explanation))
            .child(row().child(self.button(
                "Compare CPU and GPU",
                Do::Nav(Page::Benchmark),
                false,
                cx,
            )))
    }
    pub(crate) fn gpu_volume(
        &self,
        id: uuid::Uuid,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.t;
        let config = &self.settings.value;
        let current = config.gpu_overrides.get(&id).copied();
        let mut controls = row().flex_wrap().gap(px(6.));
        for (choice, label) in [
            (
                None,
                if config.gpu_enabled {
                    "Global · On"
                } else {
                    "Global · Off"
                },
            ),
            (Some(true), "On"),
            (Some(false), "Off"),
        ] {
            controls = controls.child(self.button(
                label,
                Do::VolumeGpu(id, choice),
                current == choice,
                cx,
            ));
        }
        let mut panel = t.panel().child(
            row()
                .flex_wrap()
                .justify_between()
                .child("GPU decompression")
                .child(controls),
        );
        if let Some(s) = self
            .state
            .session
            .as_ref()
            .filter(|s| s.id.uuid == id && s.verified())
            && let Some(stats) = &s.stats
        {
            let g = &stats.gpu;
            let status = if g.active == "probing" {
                "Checking DirectStorage support…".to_owned()
            } else if g.active == "shadow" {
                format!(
                    "DirectStorage comparison · {} batches checked · CPU serves reads",
                    g.batches
                )
            } else if g.requested == "off" {
                "CPU only".into()
            } else {
                format!("CPU · {}", g.reason)
            };
            panel = panel.child(t.help(status));
        } else if config.decoder(id) == "auto" {
            panel =
                panel.child(t.help("GPU comparison enabled on the next mount. CPU serves reads."));
        }
        if let Some(l) = path
            .to_str()
            .and_then(|p| p.chars().next())
            .filter(char::is_ascii_alphabetic)
        {
            let l = l.to_ascii_uppercase();
            panel = panel.child(row().child(self.button(
                &format!("Benchmark {l}:"),
                Do::TestDisk(l),
                false,
                cx,
            )));
        }
        panel
    }
    pub(crate) fn benchmark(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let b = &self.bench;
        let mut choices = row().flex_wrap().gap(px(8.));
        for d in &b.drives {
            if let Some(l) = d.drive.chars().next() {
                choices = choices.child(self.button(
                    &format!("{}  ·  Disk {}", d.drive, d.disk),
                    Do::Disk(l),
                    b.chosen == Some(l),
                    cx,
                ));
            }
        }
        let mut panel = t.panel().child("Host drive").child(choices);
        if let Some(d) = b
            .drives
            .iter()
            .find(|d| b.chosen.is_some_and(|l| d.drive.starts_with(l)))
        {
            panel = panel.child(t.help(format!(
                "{} free · {} above the safety reserve",
                bytes(d.free),
                bytes(d.usable)
            )));
            if d.usable < 96 << 20 {
                panel = panel.child(
                    t.help("Keep at least 96 MiB free above the host reserve.")
                        .text_color(rgb(t.warning)),
                );
            }
        }
        panel = panel.child(
            row()
                .flex_wrap()
                .gap(px(10.))
                .child(self.button(
                    if b.busy {
                        "Working…"
                    } else {
                        "Run benchmark"
                    },
                    Do::RunBench,
                    true,
                    cx,
                ))
                .child(self.button("Refresh drives", Do::Rescan, false, cx)),
        );
        let instructions = "Compare CPU compression and CPU/GPU reads using temporary .zdrive files on the selected disk. Each test verifies the data before cleanup.";
        let mut view = col()
            .gap(px(14.))
            .child(t.title("Drive benchmark"))
            .child(t.help(instructions))
            .child(panel);
        if let Some(m) = &b.message {
            view = view.child(t.help(m.clone()).text_color(rgb(t.error)));
        }
        if b.busy {
            return view.child(
                div()
                    .id("bench-progress")
                    .role(Role::Status)
                    .child("Testing storage, decoders and compression threads…"),
            );
        }
        if let Some(result) = b.chosen.and_then(|l| b.results.get(&l)) {
            if !result.writes.is_empty() {
                let mut writes = t.panel().child(div().id("write-title").role(Role::Heading)
                    .aria_label("CPU compression").child("CPU compression"))
                    .child(t.help("Median MiB/s · Level 3 · 64 KiB chunks · Five 16 MiB passes. Write includes compression, storage and flush."))
                    .child(row()
                        .child(t.help("Threads").flex_1())
                        .child(t.help("Encode").flex_1())
                        .child(t.help("Write").flex_1()));
                let peak = result.writes.iter().map(|v| v.mib_s).fold(0.0, f64::max);
                for r in &result.writes {
                    writes = writes.child(
                        row()
                            .id(("write-rate", r.threads as usize))
                            .role(Role::Status)
                            .aria_label(format!(
                                "{} {} · Encode {:.1} MiB/s · Write {:.1} MiB/s",
                                r.threads,
                                if r.threads == 1 { "thread" } else { "threads" },
                                r.encode_mib_s,
                                r.mib_s
                            ))
                            .child(t.data(r.threads.to_string()).flex_1())
                            .child(t.data(format!("{:.1}", r.encode_mib_s)).flex_1())
                            .child(
                                t.data(format!("{:.1}", r.mib_s))
                                    .flex_1()
                                    .when(r.mib_s == peak, |d| d.text_color(rgb(t.accent))),
                            ),
                    );
                }
                view = view.child(writes);
            }
            let mut chart = t.panel().child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(format!(
                        "Decompression  ·  {}  ·  Disk {}",
                        result.drive, result.disk
                    ))
                    .child(t.help("Median · MiB/s")),
            );
            let direct = &result.direct;
            let rate = if let Some(speed) = direct.mib_s {
                format!(
                    "{speed:.0} MiB/s · {} stored",
                    bytes(direct.bytes.unwrap_or_default())
                )
            } else {
                direct
                    .error
                    .clone()
                    .unwrap_or_else(|| "Unavailable".to_owned())
            };
            view=view.child(t.panel().child(self.kv("Unbuffered disk read",rate))
                .child(t.help("Stored bytes on disk. The decoder results below use logical bytes and a warm Windows cache.")));
            if let Some(device) = result.rows.iter().find_map(|r| r.device.as_ref()) {
                chart = chart.child(t.help(device.adapter.clone()));
            }
            let max = result
                .rows
                .iter()
                .filter_map(|r| r.mib_s)
                .fold(1f64, f64::max);
            for r in &result.rows {
                let speed = r.mib_s.unwrap_or_default();
                let color = if t.contrast
                    || r.device
                        .as_ref()
                        .is_none_or(|d| d.execution.contains("CPU"))
                {
                    t.accent
                } else {
                    0x66dbb9
                };
                let mut entry = col().gap(px(5.)).child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(r.name.clone())
                        .child(t.data(if r.error.is_some() {
                            "Unavailable".into()
                        } else {
                            format!("{speed:.0} MiB/s")
                        })),
                );
                if let Some(error) = &r.error {
                    entry = entry.child(t.help(error.clone()).text_color(rgb(t.warning)));
                } else {
                    let mut detail =
                        format!("p99 {:.2} ms", r.p99_us.unwrap_or_default() as f64 / 1000.);
                    if let Some(d) = &r.device {
                        detail.push_str(&format!(
                            "  ·  {}  ·  Readback {:.2} ms",
                            d.execution,
                            r.readback_us as f64 / 1000.
                        ));
                    }
                    entry = entry
                        .child(
                            div().rounded_full().h(px(7.)).bg(tint(t.fg, 0.08)).child(
                                div()
                                    .rounded_full()
                                    .h_full()
                                    .w(relative((speed / max) as f32))
                                    .bg(rgb(color)),
                            ),
                        )
                        .child(t.help(detail));
                }
                chart = chart.child(entry);
            }
            let note = format!(
                "{} logical · {} allocated · Five warm runs including verification and transfer. OS caching can raise scores above physical disk speed.",
                bytes(result.logical),
                bytes(result.allocated)
            );
            view = view.child(chart).child(t.help(note));
        }
        view
    }
    pub(crate) fn throughput(&self, s: &Session) -> Div {
        let t = self.t;
        let (read, write) = s.history.rates();
        let now = Instant::now();
        let samples: Vec<_> = s
            .history
            .points
            .iter()
            .map(|p| {
                (
                    now.saturating_duration_since(p.at).as_secs_f32(),
                    [p.read, p.write],
                )
            })
            .filter(|p| p.0 <= 3600.)
            .collect();
        let peak = samples
            .iter()
            .map(|p| p.1[0].max(p.1[1]))
            .max()
            .unwrap_or(0);
        let ceiling = peak
            .max(1024)
            .checked_next_power_of_two()
            .unwrap_or(u64::MAX);
        let colors = if t.contrast {
            [t.accent, t.fg]
        } else {
            [0x65dace, 0xa196ff]
        };
        let mut legend = row().flex_wrap().gap(px(20.));
        for (i, label) in [format!("Read  {read}"), format!("Write  {write}")]
            .into_iter()
            .enumerate()
        {
            legend = legend.child(
                row()
                    .gap(px(7.))
                    .child(div().size(px(8.)).rounded_full().bg(rgb(colors[i])))
                    .child(
                        t.data(label.clone())
                            .id(("speed", i))
                            .role(Role::Status)
                            .aria_label(label),
                    ),
            );
        }
        let graph = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let x = |ratio: f32| bounds.origin.x + bounds.size.width * ratio;
                let y = |ratio: f32| bounds.origin.y + bounds.size.height * ratio;
                let mut grid = PathBuilder::stroke(px(1.));
                for i in 0..=12 {
                    let u = i as f32 / 12.;
                    grid.move_to(point(x(u), y(0.)));
                    grid.line_to(point(x(u), y(1.)));
                }
                for i in 0..=4 {
                    let u = i as f32 / 4.;
                    grid.move_to(point(x(0.), y(u)));
                    grid.line_to(point(x(1.), y(u)));
                }
                if let Ok(p) = grid.build() {
                    window.paint_path(p, tint(t.fg, 0.105));
                }
                for (idx, color) in colors.into_iter().enumerate() {
                    for group in samples.chunk_by(|a, b| a.0 - b.0 <= 15.) {
                        if group.is_empty() {
                            continue;
                        }
                        let mut area = PathBuilder::fill();
                        let mut line = PathBuilder::stroke(px(1.8));
                        let mut end = x(1.);
                        for (i, (age, rates)) in group.iter().enumerate() {
                            let start = x(1. - age / 3600.);
                            let pos = point(start, y(1. - rates[idx] as f32 / ceiling as f32));
                            if i == 0 {
                                area.move_to(point(start, y(1.)));
                                line.move_to(pos);
                            } else {
                                line.line_to(pos);
                            }
                            area.line_to(pos);
                            end = start;
                        }
                        area.line_to(point(end, y(1.)));
                        area.close();
                        if let Ok(p) = area.build() {
                            window.paint_path(
                                p,
                                linear_gradient(
                                    180.,
                                    linear_color_stop(tint(color, 0.48), 0.),
                                    linear_color_stop(tint(color, 0.035), 1.),
                                ),
                            );
                        }
                        if let Ok(p) = line.build() {
                            window.paint_path(p, rgb(color));
                        }
                    }
                }
            },
        )
        .w_full()
        .h(px(158.))
        .flex_none();
        t.panel()
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        div()
                            .id("history-title")
                            .role(Role::Heading)
                            .aria_label("Throughput · Last hour")
                            .child("Throughput · Last hour"),
                    )
                    .child(t.help(format!("{}/s", bytes(ceiling)))),
            )
            .child(legend)
            .child(graph)
            .child(
                row()
                    .justify_between()
                    .children(["60 min", "45", "30", "15", "Now"].map(|label| t.help(label))),
            )
    }
}
