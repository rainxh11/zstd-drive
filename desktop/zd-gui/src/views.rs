use crate::{
    desktop::*,
    input::TextInput,
    theme::{token::*, *},
};
use gpui::{prelude::*, *};
use std::{
    path::Path,
    time::{Duration, UNIX_EPOCH},
};
use zd_control::{Action as A, Phase, bytes, compression, meter};
struct Hint(String, Theme);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.1
            .help(self.0.clone())
            .bg(rgb(self.1.card))
            .border_1()
            .border_color(rgb(self.1.edge))
            .rounded(px(6.))
            .px(px(10.))
            .py(px(6.))
    }
}

fn tooltip(button: Stateful<Div>, label: String, t: Theme) -> Stateful<Div> {
    button
        .tooltip_show_delay(Duration::from_millis(MOTIONMS_TOOLTIPDELAY as u64))
        .tooltip(move |_, cx| cx.new(|_| Hint(label.clone(), t)).into())
}
impl Desktop {
    fn clickable(
        &self,
        id: &str,
        label: &str,
        command: Do,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.t;
        let disabled = match command {
            Do::Run(action) => self.state.reason(action),
            Do::RunBench | Do::Rescan | Do::Disk(_) | Do::TestDisk(_) if self.bench.busy => {
                Some("Wait for the current benchmark.")
            }
            Do::RunBench
                if !self.bench.drives.iter().any(|d| {
                    self.bench.chosen.is_some_and(|l| d.drive.starts_with(l))
                        && d.usable >= 96 << 20
                }) =>
            {
                Some("Choose a drive with room above the safety reserve.")
            }
            Do::Create => self.state.reason(A::New),
            _ => None,
        };
        let b = row()
            .id(SharedString::from(format!(
                "{id}-{command:?}-{}-{}",
                self.state.generation, self.slot_epoch
            )))
            .role(Role::Button)
            .aria_label(label.to_owned())
            .rounded(px(RADIUS_FIELD))
            .min_h(px(CONTROL_HEIGHT))
            .font_weight(FontWeight::MEDIUM);
        if let Some(why) = disabled {
            return tooltip(
                b.text_color(rgb(t.sub)).aria_description(why),
                why.into(),
                t,
            );
        }
        let generation = self.state.generation;
        let epoch = self.slot_epoch;
        let b = t
            .focus(b)
            .cursor_pointer()
            .hover(move |s| s.bg(tint(t.fg, ALPHA_HOVER)))
            .active(move |s| s.bg(tint(t.fg, ALPHA_PRESSED)))
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.state.generation == generation && s.slot_epoch == epoch {
                    s.dispatch(command, w, cx)
                }
            }));
        if command == Do::Cancel {
            b.track_focus(&self.cancel_focus)
        } else {
            b
        }
    }
    pub(crate) fn button(
        &self,
        label: &str,
        do_it: impl Into<Do>,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let cmd = do_it.into();
        let t = self.t;
        let main = primary
            && match cmd {
                Do::Run(a) => self.state.reason(a).is_none(),
                Do::Create => self.state.reason(A::New).is_none(),
                _ => true,
            };
        let b = self
            .clickable("button", label, cmd, cx)
            .px(px(12.))
            .py(px(5.))
            .justify_center()
            .border_1()
            .border_color(tint(t.edge, if t.contrast { 1. } else { 0.68 }))
            .bg(rgb(t.card))
            .when(main, |d| {
                d.bg(rgb(t.accent))
                    .border_color(rgb(t.accent))
                    .text_color(rgb(t.on))
                    .hover(move |d| d.bg(rgb(if t.contrast { t.accent } else { ACCENTHOVER })))
                    .active(move |d| d.bg(rgb(if t.contrast { t.accent } else { ACCENTPRESSED })))
            });
        let b = match cmd {
            Do::Run(
                a @ (A::OpenContainer
                | A::OpenDrive
                | A::Stop
                | A::Mount
                | A::New
                | A::Export
                | A::Refresh
                | A::Check),
            ) => b.child(glyph(icon(a)).text_color(rgb(if main { t.on } else { t.fg }))),
            _ => b,
        };
        b.child(label.to_owned())
    }
    fn actions(&self) -> Div {
        row()
            .flex_wrap()
            .gap(px(12.))
            .when(self.stacked, |d| d.flex_col().items_start())
    }
    pub(crate) fn kv(&self, label: &str, value: impl Into<String>) -> Stateful<Div> {
        row()
            .flex_wrap()
            .justify_between()
            .min_h(px(28.))
            .id(SharedString::from(label.to_owned()))
            .child(text!(label.to_owned()))
            .child(self.t.data(value))
    }
    fn location(&self, path: &Path, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let name = path.to_string_lossy();
        let b = self
            .clickable("copy", "Copy full path", Do::Copy, cx)
            .size(px(36.))
            .flex_none()
            .justify_center();
        let shown = self.path_lines(path, self.path_width);
        row()
            .w_full()
            .child(t.data(shown).text_color(rgb(t.sub)).min_w_0().flex_1())
            .child(tooltip(
                b.child(glyph("copy").text_color(rgb(t.sub))),
                format!("Copy {name}"),
                t,
            ))
    }
    fn warning(&self) -> Div {
        row().items_start().text_color(rgb(self.t.sub)).child(glyph("info").text_color(rgb(self.t.sub)))
            .child(self.t.help("Experimental storage. Keep independent copies. Run programs and build scripts from NTFS.").flex_1())
    }
    fn path_lines(&self, path: &Path, width: usize) -> String {
        path.to_string_lossy()
            .chars()
            .collect::<Vec<_>>()
            .chunks(width.max(1))
            .map(|part| format!("\u{2066}{}\u{2069}", part.iter().collect::<String>()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn caption(&self, maximized: bool, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut d = row()
            .flex_none()
            .h(px(WINDOW_CAPTION))
            .w_full()
            .gap_0()
            // A drag region on the parent takes precedence over its children
            // in the Windows non-client hit test. Keep the buttons in the client area.
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            );
        for (label, shape, cmd) in [
            ("Minimize", "min", Do::Min),
            (
                "Maximize or restore",
                if maximized { "restore" } else { "max" },
                Do::Max,
            ),
            ("Close", "close", Do::Close),
        ] {
            let b = self
                .clickable("window", label, cmd, cx)
                .w(px(46.))
                .h_full()
                .justify_center()
                .flex_none()
                .child(glyph(shape).text_color(rgb(t.sub)));
            let hint = match cmd {
                Do::Close => "Close to tray",
                Do::Max if maximized => "Restore",
                Do::Max => "Maximize",
                _ => label,
            };
            d = d.child(tooltip(b, hint.into(), t))
        }
        d
    }
    fn volume_links(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let t = self.t;
        let mut entries = std::iter::once((None, &self.state))
            .chain(
                self.others
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (Some(i), &s.state)),
            )
            .filter(|(_, s)| {
                s.volume_path().is_some() || s.error.is_some() || s.operation.is_some()
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, s)| s.volume_path());
        entries
            .into_iter()
            .map(|(i, s)| {
                let path = s.volume_path();
                let title = path
                    .and_then(Path::file_stem)
                    .unwrap_or_default()
                    .to_string_lossy();
                let title = if title.is_empty() {
                    "Volume".to_owned()
                } else {
                    title.into_owned()
                };
                let mounted = s.session.as_ref().filter(|v| v.verified());
                let quota = s
                    .session
                    .as_ref()
                    .and_then(|v| {
                        v.stats
                            .as_ref()
                            .map(|v| v.quota)
                            .or_else(|| v.info.as_ref().map(|v| v.quota))
                    })
                    .or_else(|| s.selected.as_ref().map(|v| v.info.quota));
                let size = quota
                    .map(|n| {
                        for (bits, unit) in [(40, "TB"), (30, "GB"), (20, "MB")] {
                            if n.is_multiple_of(1 << bits) {
                                return format!("{} {unit}", n >> bits);
                            }
                        }
                        bytes(n)
                    })
                    .unwrap_or_default();
                let (tag, color) = if let Some(v) = mounted {
                    (v.id.drive.as_str(), t.ok)
                } else if s.missing.is_some() {
                    ("Missing", t.error)
                } else if s.retry.is_some() {
                    ("Retrying", t.warning)
                } else if s.failing() {
                    ("Error", t.error)
                } else if s.session.is_some() || s.operation.is_some() {
                    ("Busy", t.warning)
                } else {
                    ("Offline", t.sub)
                };
                let label = format!("{title} · {tag} · {size}");
                let selected = i.is_none()
                    && matches!(self.page, Page::Volumes | Page::Active | Page::Details);
                let cmd = i.map_or(
                    Do::Nav(if s.session.is_some() {
                        Page::Active
                    } else {
                        Page::Volumes
                    }),
                    Do::Switch,
                );
                let link = self
                    .clickable("volume-link", &label, cmd, cx)
                    .flex_none()
                    .min_w_0()
                    .ml(px(10.))
                    .px(px(8.))
                    .py(px(6.))
                    .when(selected, |d| d.bg(tint(t.fg, 0.075)))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(3.))
                            .child(t.text(div(), 13., 17.).truncate().child(title))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .flex_wrap()
                                    .child(
                                        t.text(div(), 11., 16.)
                                            .px(px(6.))
                                            .rounded_full()
                                            .bg(tint(color, 0.15))
                                            .text_color(rgb(color))
                                            .child(tag.to_owned()),
                                    )
                                    .child(
                                        t.text(div(), 11., 16.).text_color(rgb(t.sub)).child(size),
                                    ),
                            ),
                    );
                tooltip(link, path.map_or(label, |p| p.display().to_string()), t)
            })
            .collect()
    }
    fn nav(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut rail = div()
            .flex()
            .flex_none()
            .min_h_0()
            .gap(px(4.))
            .p(px(12.))
            .bg(tint(t.rail, t.alpha))
            .when(self.narrow, |d| {
                d.items_center().justify_between().child(logo(false, 50.))
            })
            .when(!self.narrow, |d| {
                d.flex_col()
                    .w(px(WINDOW_RAIL))
                    .pt(px(16.))
                    .child(div().mb(px(14.)).child(logo(false, 116.)))
            });
        for (label, icon, page) in [
            ("Volumes", "drive", Page::Volumes),
            ("New volume", "plus", Page::New),
            ("Recovery", "recover", Page::Recovery),
            ("Benchmark", "info", Page::Benchmark),
            ("Settings", "tools", Page::Settings),
        ] {
            let selected = page == self.page
                || (page == Page::Volumes && matches!(self.page, Page::Details | Page::Active))
                || (page == Page::Settings && self.page == Page::About);
            let b = self
                .clickable("nav", label, Do::Nav(page), cx)
                .flex_none()
                .min_h(px(38.))
                .px(px(10.))
                .gap(px(10.))
                .when(selected, |b| b.aria_description("Selected page"))
                .when(page == Page::Settings && !self.narrow, |d| d.mt_auto())
                .when(selected, |d| {
                    d.bg(tint(t.accent, ALPHA_SELECTEDACCENT))
                        .text_color(rgb(t.accent))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .w(px(3.))
                                .h(px(16.))
                                .bg(rgb(t.accent))
                                .rounded_full(),
                        )
                })
                .child(glyph(icon).text_color(rgb(if selected { t.accent } else { t.fg })));
            rail = rail.child(if self.narrow {
                tooltip(b, label.into(), t)
            } else {
                b.child(div().flex_1().child(label.to_owned()))
            });
            if !self.narrow && page == Page::Volumes {
                let links = self.volume_links(cx);
                if !links.is_empty() {
                    let list = col()
                        .id("volume-list")
                        .min_h_0()
                        .gap(px(3.))
                        .children(links);
                    rail = rail.child(self.nav_scroll.attach(list, t));
                }
            }
        }
        rail
    }
    pub(crate) fn selector(&self, kind: Select, cx: &mut Context<Self>) -> Stateful<Div> {
        let name = self.current(kind);
        let expanded = self.selector.is_some_and(|(k, _)| k == kind);
        let weak = cx.weak_entity();
        self.clickable("selector", &format!("{kind:?} {name}"), Do::Pick(kind), cx)
            .role(Role::ComboBox)
            .aria_expanded(expanded)
            .track_scroll(&self.anchors[kind as usize])
            .on_a11y_action(AccessibleAction::Expand, move |_, w, cx| {
                let _ = weak.update(cx, |s, cx| s.dispatch(Do::Pick(kind), w, cx));
            })
            .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                if matches!(e.keystroke.key.as_str(), "down" | "up") && !expanded {
                    cx.stop_propagation();
                    s.dispatch(Do::Pick(kind), w, cx)
                }
            }))
            .min_w(px(86.))
            .justify_between()
            .px(px(10.))
            .border_1()
            .border_color(rgb(self.t.edge))
            .child(self.t.data(name))
            .child(glyph("down").text_color(rgb(self.t.sub)))
    }
    fn field(&self, input: &Entity<TextInput>) -> Stateful<Div> {
        let t = self.t;
        t.text(row(), 14., 20.)
            .id(("field", input.entity_id()))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .font(t.font(true))
            .bg(rgb(t.inset))
            .border_1()
            .border_color(rgb(t.edge))
            .rounded(px(6.))
            .min_h(px(34.))
            .px(px(10.))
            .py(px(5.))
            .in_focus(move |d| d.border_color(rgb(t.accent)).border_2())
            .child(input.clone())
    }
    fn create(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        col().gap(px(12.)).child(t.title("New volume"))
            .child("Container path").child(row().child(self.field(&self.path)).child(self.button("Browse…",Do::Browse,false,cx)))
            .child(t.help("Choose a fixed local NTFS disk. Use a new folder or one private to your account. Existing files are never overwritten."))
            .child(col().gap(px(4.)).child("Logical quota").child(self.quota_controls(cx))
                .child(t.help("1–1,024 per unit · 1 GB = 1,024 MB. Capacity reserves no disk space.")))
            .child(row().flex_wrap().justify_between().child("Chunk size").child(self.selector(Select::Chunk,cx)))
            .child(row().flex_wrap().justify_between().child("Compression level").child(self.selector(Select::Level,cx)))
            .child(col().gap(px(4.))
                .child(self.toggle("Windows permissions and relative symlinks", self.windows_metadata, Do::WindowsMetadata,cx))
                .child(t.help("Experimental. Grants your account and SYSTEM access. Older versions cannot open this volume.")))
            .child(self.actions().child(self.button("Create volume",Do::Create,true,cx)))
            .child(self.warning())
    }
    fn welcome(&self, cx: &mut Context<Self>) -> Div {
        col()
            .w_full()
            .items_center()
            .gap(px(18.))
            .pt(px(16.))
            .child(logo(false, 180.))
            .child(self.t.title("Open or create a volume"))
            .child(
                self.t.help(
                    "Only files written to this drive are included. Keep independent copies.",
                ),
            )
            .child(
                self.actions()
                    .justify_center()
                    .child(self.button("Open container…", A::OpenContainer, true, cx))
                    .child(self.button("New volume…", A::New, false, cx)),
            )
            .child(self.warning())
    }
    fn offline(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        if let Some(v) = &self.state.missing {
            return col().gap(px(12.)).child(t.title(filename(&v.path))).child(
                t.panel()
                    .child(
                        row()
                            .id("missing-volume")
                            .role(Role::Status)
                            .aria_label("Missing")
                            .child(glyph("warning").text_color(rgb(t.error)))
                            .child(div().text_color(rgb(t.error)).child("Missing")),
                    )
                    .child(t.help("The container file could not be found at its saved location."))
                    .child(t.data(self.path_lines(&v.path, self.path_width)))
                    .child(self.actions().child(self.button(
                        "Remove from list…",
                        A::Remove,
                        false,
                        cx,
                    ))),
            );
        }
        let Some(v) = &self.state.selected else {
            return self.welcome(cx);
        };
        let info = &v.info;
        let mut d = col()
            .gap(px(12.))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(t.title(filename(&v.path)))
                    .child(
                        row().child(t.help("Offline")).child(
                            self.button("Delete volume…", A::Remove, false, cx)
                                .text_color(rgb(t.error)),
                        ),
                    ),
            )
            .child(self.location(&v.path, cx))
            .child(t.data(info.uuid.to_string()))
            .child(
                t.panel()
                    .child(self.kv("Logical quota", bytes(info.quota)))
                    .child(self.kv("Chunk size", bytes(info.chunk)))
                    .child(self.kv(
                        "Windows metadata",
                        if info.windows_metadata {
                            "ACLs and relative links"
                        } else {
                            "Off"
                        },
                    ))
                    .child(self.kv("Compression", format!("Zstd · Level {}", info.level)))
                    .child(self.kv(
                        "Last close",
                        if info.clean { "Clean" } else { "Unverified" },
                    )),
            );
        if !info.clean {
            d=d.child(t.help("Preserve the full directory and check a copy. The host must complete validation before this drive is ready."))
        }
        if let Some(issue) = &self.state.runtime_issue {
            d = d.child(t.help(issue.clone())).child(self.button(
                "Refresh status",
                A::Refresh,
                false,
                cx,
            ))
        }
        if let Some(why) = self.state.reason(A::Mount) {
            d = d.child(t.help(why))
        }
        d = d.child(col().gap(px(4.))
            .child(self.toggle("Use Windows Mount Manager", self.system_mount.as_ref().is_some_and(|id| id.uuid == info.uuid && id.path == v.path), Do::MountManager,cx))
            .child(t.help("Requires administrator rights. Makes this drive letter system-wide for the next manual mount. Auto-mount stays private.")));
        d.child(
            self.actions()
                .child(self.selector(Select::Letter, cx))
                .child(self.button("Mount", A::Mount, true, cx))
                .child(self.button("Shrink…", A::Shrink, false, cx))
                .child(self.button("Check volume…", A::Recovery, false, cx))
                .child(self.button("Open container…", A::OpenContainer, false, cx)),
        )
        .child(
            self.toggle(
                &format!("Auto-mount on {} at startup", self.letter),
                self.settings
                    .value
                    .auto_mount
                    .iter()
                    .any(|a| a.uuid == info.uuid && a.path == v.path && a.drive == self.letter),
                Do::Auto(false),
                cx,
            ),
        )
        .child(self.shrink_controls(info.uuid, &v.path, cx))
        .child(self.thread_control(Some(info.uuid), cx))
        .child(self.gpu_volume(info.uuid, &v.path, cx))
        .child(self.warning())
    }
    fn recovery(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut d=col().gap(px(12.)).child(t.title("Recovery"))
            .child(t.help("Use a closed volume. After an abnormal exit preserve the entire backing directory. Work on a duplicate. A full check verifies metadata and chunk contents."))
            .child(self.actions().child(self.button("Open container…",A::OpenContainer,false,cx)));
        if let Some(v) = &self.state.selected {
            d = d.child(self.location(&v.path, cx)).child(
                self.actions()
                    .child(self.button("Inspect", A::Inspect, false, cx))
                    .child(self.button("Full check", A::Check, true, cx)),
            );
            if let Some(r) = &self.state.report {
                d = d.child(
                    t.panel()
                        .child("Full check passed")
                        .child(self.kv("Nodes", r.nodes.to_string()))
                        .child(self.kv("Chunks", r.chunks.to_string()))
                        .child(self.kv("Logical bytes", r.logical.to_string()))
                        .child(self.kv("Orphans", r.orphans.to_string())),
                )
            }
            d=d.child(t.help("Select a parent outside the source directory and all mounts. Sparse files can expand. Permissions, timestamps and symbolic links are recorded in the manifest only."))
                .child(self.actions().child(self.button("Export to new folder…",A::Export,false,cx)));
            if let Some(path) = &self.state.manifest {
                d = d
                    .child(t.help("Your private JSON Lines manifest"))
                    .child(t.data(path.display().to_string()))
                    .child(self.actions().child(self.button(
                        "Open manifest",
                        Do::Manifest,
                        false,
                        cx,
                    )));
            }
        }
        d
    }
    fn meter(&self, v: &zd_control::Stats) -> Div {
        let t = self.t;
        let mut d = t
            .panel()
            .child(self.kv(
                "Drive letter",
                if v.mount_manager {
                    "System-wide"
                } else {
                    "Current session"
                },
            ))
            .when(v.windows_metadata, |d| {
                d.child(self.kv("Windows metadata", "ACLs and relative links"))
            });
        if let Some((pct, fraction)) = meter(v.logical, v.quota) {
            let label = format!("{} / {}  ·  {pct}", bytes(v.logical), bytes(v.quota));
            d = d
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child("Logical quota")
                        .child(t.data(label.clone()).text_color(rgb(t.accent))),
                )
                .child(
                    div()
                        .id("quota")
                        .role(Role::ProgressIndicator)
                        .aria_label("Logical quota")
                        .aria_value(label)
                        .aria_numeric_value(fraction as f64 * 100.)
                        .aria_min_numeric_value(0.)
                        .aria_max_numeric_value(100.)
                        .h(px(12.))
                        .w_full()
                        .flex_none()
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |b, _, w, _| {
                                    let pitch = b.size.width / 40.;
                                    let width = (pitch - px(2.)).max(px(0.));
                                    for i in 0..40 {
                                        let origin = point(b.left() + pitch * i as f32, b.top());
                                        let filled = (b.size.width * fraction - pitch * i as f32)
                                            .clamp(px(0.), width);
                                        w.paint_quad(fill(
                                            Bounds::new(origin, size(width, b.size.height)),
                                            rgb(if t.contrast { t.edge } else { METERTRACK }),
                                        ));
                                        if filled > px(0.) {
                                            w.paint_quad(fill(
                                                Bounds::new(origin, size(filled, b.size.height)),
                                                rgb(t.accent),
                                            ))
                                        }
                                    }
                                },
                            )
                            .size_full(),
                        ),
                );
        } else {
            d = d.child("Logical quota unavailable")
        }
        let mut metrics = div()
            .flex()
            .gap(px(16.))
            .pt(px(14.))
            .border_t_1()
            .border_color(tint(t.fg, ALPHA_RIM))
            .when(self.stacked, |d| d.flex_col());
        for (i, (name, n)) in [
            ("Available to write", v.available),
            ("Allocated on host", v.allocated),
        ]
        .into_iter()
        .enumerate()
        {
            metrics = metrics.child(
                col()
                    .flex_1()
                    .gap(px(4.))
                    .when(i == 1 && !self.stacked, |d| {
                        d.pl(px(16.))
                            .border_l_1()
                            .border_color(tint(t.fg, ALPHA_RIM))
                    })
                    .child(t.help(name))
                    .child(t.data(bytes(n)).text_size(px(14. * t.scale))),
            );
        }
        d.child(metrics)
            .when(v.available < v.quota.saturating_sub(v.logical), |d| {
                d.child(t.help(format!(
                    "Writes are limited by the backing disk ({} free before reserves).",
                    bytes(v.host_free)
                )))
            })
    }
    fn active(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let Some(s) = &self.state.session else {
            return self.offline(cx);
        };
        let drive = &s.id.drive;
        let color = if !s.verified() {
            t.warning
        } else if !s.can_open() {
            t.error
        } else if s.stats.as_ref().is_some_and(|v| v.available == 0) || s.phase == Phase::Busy {
            t.warning
        } else {
            t.ok
        };
        let status = if s.status() == "Mounted" {
            format!("Mounted on {drive}")
        } else {
            format!("{} · {drive}", s.status())
        };
        let mut d = col()
            .gap(px(12.))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(t.title(filename(&s.id.path)))
                    .child(
                        row()
                            .id("status")
                            .role(Role::Status)
                            .text_color(rgb(color))
                            .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                            .aria_label(status.clone())
                            .child(status),
                    ),
            )
            .child(self.location(&s.id.path, cx));
        if let Some(reason) = &s.reason {
            d = d.child(
                t.help(reason.clone())
                    .text_color(rgb(t.warning))
                    .bg(rgb(t.card))
                    .p(px(8.)),
            )
        }
        if !s.verified() && s.sampled.is_some() {
            d = d.child(t.help(format!("Stale snapshot · {}", sample_time(s))))
        }
        if let Some(v) = &s.stats {
            d = d.child(self.meter(v));
            if let Some(problem) = v.space_warning() {
                d = d.child(t.help(problem))
            }
            if v.latched {
                d=d.child(t.help("Writes are blocked. View diagnostics and unmount before offline verification.").text_color(rgb(t.error)).bg(rgb(t.card)))
            }
            let mut extra = col();
            if let Some(c) = compression(s.info.as_ref(), v.raw) {
                extra = extra.child(self.kv("Compression", c))
            }
            if v.compression_threads > 0 {
                extra =
                    extra.child(self.kv("Compression threads", v.compression_threads.to_string()));
            }
            if let Some(v) = &s.info {
                extra = extra.child(self.kv("Chunk size", bytes(v.chunk)))
            }
            d = d.child(extra.child(self.kv("Open handles", v.handles.to_string())));
        }
        let mut buttons = self.actions();
        if s.verified() {
            if s.can_open() {
                buttons =
                    buttons.child(self.button(&format!("Open {drive}"), A::OpenDrive, true, cx))
            }
            buttons = buttons.child(self.button(
                if s.phase == Phase::Busy {
                    "Retry"
                } else {
                    "Unmount…"
                },
                A::Stop,
                false,
                cx,
            ))
        } else if !matches!(s.phase, Phase::Stopping | Phase::Draining) {
            buttons = buttons.child(self.button("Refresh status", A::Refresh, false, cx))
        }
        d.child(buttons.child(self.button("Details", A::Details, false, cx)))
            .when(s.verified(), |d| {
                d.child(
                    self.toggle(
                        &format!("Auto-mount on {drive} at startup"),
                        self.settings.value.auto_mount.iter().any(|a| {
                            a.uuid == s.id.uuid && a.path == s.id.path && a.drive == *drive
                        }),
                        Do::Auto(true),
                        cx,
                    ),
                )
            })
            .child(self.throughput(s))
            .when(s.verified(), |d| {
                d.child(self.shrink_controls(s.id.uuid, &s.id.path, cx))
            })
            .child(self.thread_control(Some(s.id.uuid), cx))
            .child(self.gpu_volume(s.id.uuid, &s.id.path, cx))
            .child(self.warning())
    }
    fn details(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut d = col().gap(px(10.)).child(t.title("Drive details"));
        if let Some(s) = &self.state.session {
            d = d
                .child(self.location(&s.id.path, cx))
                .child(t.data(format!("Volume  {}", s.id.uuid)))
                .child(t.data(format!("Mount   {}", s.id.mount_id)))
                .child(self.kv(
                    if s.verified() {
                        "Last verified"
                    } else {
                        "Stale sample"
                    },
                    sample_time(s),
                ));
            if let Some(v) = &s.stats {
                d = d.child(self.kv("Host PID", v.pid.to_string()));
                for (key, n) in [
                    ("Logical", v.logical),
                    ("Quota", v.quota),
                    ("Available", v.available),
                    ("Allocated", v.allocated),
                    ("Sparse container", v.main),
                    ("Host free", v.host_free),
                ] {
                    d = d.child(self.kv(key, format!("{n} B")))
                }
                if let Some(msg) = v.space_warning() {
                    d = d.child(t.help(msg))
                }
            }
        }
        if self.state.blocked {
            if let Some(s) = &self.state.session {
                d = d.child(t.data(format!("zdrive stats {} --json", s.id.drive)));
            }
            d = d
                .child(
                    t.help("Previous exit unverified. Set aside only obsolete controller records."),
                )
                .child(self.button("Set aside saved record…", A::Forget, false, cx))
        }
        d.child(
            self.actions()
                .child(self.button("Refresh status", A::Refresh, false, cx))
                .child(self.button("Back to volumes", A::Show, false, cx)),
        )
    }
}
fn sample_time(s: &zd_control::Session) -> String {
    let Some(time) = s.sampled.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) else {
        return "Unavailable".into();
    };
    let n = time.as_secs();
    format!("{:02}:{:02}:{:02} UTC", n / 3600 % 24, n / 60 % 60, n % 60)
}

impl Desktop {
    pub(crate) fn toggle(
        &self,
        label: &str,
        on: bool,
        cmd: Do,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.t;
        self.clickable("switch", label, cmd, cx)
            .role(Role::Switch)
            .aria_toggled(on.into())
            .justify_between()
            .child(label.to_owned())
            .child(
                row()
                    .w(px(40.))
                    .h(px(22.))
                    .p(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if on { t.accent } else { t.edge }))
                    .when(on, |d| d.justify_end().bg(rgb(t.accent)))
                    .child(div().size(px(16.)).rounded_full().bg(rgb(if on {
                        t.on
                    } else {
                        t.fg
                    }))),
            )
    }
    fn slide(&mut self, x: Pixels, w: &mut Window, cx: &mut Context<Self>) {
        let b = self.slider.bounds();
        let level = 60. + 40. * ((x - b.left()) / b.size.width).clamp(0., 1.);
        let change = level.round() as i16 - i16::from(self.state.prefs.opacity);
        if change != 0 {
            self.dispatch(Do::Opacity(change), w, cx)
        }
    }
    fn driver_panel(&self, cx: &mut Context<Self>) -> Div {
        use zd_platform::DriverStatus::*;
        let (status, action) = match self.driver {
            _ if self.installing => ("Working…", None),
            Some(Running) => ("Installed · Running", None),
            Some(Stopped) => ("Installed · Stopped", Some("Start driver")),
            Some(Missing) => ("Not installed", Some("Install driver")),
            None => ("Status unavailable", None),
        };
        let mut panel = self
            .t
            .panel()
            .child(self.kv("Rust filesystem driver", status));
        if let Some(error) = &self.driver_error {
            panel = panel.child(self.t.help(error.clone()));
        }
        if !self.installing {
            let mut actions = self.actions();
            if let Some(label) = action {
                panel = panel.child(self.t.help("The bundled driver is test-signed. Windows may require administrator approval or block loading under its current policy."));
                actions = actions.child(self.button(label, Do::InstallDriver, true, cx));
            }
            panel = panel.child(actions.child(self.button(
                "Refresh status",
                Do::RefreshDriver,
                false,
                cx,
            )));
        }
        panel
    }
    fn settings(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let p = self.state.prefs;
        let slider = t
            .focus(row().id("slider"))
            .role(Role::Slider)
            .aria_label("Acrylic opacity")
            .aria_numeric_value(f64::from(p.opacity))
            .aria_min_numeric_value(60.)
            .aria_max_numeric_value(100.)
            .aria_numeric_value_step(1.)
            .relative()
            .h(px(36.))
            .w_full()
            .track_scroll(&self.slider)
            .cursor_pointer()
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let delta = match e.keystroke.key.as_str() {
                    "left" | "down" => -1,
                    "up" | "right" => 1,
                    "pageup" => 5,
                    "pagedown" => -5,
                    "home" => -40,
                    "end" => 40,
                    _ => return,
                };
                s.dispatch(Do::Opacity(delta), w, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    s.dragging = true;
                    s.slide(e.position.x, w, cx)
                }),
            )
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                if s.dragging {
                    s.slide(e.position.x, w, cx)
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dragging = false),
            )
            .child(
                div().w_full().h(px(3.)).bg(rgb(t.edge)).child(
                    div()
                        .h_full()
                        .w(relative(f32::from(p.opacity - 60) / 40.))
                        .bg(rgb(t.accent)),
                ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(f32::from(p.opacity - 60) / 40.))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(rgb(t.accent)),
            );
        let config = &self.settings.value;
        let mut startup=t.panel()
            .child(self.toggle("Start ZstdDrive with Windows",config.start_with_windows,Do::Startup,cx))
            .child(t.help("Auto-mount runs each time ZstdDrive starts. Enable it on the volume page after choosing a drive letter."));
        for (i, v) in config.auto_mount.iter().enumerate() {
            startup = startup.child(
                row()
                    .justify_between()
                    .child(
                        t.data(format!("{} · {}", v.drive, filename(&v.path)))
                            .min_w_0()
                            .flex_1(),
                    )
                    .child(self.button("Remove", Do::RemoveAuto(i), false, cx)),
            );
        }
        col().gap(px(14.)).child(t.title("Settings")).child(self.driver_panel(cx)).child(self.thread_control(None,cx)).child(self.gpu_default(cx)).child(startup)
            .when(!config.shrink.is_empty(),|d|d.child(self.saved_schedules(cx))).child("Appearance")
            .child(t.panel().child(self.kv("Acrylic opacity",format!("{}%",p.opacity))).child(slider)
                .child(self.toggle("Reduce transparency",p.reduce_transparency,Do::Transparency,cx))
                .child(self.toggle("Reduce motion",p.reduce_motion,Do::Motion,cx)))
            .child(t.help(format!("Window tint {:.0}% · Tray tint {:.0}%. Windows accessibility settings take priority.",t.alpha*100.,t.alpha.max(0.90)*100.)))
            .child(self.actions().child(self.button("Reset appearance",Do::Reset,false,cx)).child(self.button("About",Do::Nav(Page::About),false,cx)))
    }
    fn removal_dialog(&self, cx: &mut Context<Self>) -> Div {
        let Some(target) = self.state.removal_target() else {
            return div();
        };
        let t = self.t;
        let missing = self.state.missing.is_some();
        let title = if missing {
            "Remove missing volume?"
        } else {
            "Delete volume?"
        };
        let width = (42. / t.scale) as usize;
        let dialog = col()
            .id("remove-volume")
            .role(Role::Dialog)
            .aria_label(title)
            .max_h_full()
            .w_full()
            .max_w(px(464.))
            .p(px(20.))
            .gap(px(14.))
            .bg(rgb(t.card))
            .rounded(px(12.))
            .child(t.title(title))
            .child(t.data(self.path_lines(&target.path, width)))
            .child(t.help(if missing {
                "Remove the saved entry, auto-mount and shrink settings. No file will be deleted."
            } else {
                "Remove the saved entry and its settings. Keep the container to open it again later."
            }))
            .child(self.button("Remove from list", Do::Confirm, false, cx))
            .when(!missing, |panel| {
                panel.child(col()
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(rgb(t.edge))
                    .pt(px(14.))
                    .child(t.help("Permanently delete the .zdrive file and everything inside it. This skips the Recycle Bin and cannot be undone."))
                    .child(self.button("Delete permanently", Do::DeleteFile, false, cx)
                        .border_color(rgb(t.error))
                        .text_color(rgb(t.error))))
            })
            .child(row().justify_end().child(self.button("Cancel", Do::Cancel, false, cx)));
        row()
            .size_full()
            .justify_center()
            .p(px(10.))
            .bg(rgb(t.bg))
            .child(self.dialog_scroll.attach(dialog, t))
    }

    fn modal_view(&self, what: Decision, cx: &mut Context<Self>) -> Div {
        if let Decision::Remove(_) = what {
            return self.removal_dialog(cx);
        }
        let (title,msg,cancel,confirm)=match (what,&self.state.session){
            (Decision::Shrink,None)=>{
                let Some(volume)=&self.state.selected else {return div()};
                (format!("Shrink {}?",filename(&volume.path)), "Pack live data and return unused space to the backing disk. Your files and quota stay the same. Keep the volume unmounted. You may need temporary space for one copy of the stored data.".into(),"Cancel","Shrink volume".into())
            }
            (Decision::Shrink,Some(_))=>return div(),
            (Decision::Forget,_)=>("Set aside the saved session?".into(),"Only the controller record will be archived. No host will be stopped. Verify any previous drive separately.".into(),"Cancel","Set aside record".into()),
            (decision,Some(s))=>{
                let drive=&s.id.drive;
                let msg=format!("Close files using {} first. The container stays on disk.",filename(&s.id.path));
                if decision==Decision::Exit && self.other_live().is_some(){("Other drives are active".into(),format!("{msg} Unmount each remaining drive before exiting."),"Keep running",format!("Unmount {drive}"))}
                else if decision==Decision::Exit{("Exit ZstdDrive?".into(),msg,"Keep running",format!("Unmount {drive} and exit"))}
                else{(format!("Unmount {drive}?"),msg,"Cancel",format!("Unmount {drive}"))}
            }
            _=>return div(),
        };
        let t = self.t;
        row()
            .size_full()
            .justify_center()
            .p(px(10.))
            .bg(rgb(t.bg))
            .child(
                col()
                    .id("decision")
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .max_h_full()
                    .w_full()
                    .max_w(px(420.))
                    .p(px(20.))
                    .gap(px(16.))
                    .bg(rgb(t.card))
                    .rounded(px(12.))
                    .child(t.title(title))
                    .child(text!(msg))
                    .child(
                        self.actions()
                            .child(self.button(cancel, Do::Cancel, false, cx))
                            .child(self.button(&confirm, Do::Confirm, true, cx)),
                    )
                    .map(|view| self.dialog_scroll.attach(view, t)),
            )
    }
    fn list(&self, kind: Select, cursor: usize, cx: &mut Context<Self>) -> Deferred {
        let t = self.t;
        let current = self.current(kind);
        let anchor = self.anchors[kind as usize].bounds();
        let mut list = col()
            .id("options")
            .role(Role::ListBox)
            .w(anchor.size.width.max(px(118. * t.scale)))
            .max_h(px(226.))
            .p(px(6.))
            .bg(rgb(t.card))
            .rounded(px(8.))
            .occlude()
            .border_1()
            .border_color(tint(t.fg, 0.24))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dispatch(Do::Cancel, w, cx)));
        for (i, v) in self.choices(kind).into_iter().enumerate() {
            list = list.child(
                self.clickable("item", &v, Do::Accept(i), cx)
                    .role(Role::ListBoxOption)
                    .flex_none()
                    .aria_selected(current == v)
                    .px(px(10.))
                    .when(i == cursor, |d| {
                        d.aria_active_descendant()
                            .border_2()
                            .border_color(rgb(t.accent))
                    })
                    .child(
                        glyph("check")
                            .text_color(rgb(t.accent))
                            .opacity(if current == v { 1. } else { 0. }),
                    )
                    .child(v),
            )
        }
        deferred(
            anchored()
                .attach(anchor, Anchor::BottomLeft)
                .offset(point(px(0.), px(4.)))
                .snap_to_window_with_margin(px(8.))
                .child(self.select_scroll.attach(list, t)),
        )
        .with_priority(3)
    }
    fn body(&self, cx: &mut Context<Self>) -> Div {
        let t = self.t;
        let mut body = col().gap(px(12.)).flex_none().w_full();
        if let Some(s) = &self.state.session
            && !matches!(self.page, Page::Active | Page::Details)
            && (self.page != Page::Volumes || self.state.selected.is_some())
        {
            body = body.child(self.actions().child(self.button(
                &format!("{} · {}", s.id.drive, s.status()),
                Do::Nav(Page::Active),
                false,
                cx,
            )))
        }
        if self.narrow && matches!(self.page, Page::Volumes | Page::Active | Page::Details) {
            let links = self.volume_links(cx);
            if links.len() > 1 {
                body = body.child(self.actions().children(links));
            }
        }
        if let Some(msg) = &self.settings.error {
            body = body.child(t.help(msg.clone()).bg(rgb(t.card)).text_color(rgb(t.error)))
        }
        if let Some(percent) = self.state.shrink_progress {
            let stage = match percent {
                0..=32 => "Checking data",
                33..=65 => "Packing live data",
                66..=99 => "Reclaiming space",
                _ => "Shrink complete",
            };
            body = body.child(
                t.panel()
                    .child(
                        row()
                            .justify_between()
                            .child(stage)
                            .child(t.data(format!("{percent}%")).text_color(rgb(t.accent))),
                    )
                    .child(
                        div()
                            .id("shrink-progress")
                            .role(Role::ProgressIndicator)
                            .aria_label(format!("{stage} · {percent}%"))
                            .aria_numeric_value(f64::from(percent))
                            .aria_min_numeric_value(0.)
                            .aria_max_numeric_value(100.)
                            .h(px(6.))
                            .w_full()
                            .rounded_full()
                            .bg(rgb(t.edge))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(f32::from(percent) / 100.))
                                    .rounded_full()
                                    .bg(rgb(t.accent)),
                            ),
                    ),
            );
        } else if let Some(op) = &self.state.operation {
            body = body.child(
                div()
                    .id("operation")
                    .role(Role::Status)
                    .aria_label(op.clone())
                    .child(op.clone()),
            )
        }
        if let Some(text) = self.validation.as_ref().or(self.state.error.as_ref()) {
            body = body.child(
                div()
                    .id("error")
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .p(px(10.))
                    .bg(rgb(t.card))
                    .text_color(rgb(t.error))
                    .child(text.clone()),
            )
        }
        if let Some(text) = &self.state.notice {
            body = body.child(t.help(text.clone()))
        }
        if self.state.blocked && self.page != Page::Details {
            body = body.child(self.button("View details", A::Details, false, cx))
        }
        let content=match self.page{
            Page::New=>self.create(cx),Page::Benchmark=>self.benchmark(cx),
            Page::Volumes if self.state.selected.is_none() && self.state.session.is_some()=>self.active(cx),
            Page::Volumes=>self.offline(cx),Page::Active=>self.active(cx),Page::Recovery=>self.recovery(cx),
            Page::Settings=>self.settings(cx),Page::Details=>self.details(cx),
            Page::About=>col().items_center().gap(px(16.)).child(logo(false,180.)).child(t.title("Experimental build"))
                .child(t.data(format!("50LAB ZDrive · {} · Sparse format 2",env!("CARGO_PKG_VERSION"))))
                .child(t.help("GPLv3 · Bundled test-signed Rust filesystem driver. WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos · https://github.com/winfsp/winfsp"))
                .child(t.help("Geist and JetBrainsMono Nerd Font Mono · SIL Open Font License. See the bundled notices for font, icon and GPUI licenses."))
                .child(self.warning()).child(self.button("Back to settings",A::Settings,false,cx)),
        };
        body.child(content)
    }
}
impl Render for Desktop {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_interval(w, cx);
        let t = self.t;
        let width = f32::from(w.viewport_size().width);
        self.narrow = width < WINDOW_COMPACTBELOW || t.scale > 1.3;
        let usable = width - if self.narrow { 32. } else { WINDOW_RAIL + 48. };
        self.path_width = ((usable - 54.) / (8. * t.scale)).floor().max(8.) as usize;
        self.stacked = usable / t.scale < 328.;
        let root = t
            .text(col(), 14., 20.)
            .id("desktop")
            .role(Role::Application)
            .aria_label("ZstdDrive")
            .size_full()
            .font(t.font(false))
            .text_color(rgb(t.fg))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .border_1()
            .border_color(tint(t.fg, ALPHA_RIM));
        if let Some(text) = &self.fatal {
            let log = col()
                .id("failure-output")
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .bg(rgb(t.inset))
                .rounded(px(8.))
                .child(t.data(text.clone()).flex_none().min_w_0());
            let dialog = col().id("host-failure").role(Role::Dialog).aria_label("zd-windows.exe failed")
                .size_full().bg(rgb(t.card)).p(px(22.)).gap(px(12.))
                .child(row().child(glyph("warning").text_color(rgb(t.error))).child(t.title("zd-windows.exe failed")))
                .child(t.help("All five retries failed. Choose OK to exit ZstdDrive. Other mounted volumes will keep running."))
                .child(self.dialog_scroll.attach(log, t))
                .child(row().justify_end().child(self.button("Copy details", Do::CopyError,false,cx))
                    .child(self.button("OK", Do::FatalOk,true,cx).min_w(px(88.))));
            return root.child(dialog);
        }
        if let Some(decision) = self.modal {
            return root
                .child(self.caption(w.is_maximized(), cx))
                .child(self.modal_view(decision, cx));
        }
        let elapsed = self.changed.elapsed().as_secs_f32();
        let progress = if t.animate {
            (elapsed * 1000. / MOTIONMS_PAGE).min(1.)
        } else {
            1.
        };
        let fade = 1. - (1. - progress).powi(3);
        if progress < 1. {
            w.request_animation_frame()
        }
        let body = col()
            .id("body")
            .flex_1()
            .min_h_0()
            .p(px(if self.narrow { 16. } else { WINDOW_INSET }))
            .pt(px(8. + 4. * (1. - fade)))
            .opacity(fade)
            .child(self.body(cx));
        let content = col()
            .flex_1()
            .min_h_0()
            .bg(tint(t.bg, t.alpha))
            .child(self.caption(w.is_maximized(), cx))
            .when(self.narrow, |d| d.child(self.nav(cx)))
            .child(self.scroll.attach(body, t));
        root.flex_row()
            .when(!self.narrow, |d| d.child(self.nav(cx)))
            .child(content)
            .when_some(self.selector, |d, (kind, i)| {
                d.child(self.list(kind, i, cx))
            })
    }
}
