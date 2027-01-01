#[path = "threads.rs"]
mod threads;
use crate::{
    chart::{History, READ, WRITE, count, decimal, latency_pair},
    chrome,
    engine::{Action, Stats, now, rate},
    policy::{self, Rule, Settings},
    shell,
};
use anyhow::Result;
use egui::*;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BG: Color32 = Color32::from_rgb(23, 22, 25);
const SURFACE: Color32 = Color32::from_rgb(33, 32, 35);
const TEXT: Color32 = Color32::from_rgb(247, 246, 243);
const MUTED: Color32 = Color32::from_rgb(185, 183, 182);
const WARN: Color32 = Color32::from_rgb(255, 192, 122);

fn note(ui: &mut Ui, s: impl Into<String>) {
    ui.label(RichText::new(s).color(MUTED).size(13.));
}
fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(chrome::tint(SURFACE, 82))
        .stroke(Stroke::new(1f32, Color32::from_gray(53)))
        .corner_radius(10)
        .inner_margin(17)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
    ui.add_space(5.);
}
fn primary(ui: &mut Ui, label: &str) -> bool {
    ui.add(
        Button::new(RichText::new(label).strong().color(BG))
            .fill(WRITE)
            .min_size(vec2(100., 32.)),
    )
    .clicked()
}
fn title(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).size(17.).strong());
}
fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(MUTED).size(12.));
}
fn mono_note(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).monospace().color(MUTED).size(13.));
}
fn rule_editor(ui: &mut Ui, rule: &mut Rule, global: bool) {
    let only = matches!(rule, Rule::Include(_));
    let mut choice = only;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        for (mode, label) in [(true, "Compress only"), (false, "Exclude")] {
            let active = mode == only;
            let toggle =
                Button::new(
                    RichText::new(label)
                        .strong()
                        .color(if active { BG } else { TEXT }),
                )
                .selected(active)
                .fill(if active {
                    WRITE
                } else {
                    Color32::from_gray(55)
                })
                .stroke(Stroke::NONE)
                .min_size(vec2(104., 30.));
            if ui.add(toggle).clicked() {
                choice = mode
            }
        }
    });
    if only != choice {
        // The other draft belongs to this editor and is never saved as a second rule.
        let key = ui.id().with("inactive-extensions");
        let next = ui.data_mut(|d| {
            let next = d.remove_temp::<String>(key);
            d.insert_temp(key, rule.list().to_owned());
            next
        });
        *rule = if choice {
            Rule::Include(next.unwrap_or_default())
        } else {
            Rule::Exclude(next.unwrap_or_else(policy::defaults))
        };
    }
    let (list, empty) = match rule {
        Rule::Include(list) => (
            list,
            "No extensions selected. Enter at least one to enable compression.",
        ),
        Rule::Exclude(list) => (list, "No exclusions. All extensions are eligible."),
    };
    ui.add(
        TextEdit::multiline(list)
            .id_salt(("extensions", choice))
            .font(TextStyle::Monospace)
            .desired_width(f32::INFINITY)
            .desired_rows(if global && !choice { 6 } else { 2 })
            .hint_text(RichText::new(empty).monospace()),
    );
    if !choice && ui.small_button("Restore defaults").clicked() {
        *rule = Rule::default();
    }
}
fn folder_editor(ui: &mut Ui, draft: &mut Settings, path: &Path, global: &Rule) {
    let mut inherit = !draft.rules.contains_key(path);
    if ui.checkbox(&mut inherit, "Use global rule").changed() {
        if inherit {
            draft.rules.remove(path);
        } else {
            draft.rules.insert(path.to_owned(), global.clone());
        }
    }
    if let Some(rule) = draft.rules.get_mut(path) {
        rule_editor(ui, rule, false)
    } else {
        let label = if matches!(global, Rule::Include(_)) {
            "Compress only"
        } else {
            "Exclude"
        };
        ui.strong(label);
        mono_note(
            ui,
            if global.list().is_empty() {
                "(empty)"
            } else {
                global.list()
            },
        );
    }
}

pub(crate) struct Dashboard {
    chrome: Option<chrome::Chrome>,
    pub(crate) tray: Option<crate::tray::Tray>,
    home: PathBuf,
    settings: Settings,
    stats: Stats,
    telemetry: Option<crate::telemetry::View>,
    history: History,
    range: u64,
    tab: usize,
    notice: String,
    failed: bool,
    refresh: Instant,
    installed: bool,
    selected: usize,
    edit: Settings,
    logo: TextureHandle,
    pending_restore: Option<usize>,
    starting: Option<std::thread::JoinHandle<Result<Vec<crate::engine::Bench>>>>,
    reapply: bool,
}
impl Dashboard {
    fn online(&self) -> bool {
        now().abs_diff(self.stats.heartbeat) < 3500
    }
    fn report(&mut self, result: Result<()>, ok: &str) {
        self.failed = result.is_err();
        self.notice = match result {
            Ok(()) => ok.to_owned(),
            Err(e) => format!("{e:#}"),
        };
    }
    fn command(&mut self, action: Action) {
        if self.starting.is_some() {
            if matches!(action, Action::Apply) {
                self.reapply = true;
            } else {
                self.report(
                    Err(anyhow::anyhow!("A control request is still running")),
                    "",
                );
            }
            return;
        }
        self.starting = Some(std::thread::spawn(move || shell::command(action)));
        self.report(Ok(()), "Waiting for ZdFilter…");
    }
    fn apply_if_connected(&mut self) {
        if self.online() || self.starting.is_some() {
            self.command(Action::Apply)
        }
    }
    fn poll(&mut self) {
        if self.starting.as_ref().is_some_and(|t| t.is_finished())
            && let Some(t) = self.starting.take()
        {
            match t
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Driver command stopped")))
            {
                Ok(rows) => {
                    if !rows.is_empty() {
                        self.stats.benchmark = rows;
                    }
                    self.reload_settings();
                    self.report(Ok(()), "Driver command completed");
                }
                Err(e) => self.report(Err(e), ""),
            }
            if std::mem::take(&mut self.reapply) {
                self.command(Action::Apply)
            }
        }
        if self.refresh.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.refresh = Instant::now();
        if self.telemetry.is_none() {
            self.telemetry = crate::telemetry::View::reader().ok();
        }
        if let Some(mut s) = self.telemetry.as_ref().and_then(|v| v.read()) {
            if s.policy_id != self.stats.policy_id {
                self.reload_settings();
            }
            s.benchmark = std::mem::take(&mut self.stats.benchmark);
            self.stats = s;
            if self.online() {
                self.history.push(&self.stats);
            } else {
                self.telemetry = None;
            }
        }
    }
    fn reload_settings(&mut self) {
        if let Ok(s) = policy::load(&self.home.join("settings.json")) {
            self.settings = s
        }
        self.selected = self
            .selected
            .min(self.settings.folders.len().saturating_sub(1));
    }
    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            // Keep the complete wordmark legible on the dark dashboard. Only
            // transparent padding at the edge of the source texture is omitted.
            let (rect, logo) = ui.allocate_exact_size(vec2(106., 88.), Sense::hover());
            ui.painter()
                .rect_filled(rect, 9., Color32::from_rgb(139, 137, 131));
            ui.painter().image(
                self.logo.id(),
                rect,
                Rect::from_min_max(pos2(0.045, 0.139), pos2(0.955, 0.895)),
                Color32::WHITE,
            );
            logo.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, "ZstdDrive"));
            ui.add_space(4.);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                let compact = ui.available_width() < 550.;
                ui.horizontal(|ui| {
                    ui.set_height(27.);
                    ui.label(RichText::new("NTFS folders").strong().size(17.));
                    mono_note(ui, env!("CARGO_PKG_VERSION"));
                    ui.allocate_ui_with_layout(
                        vec2((ui.available_width() - 132.).max(1.), 27.),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            let (msg, color) = if self.online() {
                                let msg = if !self.stats.task.is_empty() {
                                    self.stats.task.clone()
                                } else if compact {
                                    format!("{} active", count(self.stats.active))
                                } else {
                                    format!("Connected  ·  {} active", count(self.stats.active))
                                };
                                (msg, READ)
                            } else {
                                (
                                    if self.starting.is_some() {
                                        "Starting…"
                                    } else {
                                        "Offline"
                                    }
                                    .into(),
                                    WARN,
                                )
                            };
                            ui.add(
                                Label::new(
                                    RichText::new(format!("● {msg}")).monospace().color(color),
                                )
                                .truncate(),
                            );
                        },
                    );
                });
                ui.add_space(13.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = if compact { 3. } else { 8. };
                    ui.spacing_mut().button_padding.x = if compact { 6. } else { 11. };
                    for (i, name) in ["Overview", "Folders", "Benchmark", "Settings"]
                        .iter()
                        .enumerate()
                    {
                        let active = self.tab == i;
                        let button = Button::new(RichText::new(*name).size(14.).color(if active {
                            WRITE
                        } else {
                            MUTED
                        }))
                        .fill(if active {
                            Color32::from_rgba_unmultiplied(253, 244, 2, 28)
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .min_size(vec2(if compact { 64. } else { 92. }, 32.));
                        if ui.add(button).clicked() {
                            self.tab = i
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.online() && self.settings.folders.is_empty() {
                            if ui.button("Disconnect").clicked() {
                                self.command(Action::Stop)
                            }
                        } else if !self.online()
                            && self.starting.is_none()
                            && primary(ui, "Connect filter")
                        {
                            self.command(Action::Apply);
                        }
                    });
                });
            });
        });
        ui.add_space(8.);
        ui.separator();
        if !self.notice.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("×").clicked() {
                    self.notice.clear()
                }
                ui.colored_label(if self.failed { WARN } else { READ }, &self.notice);
            });
        }
        if self.online() && self.stats.errors > 0 {
            ui.label(
                RichText::new(format!(
                    "{} errors   ·   {}",
                    count(self.stats.errors),
                    self.stats.last_error
                ))
                .monospace()
                .color(WARN),
            );
        }
        ui.add_space(8.);
    }
    fn overview(&mut self, ui: &mut Ui) {
        let s = self.stats.clone();
        card(ui, |ui| {
            ui.columns(3, |cols| {
                let saved = s.input.saturating_sub(s.stored);
                for (ui, (name, value, desc)) in cols.iter_mut().zip([
                    (
                        "DATA COMPRESSED",
                        format!("{} MiB", decimal(s.input as f64 / 1048576., 1)),
                        format!("{} files processed", count(s.packed)),
                    ),
                    (
                        "PAYLOAD REDUCTION",
                        format!("{:.1}%", 100. * saved as f64 / s.input.max(1) as f64),
                        format!("{} MiB avoided", decimal(saved as f64 / 1048576., 1)),
                    ),
                    (
                        "READ + RESTORE",
                        format!("{} MiB", decimal(s.output as f64 / 1048576., 1)),
                        format!("{} reads · {} restores", count(s.reads), count(s.recalled)),
                    ),
                ]) {
                    label(ui, name);
                    ui.label(RichText::new(value).monospace().size(23.));
                    mono_note(ui, desc);
                }
            })
        });
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, "Throughput");
                note(ui, "MiB/s");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for n in [60, 5, 1] {
                        ui.selectable_value(&mut self.range, n, format!("{n} min"));
                    }
                });
            });
            self.history.plot(ui, self.range, now());
            ui.add_space(5.);
            let width = ui.available_width() / 4.5;
            Grid::new("speeds")
                .min_col_width(width)
                .spacing([6., 6.])
                .show(ui, |ui| {
                    for text in ["Operation", "Current", "Active average", "Peak"] {
                        label(ui, text)
                    }
                    ui.end_row();
                    for (i, (name, col, avg)) in [
                        ("Compress", WRITE, rate(s.input, s.pack_secs)),
                        ("Read", READ, rate(s.output, s.read_secs)),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        ui.colored_label(col, format!("●  {name}"));
                        for v in [
                            if self.online() {
                                self.history.live[i]
                            } else {
                                0.
                            },
                            avg,
                            self.history.peak[i],
                        ] {
                            ui.monospace(decimal(v, 1));
                        }
                        ui.end_row();
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            if primary(ui, "Add folder") {
                self.pick()
            }
            if ui
                .add_enabled(self.online(), Button::new("Scan now"))
                .clicked()
            {
                self.command(Action::Scan)
            }
            let folders = self.settings.folders.len();
            let threads = self.settings.compression_threads();
            mono_note(
                ui,
                format!(
                    "{} folder{}    ·    {} compression thread{}",
                    count(folders),
                    if folders == 1 { "" } else { "s" },
                    count(threads),
                    if threads == 1 { "" } else { "s" }
                ),
            );
        });
        if self.online() {
            mono_note(
                ui,
                format!(
                    "Driver file writes   ·   {} MiB   ·   {} files skipped for low savings",
                    decimal(s.file_write_bytes as f64 / 1048576., 2),
                    count(s.rejected_files),
                ),
            );
            if s.deferred > 0 || s.retry_attempts > 0 {
                mono_note(
                    ui,
                    format!(
                        "Busy files   ·   {} waiting   ·   {} retries",
                        count(s.deferred),
                        count(s.retry_attempts)
                    ),
                );
            }
            if s.retry_dropped > 0 {
                ui.colored_label(
                    WARN,
                    RichText::new(format!(
                        "{} retries could not be queued. Use Scan now after the files close.",
                        count(s.retry_dropped)
                    ))
                    .monospace(),
                );
            }
        }
        note(
            ui,
            "Totals include benchmarks and restores. File writes count data requested from NTFS.",
        );
        if self.online() && s.cache.limit_mib > 0 {
            mono_note(
                ui,
                format!(
                    "Driver cache   ·   {} hits   ·   {} MiB served from RAM",
                    count(s.cache.hits),
                    decimal(s.cache.hit_bytes as f64 / 1048576., 1)
                ),
            );
        }
        if !self.online() {
            ui.colored_label(
                WARN,
                "Compressed files require the loaded filter. Only use disposable test data.",
            );
        }
    }
    fn pick(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_title("Add an NTFS folder")
            .pick_folder()
        {
            let mut s = self.settings.clone();
            let r = s
                .add(&p)
                .and_then(|_| policy::write(&self.home.join("settings.json"), &s));
            if r.is_ok() {
                self.settings = s;
                self.apply_if_connected();
                self.tab = 1;
            }
            self.report(r, "Folder flagged for compression");
        }
    }
    fn folders(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            title(ui, "Compressible folders");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary(ui, "Add folder") {
                    self.pick()
                }
            });
        });
        note(
            ui,
            "The driver scans subfolders and compresses eligible files after writes. Reads and writes use indexed 64 KiB blocks.",
        );
        ui.add_space(8.);
        if self.settings.folders.is_empty() {
            card(ui, |ui| {
                title(ui, "No folders selected");
                note(
                    ui,
                    "Add a local NTFS folder here or use Zstd Compressable in Explorer.",
                )
            });
        }
        for (i, p) in self.settings.folders.clone().into_iter().enumerate() {
            card(ui, |ui| {
                ui.label(RichText::new(p.display().to_string()).monospace().size(15.));
                ui.horizontal_wrapped(|ui| {
                    if self.pending_restore == Some(i) {
                        if ui.button("Cancel").clicked() {
                            self.pending_restore = None;
                        }
                        if primary(ui, "Restore and remove") {
                            self.command(Action::Restore(p.clone()));
                            self.pending_restore = None;
                        }
                    } else {
                        if ui
                            .add_enabled(self.online(), Button::new("Remove…"))
                            .clicked()
                        {
                            self.pending_restore = Some(i)
                        }
                        note(
                            ui,
                            if self.online() {
                                "Removal restores all tagged files first."
                            } else {
                                "Waiting for the filter"
                            },
                        );
                    }
                });
                ui.push_id(&p, |ui| {
                    let custom = self.settings.rules.contains_key(&p);
                    ui.collapsing(
                        if custom {
                            "Extension rules · Custom"
                        } else {
                            "Extension rules · Global"
                        },
                        |ui| {
                            folder_editor(ui, &mut self.edit, &p, &self.settings.rule);
                            note(ui, "This rule also applies to subfolders.");
                            if primary(ui, "Save folder rules") {
                                let mut s = self.settings.clone();
                                if let Some(rule) = self.edit.rules.get(&p) {
                                    s.rules.insert(p.clone(), rule.clone());
                                } else {
                                    s.rules.remove(&p);
                                }
                                let r = policy::write(&self.home.join("settings.json"), &s);
                                if r.is_ok() {
                                    self.settings = s;
                                    self.apply_if_connected();
                                }
                                self.report(r, "Folder rules saved");
                            }
                        },
                    );
                });
            });
        }
        note(
            ui,
            "Restore files before moving them outside the selected folder or uninstalling the driver.",
        );
    }
    fn benchmark(&mut self, ui: &mut Ui) {
        title(ui, "Folder benchmark");
        note(
            ui,
            "Three 16 MiB passes per thread count. Each pass flushes a temporary file, compresses it, opens it through the filter and verifies every byte.",
        );
        ui.add_space(8.);
        card(ui, |ui| {
            if self.settings.folders.is_empty() {
                if primary(ui, "Select a folder") {
                    self.pick()
                }
            } else {
                for (i, p) in self.settings.folders.iter().enumerate() {
                    ui.radio_value(&mut self.selected, i, p.display().to_string());
                }
                ui.add_enabled_ui(self.online() && self.stats.task.is_empty(), |ui| {
                    if primary(ui, "Run benchmark") {
                        self.command(Action::Benchmark(
                            self.settings.folders[self.selected].clone(),
                        ))
                    }
                });
            }
        });
        if !self.stats.benchmark.is_empty() {
            card(ui, |ui| {
                title(ui, "Median throughput   ·   MiB/s");
                let peak = self
                    .stats
                    .benchmark
                    .iter()
                    .map(|r| r.pack)
                    .fold(1f64, f64::max);
                for row in &self.stats.benchmark {
                    ui.add_space(9.);
                    ui.monospace(format!(
                        "{} thread{}   ·   {}% stored",
                        count(row.threads),
                        if row.threads == 1 { "" } else { "s" },
                        decimal(row.ratio * 100., 1)
                    ));
                    ui.add(
                        ProgressBar::new((row.pack / peak) as f32)
                            .desired_height(6.)
                            .fill(WRITE),
                    );
                    ui.monospace(format!(
                        "Write {:>7}     Compress {:>7}     Open + read {:>7}",
                        decimal(row.write, 1),
                        decimal(row.pack, 1),
                        decimal(row.recall, 1)
                    ));
                }
            });
            if let Some([plain, blocks]) = self.stats.benchmark.iter().find_map(|r| r.access) {
                card(ui, |ui| {
                    title(ui, "4 KiB random access   ·   microseconds");
                    note(
                        ui,
                        "Median of five paired trials. Each pair has its own scale. Shorter is faster.",
                    );
                    ui.add_space(5.);
                    for (op, a, b) in [
                        ("Open + first read", plain.first_us, blocks.first_us),
                        ("Nearby read", plain.hot_us, blocks.hot_us),
                        ("Scattered read", plain.scatter_us, blocks.scatter_us),
                        ("Open + write + flush", plain.write_us, blocks.write_us),
                    ] {
                        latency_pair(ui, op, a, b);
                        ui.add_space(6.);
                    }
                    note(
                        ui,
                        "Nearby and scattered timings are per read on an open handle. The write crosses a block boundary.",
                    );
                });
            }
            note(
                ui,
                "Compression includes verification and sparse deallocation. Open + read measures a full sequential read. Windows may cache the data.",
            );
        }
    }
    fn settings(&mut self, ui: &mut Ui) {
        if let Some(chrome) = &mut self.chrome {
            let mut saved = None;
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    title(ui, "Acrylic opacity");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{}%", chrome.prefs.opacity))
                                .monospace()
                                .color(WRITE),
                        );
                        ui.checkbox(&mut chrome.prefs.reduce_transparency, "Reduce transparency");
                    });
                });
                let mut opacity = chrome.prefs.opacity as usize;
                ui.add_enabled_ui(!chrome.prefs.reduce_transparency, |ui| {
                    if threads::slider(ui, &mut opacity, 60..=100).changed() {
                        chrome.prefs.opacity = opacity as u8;
                    }
                });
                note(
                    ui,
                    if chrome.tint == 100
                        && !chrome.prefs.reduce_transparency
                        && chrome.prefs.opacity < 100
                    {
                        "Windows transparency is unavailable. Using an opaque background."
                    } else {
                        "Changes preview immediately. The tray menu uses at least 90% opacity."
                    },
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Save appearance").clicked() {
                        saved = Some(policy::write(
                            &self.home.join("appearance.json"),
                            &chrome.prefs,
                        ));
                    }
                    if ui.button("Reset appearance").clicked() {
                        chrome.prefs = Default::default();
                    }
                });
            });
            if let Some(result) = saved {
                self.report(result, "Appearance saved");
            }
        }

        card(ui, |ui| {
            title(ui, "Driver memory cache");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.edit.cache_enabled, "Cache decompressed blocks");
                ui.add_enabled(
                    self.edit.cache_enabled,
                    DragValue::new(&mut self.edit.cache_mib)
                        .range(1..=zd_wire::MAX_CACHE_MIB)
                        .custom_formatter(|value, _| decimal(value, 0))
                        .custom_parser(|text| text.replace(',', "").parse().ok())
                        .suffix(" MiB")
                        .speed(8.),
                );
                if ui.button("Reset to 512 MiB").clicked() {
                    self.edit.cache_mib = zd_wire::DEFAULT_CACHE_MIB;
                }
            });
            note(
                ui,
                "The driver shares 64 KiB blocks across handles and allocates memory on demand. Saving a new limit clears the cache.",
            );
            if self.online() {
                let c = &self.stats.cache;
                if c.limit_mib == 0 {
                    note(ui, "Driver cache off");
                } else {
                    ui.monospace(format!(
                        "{} / {} MiB    {} hits    {} misses    {} evictions",
                        decimal(c.blocks as f64 / 16., 2),
                        count(c.limit_mib),
                        count(c.hits),
                        count(c.misses),
                        count(c.evictions)
                    ));
                    ui.add(
                        ProgressBar::new(c.blocks as f32 / (16. * c.limit_mib as f32))
                            .desired_height(5.)
                            .fill(READ),
                    );
                }
            }
            if primary(ui, "Save cache settings") {
                let mut s = self.settings.clone();
                s.cache_enabled = self.edit.cache_enabled;
                s.cache_mib = self.edit.cache_mib.clamp(1, zd_wire::MAX_CACHE_MIB);
                let r = policy::write(&self.home.join("settings.json"), &s);
                if r.is_ok() {
                    self.settings = s;
                    self.apply_if_connected();
                }
                self.report(r, "Cache settings saved");
            }
        });
        card(ui, |ui| {
            let effective = self.edit.compression_threads();
            threads::control(ui, &mut self.edit.threads, effective);
            ui.add_space(8.);
            title(ui, "Global extension rule");
            note(
                ui,
                "Separate extensions with spaces or commas. Matching ignores case and applies to new compression only.",
            );
            rule_editor(ui, &mut self.edit.rule, true);
            ui.collapsing("Default groups", |ui| {
                for (name, list) in policy::GROUPS {
                    ui.strong(name);
                    mono_note(ui, list);
                }
            });
            if primary(ui, "Save settings") {
                let mut s = self.settings.clone();
                s.cache_enabled = self.edit.cache_enabled;
                s.cache_mib = self.edit.cache_mib.clamp(1, zd_wire::MAX_CACHE_MIB);
                s.rule = self.edit.rule.clone();
                s.threads = self.edit.threads;
                let r = policy::write(&self.home.join("settings.json"), &s);
                if r.is_ok() {
                    self.settings = s;
                    self.apply_if_connected();
                }
                self.report(r, "Settings saved");
            }
        });
        card(ui, |ui| {
            title(ui, "File Explorer");
            note(
                ui,
                "Adds Zstd Compressable to the directory menu for your account. On Windows 11, look under Show more options.",
            );
            if ui
                .button(if self.installed {
                    "Remove shell integration"
                } else {
                    "Install shell integration"
                })
                .clicked()
            {
                let r = shell::integration(!self.installed);
                self.installed = shell::installed();
                self.report(r, "Explorer integration updated");
            }
        });
    }
}
impl Dashboard {
    pub(crate) fn tint(&self) -> u8 {
        self.chrome.as_ref().map_or(100, |c| c.tint)
    }
    pub(crate) fn tick(&mut self) {
        self.poll();
        let online = self.online();
        if let Some(c) = &mut self.chrome {
            c.refresh()
        }

        if let Some(tray) = &mut self.tray {
            for action in tray.update(online, &self.stats, self.history.live) {
                use crate::tray::Action as TrayAction;
                match action {
                    TrayAction::Tab(i) => self.tab = i,
                    TrayAction::Add => self.pick(),
                    TrayAction::Scan => self.command(Action::Scan),
                    TrayAction::Flagged(failed) => {
                        self.reload_settings();
                        if !failed {
                            self.apply_if_connected();
                        }
                        self.tab = 1;
                        self.failed = failed;
                        self.notice = if failed {
                            "Could not add folder. Check the path and overlapping folders."
                        } else {
                            "Folder flagged for compression"
                        }
                        .into();
                    }
                }
            }
        }
    }
    pub(crate) fn draw(&mut self, ctx: &Context) {
        let tint = self.tint();
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(chrome::tint(BG, tint))
                    .inner_margin(Margin {
                        left: 22,
                        right: 22,
                        top: 10,
                        bottom: 18,
                    }),
            )
            .show(ctx, |ui| {
                if let Some(c) = &self.chrome {
                    c.decorate(
                        ui,
                        ctx.content_rect(),
                        self.tray.as_ref().is_some_and(crate::tray::Tray::active),
                    );
                }
                self.header(ui);
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match self.tab {
                            0 => self.overview(ui),
                            1 => self.folders(ui),
                            2 => self.benchmark(ui),
                            _ => self.settings(ui),
                        }
                    });
            });
    }
}
pub fn show(flag: Option<&Path>) -> Result<()> {
    let home = policy::dir()?;
    let path = home.join("settings.json");
    let mut settings = policy::load(&path)?;
    let mut notice = String::new();
    let mut failed = false;
    if let Some(dir) = flag {
        match settings
            .add(dir)
            .and_then(|_| policy::write(&path, &settings))
        {
            Ok(()) => notice = format!("Flagged {}", dir.display()),
            Err(e) => {
                failed = true;
                notice = e.to_string()
            }
        }
    }
    if crate::tray::activate_existing(&home, flag.is_some(), failed) {
        return Ok(());
    }
    let flagged = flag.is_some();
    let apply_flag = flagged
        && !failed
        && crate::telemetry::View::reader()
            .ok()
            .and_then(|v| v.read())
            .is_some_and(|s| now().abs_diff(s.heartbeat) < 3500);
    let brand = crate::desktop::image(include_bytes!("../../../assets/logo.png"), 192)?;
    crate::desktop::run(Box::new(move |root, popup| {
        let logo = root
            .ctx
            .load_texture("brand", brand, TextureOptions::LINEAR);
        Ok(Dashboard {
            chrome: Some(chrome::Chrome::new(root, &home)),
            tray: crate::tray::Tray::new(root, popup),
            home,
            edit: settings.clone(),
            settings,
            stats: Default::default(),
            telemetry: None,
            history: Default::default(),
            range: 1,
            tab: usize::from(flagged),
            notice,
            failed,
            refresh: Instant::now(),
            installed: shell::installed(),
            selected: 0,
            logo,
            pending_restore: None,
            starting: apply_flag.then(|| std::thread::spawn(|| shell::command(Action::Apply))),
            reapply: false,
        })
    }))
}
pub(crate) fn style(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    for (family, name, data) in [
        (
            FontFamily::Proportional,
            "Geist",
            &include_bytes!("../../../ui-design-system/fonts/Geist/Geist.ttf")[..],
        ),
        (
            FontFamily::Monospace,
            "JetBrains",
            &include_bytes!(
                "../../../ui-design-system/fonts/JetBrainsMono/JetBrainsMonoNerdFontMono-Regular.ttf"
            )[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
        fonts
            .families
            .get_mut(&family)
            .unwrap()
            .insert(0, name.into());
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(Visuals::dark());
    ctx.style_mut(|s| {
        s.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
        s.visuals.selection.bg_fill = Color32::from_rgb(87, 83, 33);
        s.visuals.selection.stroke.color = WRITE;
        s.spacing.item_spacing = vec2(10., 7.);
        s.spacing.button_padding = vec2(11., 7.);
        s.drag_value_text_style = TextStyle::Monospace;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    fn draw(app: &mut Dashboard, ctx: &Context, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850., 1300.))),
            events,
            ..Default::default()
        };
        let frame = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                if app.tab == 1 {
                    app.folders(ui)
                } else {
                    app.settings(ui)
                }
            });
        });
        frame
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let Shape::Text(text) = shape.shape {
                    Some((
                        text.galley.text().to_owned(),
                        text.pos + text.galley.size() / 2.,
                    ))
                } else {
                    None
                }
            })
            .collect()
    }
    fn click(app: &mut Dashboard, ctx: &Context, name: &str) {
        for _ in 0..3 {
            draw(app, ctx, vec![]);
        }
        let labels = draw(app, ctx, vec![]);
        let pos = labels
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("Missing {name} in {labels:?}"))
            .1;
        for pressed in [true, false] {
            draw(
                app,
                ctx,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }
    fn dashboard(home: &Path, ctx: &Context, settings: Settings) -> Dashboard {
        Dashboard {
            chrome: None,
            tray: None,
            home: home.to_owned(),
            edit: settings.clone(),
            settings,
            stats: Stats::default(),
            telemetry: None,
            history: History::default(),
            range: 1,
            tab: 3,
            notice: String::new(),
            failed: false,
            refresh: Instant::now(),
            installed: false,
            selected: 0,
            logo: ctx.load_texture(
                "test",
                ColorImage::filled([1, 1], TEXT),
                TextureOptions::NEAREST,
            ),
            pending_restore: None,
            starting: None,
            reapply: false,
        }
    }
    #[test]
    fn dashboard_polls_read_only_ram_once_per_second_and_ignores_incomplete_updates() {
        let home = tempfile::tempdir().unwrap();
        let mut app = dashboard(home.path(), &Context::default(), Settings::default());
        let page = crate::telemetry::View::fixture();
        assert!(page.read().is_none());
        app.telemetry = Some(page);
        let publish = |app: &Dashboard, seq, bytes| {
            app.telemetry.as_ref().unwrap().simulate_publication(
                seq,
                zd_wire::Counters {
                    heartbeat: now(),
                    file_write_bytes: bytes,
                    ..Default::default()
                },
            );
        };
        publish(&app, 2, 7);
        app.refresh = Instant::now() - Duration::from_millis(500);
        app.poll();
        assert_eq!(app.stats.file_write_bytes, 0);
        app.refresh = Instant::now() - Duration::from_secs(1);
        app.poll();
        assert_eq!(app.stats.file_write_bytes, 7);
        publish(&app, 3, 99);
        app.refresh = Instant::now() - Duration::from_secs(1);
        app.poll();
        assert_eq!(app.stats.file_write_bytes, 7);
        publish(&app, 4, 123);
        app.poll();
        assert_eq!(app.stats.file_write_bytes, 7);
        app.refresh = Instant::now() - Duration::from_secs(1);
        app.poll();
        assert_eq!(app.stats.file_write_bytes, 123);
        assert_eq!(home.path().read_dir().unwrap().count(), 0);
    }
    #[test]
    fn dashboard_saves_cache_and_independent_folder_rules() {
        let home = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.style_mut(|style| style.animation_time = 0.);
        let folder = home.path().join("sample");
        let settings = Settings {
            folders: vec![folder.clone()],
            ..Default::default()
        };
        let path = home.path().join("settings.json");
        let mut app = dashboard(home.path(), &ctx, settings);
        click(&mut app, &ctx, "Cache decompressed blocks");
        click(&mut app, &ctx, "Save cache settings");
        assert_eq!(policy::load(&path).unwrap().cache_limit(), 0);
        click(&mut app, &ctx, "Cache decompressed blocks");
        app.edit.cache_mib = 128;
        click(&mut app, &ctx, "Compress only");
        assert_eq!(app.edit.rule, Rule::Include(String::new()));
        app.edit.rule = Rule::Include("txt log".into());
        click(&mut app, &ctx, "Exclude");
        assert_eq!(app.edit.rule, Rule::default());
        click(&mut app, &ctx, "Compress only");
        click(&mut app, &ctx, "Save settings");
        let saved = policy::load(&path).unwrap();
        assert_eq!(saved.rule, Rule::Include("txt log".into()));
        app.tab = 1;
        click(&mut app, &ctx, "Extension rules · Global");
        click(&mut app, &ctx, "Use global rule");
        assert_eq!(app.edit.rules[&folder], saved.rule);
        click(&mut app, &ctx, "Exclude");
        app.edit
            .rules
            .insert(folder.clone(), Rule::Exclude("txt".into()));
        click(&mut app, &ctx, "Save folder rules");
        let saved = policy::load(&path).unwrap();
        assert!(saved.eligible(&folder, Path::new("config.json")));
        assert!(!saved.eligible(&folder, Path::new("data.txt")));
        assert_eq!(saved.rule, Rule::Include("txt log".into()));
        assert_eq!(saved.cache_limit(), 128);
    }
}
