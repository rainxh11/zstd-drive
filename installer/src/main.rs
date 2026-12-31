#![windows_subsystem = "windows"]
#[allow(dead_code)]
#[path = "../../desktop/zd-gui/src/input.rs"]
mod input;
mod install;
#[allow(dead_code)]
#[path = "../../desktop/zd-gui/src/native.rs"]
mod native;
#[path = "../../desktop/zd-gui/src/scroll.rs"]
mod scroll;
#[allow(dead_code)]
#[path = "../../desktop/zd-gui/src/theme.rs"]
mod theme;

use gpui::{prelude::*, *};
use std::{path::PathBuf, process::Command};
use theme::*;

struct Setup {
    focus: FocusHandle,
    scroll: scroll::ScrollArea,
    path: Entity<input::TextInput>,
    shortcut: bool,
    launch: bool,
    busy: bool,
    picking: bool,
    done: bool,
    runtime: bool,
    message: String,
}

#[derive(Clone, Copy)]
enum Action {
    Browse,
    Install,
    Cancel,
    Shortcut,
    Launch,
}

impl Setup {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let folder = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join(r"Programs\ZstdDrive"))
            .unwrap_or_default();
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let weak = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |s, cx| {
                if !s.busy {
                    cx.quit()
                }
            });
            false
        });
        Self {
            focus,
            scroll: Default::default(),
            path: cx
                .new(|cx| input::TextInput::new(&folder.to_string_lossy(), "Install folder", cx)),
            shortcut: true,
            launch: true,
            busy: false,
            picking: false,
            done: false,
            runtime: zd_platform::driver_installed(),
            message: String::new(),
        }
    }

    fn act(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        match action {
            Action::Shortcut => self.shortcut = !self.shortcut,
            Action::Launch => self.launch = !self.launch,
            Action::Cancel => cx.quit(),
            Action::Browse => {
                self.picking = true;
                let dialog = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Select parent folder".into()),
                });
                cx.spawn_in(w, async move |weak, cx| {
                    let result = dialog.await;
                    let _ = cx.update(|w, cx| {
                        weak.update(cx, |s, cx| {
                            s.picking = false;
                            match result {
                                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                                    let path = paths[0].join("ZstdDrive");
                                    s.path
                                        .update(cx, |p, cx| p.set(&path.to_string_lossy(), w, cx));
                                    s.message.clear();
                                }
                                Ok(Err(err)) => s.message = err.to_string(),
                                _ => {}
                            }
                            cx.notify();
                        })
                    });
                })
                .detach();
            }
            Action::Install => {
                let path = PathBuf::from(self.path.read(cx).content.as_ref());
                let shortcut = self.shortcut;
                let launch = self.launch;
                self.message.clear();
                self.busy = true;
                let worker = cx.background_executor().spawn(async move {
                    let dir = install::install(&path)?;
                    let mut warnings = Vec::new();
                    if let Err(err) = zd_platform::ensure_driver(&dir) {
                        warnings.push(format!("Installed for offline use. {err:#}"));
                    }
                    if shortcut
                        && let Err(err) = std::thread::scope(|scope| {
                            scope
                                .spawn(|| install::shortcut(&dir, None))
                                .join()
                                .unwrap_or_else(|_| Err(anyhow::anyhow!("Shortcut worker failed")))
                        })
                    {
                        warnings.push(format!("Could not create the desktop shortcut. {err}"));
                    }
                    if launch
                        && let Err(err) = Command::new(dir.join(install::EXE))
                            .arg("--driver-checked")
                            .current_dir(&dir)
                            .spawn()
                    {
                        warnings.push(format!("Open ZstdDrive.exe manually. {err}"));
                    }
                    anyhow::Ok(warnings.join(" "))
                });
                cx.spawn_in(w, async move |weak, cx| {
                    let result = worker.await;
                    let _ = weak.update(cx, |s, cx| {
                        s.busy = false;
                        match result {
                            Ok(message) => {
                                s.done = true;
                                s.runtime = zd_platform::driver_installed();
                                s.message = message;
                                if launch && s.message.is_empty() {
                                    cx.quit()
                                }
                            }
                            Err(e) => s.message = format!("{e:#}"),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn control(
        &self,
        label: &'static str,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = Theme::new(Default::default());
        let primary = matches!(action, Action::Install) || self.done;
        let toggle = match action {
            Action::Launch => Some(self.launch),
            Action::Shortcut => Some(self.shortcut),
            _ => None,
        };
        let button = t
            .focus(row().id(label).role(Role::Button).aria_label(label))
            .when_some(toggle, |button, checked| {
                button.aria_description(if checked { "Checked" } else { "Unchecked" })
            })
            .justify_center()
            .h(px(36.))
            .rounded(px(6.))
            .cursor_pointer()
            .on_key_down(cx.listener(move |s, event: &KeyDownEvent, w, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    s.act(action, w, cx);
                }
            }))
            .on_click(cx.listener(move |s, _, w, cx| s.act(action, w, cx)));
        if let Some(active) = toggle {
            button
                .child(
                    row()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(if active { t.accent } else { t.sub }))
                        .when(active, |b| {
                            b.bg(rgb(t.accent))
                                .child(glyph("check").text_color(rgb(t.on)))
                        }),
                )
                .child(label)
                .hover(move |s| s.text_color(rgb(t.accent)))
        } else {
            button
                .px(px(20.))
                .bg(rgb(if primary { t.accent } else { t.card }))
                .text_color(rgb(if primary { t.on } else { t.fg }))
                .border_1()
                .border_color(rgb(if primary { t.accent } else { t.edge }))
                .hover(move |s| s.opacity(0.83))
                .child(label)
        }
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::new(Default::default());
        let status = if self.done {
            "Installation complete"
        } else if self.busy {
            "Verifying and installing files…"
        } else {
            "Install ZstdDrive"
        };
        let path = self.path.read(cx).content.clone();
        let section = t
            .panel()
            .gap(px(10.))
            .child(
                t.text(div(), 14., 20.)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Install folder"),
            )
            .when(!self.busy && !self.done, |d| {
                d.child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .bg(rgb(t.rail))
                                .border_1()
                                .border_color(rgb(t.edge))
                                .rounded(px(6.))
                                .px(px(10.))
                                .py(px(6.))
                                .child(self.path.clone()),
                        )
                        .child(self.control("Browse…", Action::Browse, cx)),
                )
                .child(t.help("Use a new or empty folder on a local NTFS drive."))
                .child(
                    row()
                        .gap(px(26.))
                        .child(self.control("Create desktop shortcut", Action::Shortcut, cx))
                        .child(self.control("Launch after setup", Action::Launch, cx)),
                )
            })
            .when(self.busy || self.done, |d| {
                d.child(t.data(path.to_string()))
            });
        t.text(col(), 14., 20.)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|s, event: &KeyDownEvent, w, cx| {
                match event.keystroke.key.as_str() {
                    "tab" if event.keystroke.modifiers.shift => w.focus_prev(cx),
                    "tab" => w.focus_next(cx),
                    "escape" if !s.picking => s.act(Action::Cancel, w, cx),
                    _ => {}
                }
            }))
            .size_full()
            .font(t.font(false))
            .text_color(rgb(t.fg))
            .bg(rgb(t.bg))
            .child(
                col()
                    .flex_1()
                    .min_h_0()
                    .id("body")
                    .p(px(26.))
                    .gap(px(20.))
                    .child(
                        row().gap(px(18.)).child(logo(false, 84.)).child(
                            col()
                                .gap(px(5.))
                                .child(
                                    t.data(concat!(
                                        "WINDOWS  x64    /    v",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .text_color(rgb(t.accent)),
                                )
                                .child(t.title(status))
                                .child(
                                    t.help("Desktop app, command-line tools and offline recovery."),
                                ),
                        ),
                    )
                    .child(section)
                    .child(
                        row()
                            .child(
                                glyph(if self.runtime { "check" } else { "warning" })
                                    .text_color(rgb(if self.runtime { t.ok } else { t.warning })),
                            )
                            .child(if self.runtime {
                                "ZstdDrive Rust driver is running"
                            } else if self.done {
                                "Driver unavailable. Reopen ZstdDrive to retry."
                            } else {
                                "Includes a test-signed Rust driver. Windows will ask for administrator permission. Standard Windows policy may block loading."
                            }),
                    )
                    .when(!self.message.is_empty(), |d| {
                        d.child(t.help(self.message.clone()).text_color(rgb(t.warning)))
                    })
                    .map(|body| self.scroll.attach(body, t)),
            )
            .child(
                row()
                    .justify_end()
                    .bg(rgb(t.rail))
                    .border_t_1()
                    .border_color(rgb(t.edge))
                    .px(px(26.))
                    .py(px(15.))
                    .when(!self.busy, |d| {
                        d.child(self.control(
                            if self.done { "Finish" } else { "Cancel" },
                            Action::Cancel,
                            cx,
                        ))
                    })
                    .when(!self.busy && !self.done, |d| {
                        d.child(self.control("Install", Action::Install, cx))
                    })
                    .when(self.busy, |d| d.child(t.help("Installing…"))),
            )
    }
}

fn main() {
    if std::env::args_os().nth(1).is_some_and(|s| s == "--verify") {
        if let Err(e) = install::verify() {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    gpui_platform::application().with_assets(Art).run(|cx| {
        fonts(cx);
        input::bind(cx);
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("ZstdDrive Setup".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(700.), px(500.)),
                cx,
            ))),
            window_min_size: Some(size(px(580.), px(430.))),
            ..Default::default()
        };
        let task = cx.open_window(options, |w, cx| cx.new(|cx| Setup::new(w, cx)));
        cx.spawn(async move |cx| {
            if let Err(e) = task.await {
                native::alert(&format!("Cannot open setup. {e}"));
                cx.update(|cx| cx.quit())
            }
        })
        .detach();
        cx.activate(true);
    });
}
