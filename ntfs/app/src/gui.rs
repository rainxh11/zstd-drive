use crate::{
    chart::{History, READ, WRITE},
    engine::{Action, Stats, now, rate},
    policy::{self, Settings},
    shell,
};
use anyhow::{Result, ensure};
use eframe::egui::*;
use std::{
    fs,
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
        .fill(SURFACE)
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
fn override_list(ui: &mut Ui, label: &str, local: &mut Option<String>, global: &str, empty: &str) {
    let mut inherit = local.is_none();
    ui.horizontal_wrapped(|ui| {
        ui.strong(label);
        if ui.checkbox(&mut inherit, "Use global list").changed() {
            *local = (!inherit).then(|| global.to_owned());
        }
    });
    if let Some(value) = local {
        ui.add(
            TextEdit::multiline(value)
                .desired_width(f32::INFINITY)
                .desired_rows(2)
                .hint_text(empty),
        );
    } else {
        note(
            ui,
            if global.trim().is_empty() {
                empty
            } else {
                global
            },
        );
    }
}

struct Dashboard {
    home: PathBuf,
    settings: Settings,
    stats: Stats,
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
    starting: Option<Instant>,
}
impl Dashboard {
    fn online(&self) -> bool {
        now().abs_diff(self.stats.heartbeat) < 2500
    }
    fn report(&mut self, result: Result<()>, ok: &str) {
        self.failed = result.is_err();
        self.notice = match result {
            Ok(()) => ok.to_owned(),
            Err(e) => format!("{e:#}"),
        };
    }
    fn command(&mut self, action: Action) {
        let p = self.home.join("action.json");
        let result = (|| {
            ensure!(self.online(), "Connect the worker first");
            ensure!(
                !p.exists() && self.stats.task.is_empty(),
                "A task is already running"
            );
            policy::write(&p, &action)
        })();
        self.report(result, "Request sent to the worker");
    }
    fn poll(&mut self) {
        if self.refresh.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.refresh = Instant::now();
        if let Ok(b) = fs::read(self.home.join("status.json"))
            && let Ok(s) = serde_json::from_slice(&b)
        {
            self.stats = s;
            if self.online() {
                self.history.push(&self.stats);
                if self.starting.take().is_some() {
                    self.report(Ok(()), "Worker connected")
                }
            }
        }
        if let Some(t) = self.starting
            && t.elapsed().as_secs() > 4
        {
            self.starting = None;
            self.failed = true;
            self.notice = fs::read_to_string(self.home.join("error.txt")).unwrap_or_else(|_| {
                "Worker did not respond. Check that ZdFilter is loaded.".into()
            });
        }
        if let Ok(s) = policy::load(&self.home.join("settings.json")) {
            self.settings = s
        }
        self.selected = self
            .selected
            .min(self.settings.folders.len().saturating_sub(1));
    }
    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.image((self.logo.id(), vec2(40., 40.)));
            ui.vertical(|ui| {
                ui.label(RichText::new("ZstdDrive").size(21.).strong());
                label(ui, "NTFS folders    /    0.3.0");
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.online() {
                    if self.settings.folders.is_empty() && ui.button("Disconnect").clicked() {
                        self.command(Action::Stop)
                    }
                    let msg = if self.stats.task.is_empty() {
                        format!("Connected   ·   {} active", self.stats.active)
                    } else {
                        self.stats.task.clone()
                    };
                    ui.colored_label(READ, format!("●  {msg}"));
                } else {
                    if self.starting.is_none() && primary(ui, "Connect filter") {
                        let res = (|| {
                            let p = self.home.join("settings.json");
                            if !p.exists() {
                                policy::write(&p, &self.settings)?
                            }
                            let _ = fs::remove_file(self.home.join("error.txt"));
                            shell::start(&self.home)
                        })();
                        if res.is_ok() {
                            self.starting = Some(Instant::now())
                        }
                        self.report(res, "Connecting…");
                    }
                    ui.colored_label(
                        WARN,
                        if self.starting.is_none() {
                            "●  Offline"
                        } else {
                            "Starting…"
                        },
                    );
                }
            });
        });
        ui.add_space(10.);
        ui.horizontal(|ui| {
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
                    Color32::from_rgb(55, 53, 34)
                } else {
                    BG
                })
                .min_size(vec2(94., 31.));
                if ui.add(button).clicked() {
                    self.tab = i
                }
            }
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
            ui.colored_label(
                WARN,
                format!(
                    "{} errors   ·   {}",
                    self.stats.errors, self.stats.last_error
                ),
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
                        format!("{:.1} MiB", s.input as f64 / 1048576.),
                        format!("{} files processed", s.packed),
                    ),
                    (
                        "PAYLOAD REDUCTION",
                        format!("{:.1}%", 100. * saved as f64 / s.input.max(1) as f64),
                        format!("{:.1} MiB avoided", saved as f64 / 1048576.),
                    ),
                    (
                        "READ + RESTORE",
                        format!("{:.1} MiB", s.output as f64 / 1048576.),
                        format!("{} reads · {} restores", s.reads, s.recalled),
                    ),
                ]) {
                    label(ui, name);
                    ui.label(RichText::new(value).monospace().size(23.));
                    note(ui, desc);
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
                            ui.monospace(format!("{v:.1}"));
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
            note(
                ui,
                format!(
                    "{} folders    ·    {} compression threads",
                    self.settings.folders.len(),
                    self.settings.workers()
                ),
            );
        });
        note(
            ui,
            "Worker totals include benchmarks. Cache hits are counted separately.",
        );
        if self.online() && s.cache.limit_mib > 0 {
            note(
                ui,
                format!(
                    "Driver cache   ·   {} hits   ·   {:.1} MiB served without the worker",
                    s.cache.hits,
                    s.cache.hit_bytes as f64 / 1048576.
                ),
            );
        }
        if !self.online() {
            ui.colored_label(WARN,"Compressed files need the worker and driver to open. Only use disposable test data.");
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
            "The worker scans subfolders and compresses eligible files after writes. Reads and writes use indexed 64 KiB blocks.",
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
                                "Waiting for the worker"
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
                            let rules = self.edit.rules.entry(p.clone()).or_default();
                            override_list(
                                ui,
                                "Only compress",
                                &mut rules.include,
                                &self.settings.include,
                                "All extensions",
                            );
                            override_list(
                                ui,
                                "Exclude",
                                &mut rules.exclude,
                                &self.settings.exclude,
                                "No exclusions",
                            );
                            note(
                                ui,
                                "Subfolders inherit these rules. Exclusions take priority.",
                            );
                            if primary(ui, "Save folder rules") {
                                let mut s = self.settings.clone();
                                if *rules == policy::FolderRules::default() {
                                    s.rules.remove(&p);
                                } else {
                                    s.rules.insert(p.clone(), rules.clone());
                                }
                                let r = policy::write(&self.home.join("settings.json"), &s);
                                if r.is_ok() {
                                    self.settings = s;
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
            "Keep the worker running while any folder is flagged. Restore files before moving them outside the selected folder or uninstalling the driver.",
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
                    ui.label(format!(
                        "{} threads   ·   {:.1}% stored",
                        row.threads,
                        row.ratio * 100.
                    ));
                    ui.add(
                        ProgressBar::new((row.pack / peak) as f32)
                            .desired_height(6.)
                            .fill(WRITE),
                    );
                    ui.monospace(format!(
                        "Write {:>7.1}     Compress {:>7.1}     Open + read {:>7.1}",
                        row.write, row.pack, row.recall
                    ));
                }
            });
            if let Some([plain, blocks]) = self.stats.benchmark.iter().find_map(|r| r.access) {
                card(ui, |ui| {
                    title(ui, "4 KiB random access   ·   microseconds");
                    note(
                        ui,
                        "Median of five paired trials on identical buffered files. Lower is faster.",
                    );
                    ui.add_space(5.);
                    Grid::new("offsets")
                        .min_col_width(ui.available_width() / 3.6)
                        .spacing([12., 8.])
                        .show(ui, |ui| {
                            for h in ["Operation", "Plain NTFS", "Indexed Zstd"] {
                                label(ui, h)
                            }
                            ui.end_row();
                            for (op, a, b) in [
                                ("Open + first read", plain.first_us, blocks.first_us),
                                ("Nearby read", plain.hot_us, blocks.hot_us),
                                ("Scattered read", plain.scatter_us, blocks.scatter_us),
                                ("Open + write + flush", plain.write_us, blocks.write_us),
                            ] {
                                ui.label(op);
                                ui.monospace(format!("{a:.2}"));
                                ui.monospace(format!("{b:.2}"));
                                ui.end_row();
                            }
                        });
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
        card(ui, |ui| {
            title(ui, "Driver memory cache");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.edit.cache_enabled, "Cache decompressed blocks");
                ui.add_enabled(
                    self.edit.cache_enabled,
                    DragValue::new(&mut self.edit.cache_mib)
                        .range(1..=zd_wire::MAX_CACHE_MIB)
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
                        "{:.2} / {} MiB    {} hits    {} misses    {} evictions",
                        c.blocks as f64 / 16.,
                        c.limit_mib,
                        c.hits,
                        c.misses,
                        c.evictions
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
                }
                self.report(r, "Cache settings saved");
            }
        });
        card(ui, |ui| {
            title(ui, "Compression threads");
            ui.horizontal(|ui| {
                ui.add(Slider::new(&mut self.edit.threads, 0..=32).show_value(false));
                ui.monospace(if self.edit.threads == 0 {
                    format!("Auto ({})", self.edit.workers())
                } else {
                    self.edit.threads.to_string()
                });
            });
            note(
                ui,
                "Auto uses up to 32 logical processors. Files are compressed in parallel 64 KiB blocks.",
            );
            ui.add_space(8.);
            title(ui, "Global extension rules");
            note(
                ui,
                "Leave the include list empty to allow all extensions. Exclusions take priority. These lists apply to new compression only.",
            );
            ui.strong("Only compress");
            ui.add(
                TextEdit::multiline(&mut self.edit.include)
                    .desired_rows(2)
                    .font(TextStyle::Monospace)
                    .hint_text("All extensions")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.strong("Exclude");
                if ui.button("Restore defaults").clicked() {
                    self.edit.exclude = policy::defaults()
                }
            });
            note(
                ui,
                "Separate extensions with spaces or commas. Matching ignores case.",
            );
            ui.add(
                TextEdit::multiline(&mut self.edit.exclude)
                    .font(TextStyle::Monospace)
                    .desired_rows(7)
                    .desired_width(f32::INFINITY),
            );
            ui.collapsing("Default groups", |ui| {
                for (name, list) in policy::GROUPS {
                    ui.strong(name);
                    note(ui, list);
                }
            });
            if primary(ui, "Save settings") {
                let mut s = self.settings.clone();
                s.cache_enabled = self.edit.cache_enabled;
                s.cache_mib = self.edit.cache_mib.clamp(1, zd_wire::MAX_CACHE_MIB);
                s.include = self.edit.include.clone();
                s.exclude = self.edit.exclude.clone();
                s.threads = self.edit.threads;
                let r = policy::write(&self.home.join("settings.json"), &s);
                if r.is_ok() {
                    self.settings = s;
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
impl eframe::App for Dashboard {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));
        self.poll();
        CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(22))
            .show(ctx, |ui| {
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
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../ui-design-system/tray/ZstdDrive-tray.png"
    ))?;
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_icon(icon.clone())
            .with_inner_size([800., 735.])
            .with_min_inner_size([600., 500.]),
        ..Default::default()
    };
    let create: eframe::AppCreator = Box::new(move |cc| {
        let ctx = &cc.egui_ctx;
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
            s.text_styles
                .insert(TextStyle::Body, FontId::proportional(14.));
        });
        let logo = ctx.load_texture(
            "brand",
            ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            TextureOptions::LINEAR,
        );
        Ok(Box::new(Dashboard {
            home,
            edit: settings.clone(),
            settings,
            stats: Default::default(),
            history: Default::default(),
            range: 1,
            tab: usize::from(flag.is_some()),
            notice,
            failed,
            refresh: Instant::now(),
            installed: shell::installed(),
            selected: 0,
            logo,
            pending_restore: None,
            starting: None,
        }))
    });
    eframe::run_native("ZstdDrive", opts, create).map_err(|e| anyhow::anyhow!("{e}"))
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
        let mut app = Dashboard {
            home: home.path().to_owned(),
            edit: settings.clone(),
            settings,
            stats: Stats::default(),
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
        };
        click(&mut app, &ctx, "Cache decompressed blocks");
        click(&mut app, &ctx, "Save cache settings");
        assert_eq!(policy::load(&path).unwrap().cache_limit(), 0);
        click(&mut app, &ctx, "Cache decompressed blocks");
        app.edit.cache_mib = 128;
        app.edit.include = "txt log".into();
        click(&mut app, &ctx, "Save settings");
        let saved = policy::load(&path).unwrap();
        assert_eq!(saved.cache_limit(), 128);
        assert_eq!(saved.include, "txt log");
        app.tab = 1;
        click(&mut app, &ctx, "Extension rules · Global");
        click(&mut app, &ctx, "Use global list");
        let rule = app.edit.rules.get_mut(&folder).unwrap();
        assert_eq!(rule.include.as_deref(), Some("txt log"));
        assert_eq!(rule.exclude, None);
        rule.include = Some("json".into());
        click(&mut app, &ctx, "Save folder rules");
        let saved = policy::load(&path).unwrap();
        assert!(saved.eligible(&folder, Path::new("config.json")));
        assert!(!saved.eligible(&folder, Path::new("data.txt")));
        assert_eq!(saved.include, "txt log");
        assert_eq!(saved.cache_limit(), 128);
    }
}
