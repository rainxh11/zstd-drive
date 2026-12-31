#![windows_subsystem = "windows"]
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod maintenance;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod performance;
#[cfg(windows)]
mod popup;
#[cfg(windows)]
mod quota;
#[cfg(windows)]
mod schedule;
#[cfg(windows)]
mod scroll;
#[cfg(windows)]
mod theme;
#[cfg(windows)]
mod views;
#[cfg(windows)]
use desktop::*;
#[cfg(not(windows))]
fn main() {
    eprintln!("ZstdDrive requires Windows 11.");
}
#[cfg(windows)]
fn main() {
    if let Err(e) = run() {
        native::alert(&format!("ZstdDrive could not start. {e:#}"))
    }
}

// The Windows GUI has no console. Keep the original hook for debuggers and
// save panic locations without recording user input or the panic payload.
#[cfg(windows)]
fn install_panic_log(dir: std::path::PathBuf) {
    use std::io::Write;
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let pid = std::process::id();
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = dir.join(format!("desktop-{pid}-{timestamp}.panic.log"));
        if let Ok(mut file) = std::fs::File::create_new(path) {
            let _ = writeln!(file, "ZstdDrive {} pid={pid}", env!("CARGO_PKG_VERSION"));
            if let Some(location) = info.location() {
                let _ = writeln!(file, "Panic at {location}");
            }
            let _ = writeln!(file, "{}", std::backtrace::Backtrace::force_capture());
        }
        previous(info);
    }));
}

#[cfg(windows)]
mod desktop {
    use super::{
        input::{self, TextInput},
        native, popup,
        scroll::ScrollArea,
        theme::*,
    };
    use gpui::{prelude::*, *};
    use std::{
        path::{Path, PathBuf},
        sync::mpsc,
        time::{Duration, Instant},
    };
    use zd_control::{
        Action, AutoMount, Configuration, Controller, Preferences, Request, Settings, Slot,
        Snapshot, offline,
    };

    pub fn filename(p: &Path) -> String {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Page {
        Volumes,
        Benchmark,
        Active,
        New,
        Recovery,
        Settings,
        About,
        Details,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Select {
        Letter,
        Level,
        Chunk,
        Unit,
        Period,
        Threads,
        VolumeThreads,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Decision {
        Stop,
        Exit,
        Forget,
        Shrink,
        Remove(u64),
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Do {
        Run(Action),
        Nav(Page),
        Confirm,
        DeleteFile,
        FatalOk,
        CopyError,
        Cancel,
        Create,
        WindowsMetadata,
        MountManager,
        Browse,
        Manifest,
        Copy,
        Reset,
        Motion,
        Transparency,
        Opacity(i16),
        Pick(Select),
        Accept(usize),
        Min,
        Max,
        Close,
        Startup,
        InstallDriver,
        RefreshDriver,
        GlobalGpu,
        VolumeGpu(uuid::Uuid, Option<bool>),
        Disk(char),
        RunBench,
        Rescan,
        TestDisk(char),
        Auto(bool),
        AfterUnmount,
        Periodic,
        RemoveShrink(uuid::Uuid),
        RemoveAuto(usize),
        Switch(usize),
    }
    impl From<Action> for Do {
        fn from(a: Action) -> Self {
            Self::Run(a)
        }
    }
    pub struct Desktop {
        pub settings: Settings,
        pub bench: offline::Bench,
        pub others: Vec<Slot>,
        pub slot_epoch: u64,
        pub anchors: [ScrollHandle; 7],
        pub path_width: usize,
        exit_after_save: bool,
        pub state: Snapshot,
        pub t: Theme,
        pub page: Page,
        pub modal: Option<Decision>,
        pub fatal: Option<String>,
        pub selector: Option<(Select, usize)>,
        pub path: Entity<TextInput>,
        pub quota: Entity<TextInput>,
        pub unit: offline::QuotaUnit,
        pub quota_track: ScrollHandle,
        pub quota_drag: bool,
        pub interval: crate::schedule::Picker,
        pub maintenance: crate::maintenance::Maintenance,
        pub level: u8,
        pub windows_metadata: bool,
        pub system_mount: Option<zd_control::VolumeRef>,
        pub chunk: u16,
        pub letter: String,
        pub focus: FocusHandle,
        pub cancel_focus: FocusHandle,
        pub scroll: ScrollArea,
        pub nav_scroll: ScrollArea,
        pub select_scroll: ScrollArea,
        pub dialog_scroll: ScrollArea,
        pub validation: Option<String>,
        pub narrow: bool,
        pub stacked: bool,
        pub changed: Instant,
        pub(crate) controller: Controller,
        instance: native::Instance,
        tray: native::Tray,
        popup: Option<WindowHandle<popup::Popup>>,
        opening: bool,
        send: mpsc::Sender<popup::Choice>,
        choices: mpsc::Receiver<popup::Choice>,
        explained: bool,
        hidden: bool,
        waiting: bool,
        picking: bool,
        pub(crate) driver: Option<zd_platform::DriverStatus>,
        pub(crate) driver_error: Option<String>,
        pub(crate) installing: bool,
        pub slider: ScrollHandle,
        pub dragging: bool,
    }
    pub fn run() -> anyhow::Result<()> {
        let isolated = std::env::args_os().any(|s| s == "--isolated-test");
        let Some(instance) = native::Instance::acquire(isolated)? else {
            return Ok(());
        };
        let exe = std::env::current_exe()?;
        let settings = Settings::load(isolated, exe.clone())?;
        // Setup has already shown any driver error. Avoid issuing a second
        // elevation prompt when it launches the desktop for offline use.
        let checked = std::env::args_os().any(|s| s == "--driver-checked");
        let driver_ready = if isolated || checked {
            zd_platform::driver_installed()
        } else {
            match zd_platform::ensure_driver(exe.parent().unwrap()) {
                Ok(()) => true,
                Err(e) => {
                    native::alert(&format!(
                        "Mounting is unavailable. {e:#}\n\nYou can still inspect, check and export closed volumes."
                    ));
                    false
                }
            }
        };
        let mut slots = Slot::start(&exe, &settings.value)?;
        // Slot::start has verified this directory's private ACL.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            super::install_panic_log(PathBuf::from(local).join("50LAB ZDrive"));
        }
        if driver_ready {
            Slot::auto_start(&mut slots);
        }
        gpui_platform::application()
            .with_assets(Art)
            .run(move |cx| {
                fonts(cx);
                input::bind(cx);
                let options = WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("ZstdDrive".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(808.), px(560.)),
                        cx,
                    ))),
                    window_min_size: Some(size(px(440.), px(440.))),
                    window_background: WindowBackgroundAppearance::Blurred,
                    ..Default::default()
                };
                let task = cx.open_window(options, move |w, cx| {
                    cx.new(|cx| Desktop::new(slots, settings, instance, w, cx))
                });
                cx.spawn(async move |cx| {
                    if let Err(e) = task.await {
                        native::alert(&format!("Window unavailable. {e}"));
                        cx.update(|cx| cx.quit())
                    }
                })
                .detach();
                cx.activate(true);
            });
        Ok(())
    }
    impl Desktop {
        fn new(
            mut others: Vec<Slot>,
            settings: Settings,
            instance: native::Instance,
            w: &mut Window,
            cx: &mut Context<Self>,
        ) -> Self {
            let mut tray = native::Tray::new(w);
            let (send, choices) = mpsc::channel();
            let focus = cx.focus_handle();
            w.focus(&focus, cx);
            let weak = cx.weak_entity();
            w.on_window_should_close(cx, move |w, cx| {
                let _ = weak.update(cx, |s, cx| s.close(w, cx));
                false
            });
            cx.spawn_in(w, async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    if !matches!(
                        cx.update(|w, cx| weak.update(cx, |s, cx| s.tick(w, cx))),
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
            })
            .detach();
            let idx = others
                .iter()
                .position(|s| s.state.session.is_some() || s.state.blocked || !s.ready())
                .or_else(|| others.iter().position(|s| s.state.missing.is_some()))
                .unwrap_or_default();
            let Slot {
                controller,
                mut state,
                ..
            } = others.remove(idx);
            state.prefs = settings.value.appearance;
            let letter = state.letter.clone();
            let t = Theme::new(state.prefs);
            w.set_background_appearance(t.background());
            tray.update(&state.tooltip(), false, state.failing());
            let quota = cx.new(|cx| {
                let mut input = TextInput::new("2", "Quota value", cx);
                input.numeric_max = Some(offline::QuotaUnit::MAX);
                input
            });
            cx.observe(&quota, |_, _, cx| cx.notify()).detach();
            cx.on_blur(&quota.focus_handle(cx), w, |s, w, cx| {
                if s.quota.read(cx).content.is_empty() {
                    s.set_quota(1, w, cx);
                }
            })
            .detach();
            Self {
                controller,
                instance,
                tray,
                send,
                choices,
                t,
                state,
                page: Page::Volumes,
                bench: Default::default(),
                modal: None,
                fatal: None,
                selector: None,
                settings,
                others,
                slot_epoch: 0,
                anchors: std::array::from_fn(|_| ScrollHandle::new()),
                path_width: 60,
                exit_after_save: false,
                path: cx.new(|cx| TextInput::new("", "Container path", cx)),
                quota,
                unit: Default::default(),
                quota_track: ScrollHandle::new(),
                quota_drag: false,
                interval: crate::schedule::Picker::new(w, cx),
                maintenance: Default::default(),
                level: 3,
                windows_metadata: false,
                system_mount: None,
                chunk: 64,
                letter,
                focus,
                cancel_focus: cx.focus_handle(),
                scroll: ScrollArea::default(),
                nav_scroll: ScrollArea::default(),
                select_scroll: ScrollArea::default(),
                dialog_scroll: ScrollArea::default(),
                validation: None,
                narrow: false,
                stacked: false,
                changed: Instant::now(),
                popup: None,
                opening: false,
                explained: false,
                hidden: false,
                waiting: false,
                picking: false,
                driver: None,
                driver_error: None,
                installing: false,
                slider: ScrollHandle::new(),
                dragging: false,
            }
        }
        fn close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            if self.fatal.is_some() {
                return;
            }
            if self.modal.is_some() || self.selector.is_some() {
                self.dispatch(Do::Cancel, w, cx);
            }
            if !self.tray.online {
                self.validation=Some("The tray icon is unavailable. Press Shift+F10 and choose Exit ZstdDrive to quit.".into());
                cx.notify();
                return;
            }
            if !self.explained {
                self.tray.explain();
                self.explained = true
            }
            self.hidden = true;
            self.send_request(Request::Visible(false));
            native::show(w, false);
        }
        fn quit(&mut self, cx: &mut Context<Self>) {
            if self.settings.pending > 0 {
                self.exit_after_save = true
            } else {
                cx.quit()
            }
        }
        pub fn other_live(&self) -> Option<usize> {
            self.others
                .iter()
                .position(|slot| slot.state.session.is_some() || !slot.ready())
        }
        fn update_tray(&mut self, style: bool) {
            let mut active = std::iter::once(&self.state)
                .chain(self.others.iter().map(|slot| &slot.state))
                .filter(|s| s.session.is_some() || s.blocked);
            let first = active.next().unwrap_or(&self.state);
            let additional = active.count();
            let title = if additional == 0 {
                first.tooltip()
            } else {
                format!(
                    "ZstdDrive · {} sessions · {}",
                    additional + 1,
                    first.tooltip().trim_start_matches("ZstdDrive · ")
                )
            };
            let failing = std::iter::once(&self.state)
                .chain(self.others.iter().map(|s| &s.state))
                .find(|s| s.failing());
            let title = match failing {
                Some(s) if s.retry.is_some() => format!(
                    "ZstdDrive · Retrying zd-windows.exe ({}/5) · {}",
                    s.retry.unwrap(),
                    s.letter
                ),
                Some(_) => format!(
                    "ZstdDrive · Error · {}",
                    title.trim_start_matches("ZstdDrive · ")
                ),
                None => title,
            };
            self.tray.update(&title, style, failing.is_some());
        }
        fn switch(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
            if self.waiting
                || self.picking
                || self.state.operation.is_some()
                || self.modal.is_some()
            {
                return;
            }
            if let Some(slot) = self.others.get_mut(i) {
                self.slot_epoch += 1;
                if let Some(menu) = self.popup.take() {
                    let _ = menu.update(cx, |m, w, _| m.dismiss(w));
                }
                std::mem::swap(&mut self.controller, &mut slot.controller);
                std::mem::swap(&mut self.state, &mut slot.state);
                self.state.prefs = self.settings.value.appearance;
                self.letter = self.state.letter.clone();
                self.update_tray(false);
                self.goto(
                    if self.state.session.is_some() {
                        Page::Active
                    } else {
                        Page::Volumes
                    },
                    w,
                    cx,
                );
                self.send_request(Request::Refresh);
            }
        }
        pub(crate) fn configure(&mut self, next: Configuration) {
            let old = &self.settings.value;
            let broadcast = old.shrink != next.shrink
                || old.compression_threads != next.compression_threads
                || old.thread_overrides != next.thread_overrides
                || old.gpu_enabled != next.gpu_enabled
                || old.gpu_overrides != next.gpu_overrides;
            if let Err(e) = self.settings.save(next) {
                self.validation = Some(e.to_string());
            } else if broadcast {
                let message = || Request::Decoder(self.settings.value.clone());
                self.controller.send(self.state.generation, message());
                for slot in &self.others {
                    slot.controller.send(slot.state.generation, message());
                }
            }
        }
        fn restore(&mut self, w: &mut Window) {
            self.hidden = false;
            native::show(w, true);
            w.activate_window();
            self.send_request(Request::Visible(true));
        }
        fn toggle_popup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            if self.opening {
                return;
            }
            if let Some(menu) = self.popup.take()
                && menu.update(cx, |m, w, _| m.dismiss(w)).is_ok()
            {
                return;
            }
            self.send_request(Request::Refresh);
            let rect = self.tray.placement(popup::height(&self.state, self.t));
            self.opening = true;
            let epoch = self.slot_epoch;
            let task = popup::open(
                self.state.clone(),
                epoch,
                self.t,
                rect,
                self.send.clone(),
                cx,
            );
            cx.spawn_in(w, async move |weak, cx| {
                let menu = task.await;
                let _ = cx.update(|w, cx| {
                    weak.update(cx, |s, cx| {
                        s.opening = false;
                        match menu {
                            Ok(handle) if epoch != s.slot_epoch => {
                                let _ = handle.update(cx, |m, w, _| m.dismiss(w));
                            }
                            Ok(handle) => s.popup = Some(handle),
                            Err(_) => s.restore(w),
                        }
                    })
                });
            })
            .detach();
        }
        fn tick(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let events = native::events();
            if self.fatal.is_some() {
                if events & (native::SHOW | native::MENU) != 0 || self.instance.requested() {
                    self.restore(w);
                }
                if events & (native::STYLE | native::RESTART) != 0 {
                    self.update_tray(true);
                }
                return;
            }
            if self.bench.poll() {
                cx.notify();
            }
            if self.settings.poll() {
                if self.exit_after_save && self.settings.pending == 0 {
                    self.exit_after_save = false;
                    if self.settings.error.is_none() {
                        cx.quit();
                        return;
                    }
                }
                cx.notify()
            }
            let mut others_changed = false;
            for slot in &mut self.others {
                if slot.poll() {
                    self.maintenance.completed(&mut self.settings, &slot.state);
                    others_changed = true;
                    cx.notify()
                }
                if events & native::END != 0 {
                    slot.controller
                        .send(slot.state.generation, Request::EndSession)
                }
            }
            if events & native::END != 0 {
                self.send_request(Request::EndSession)
            }
            if events & native::SHOW != 0 || self.instance.requested() {
                self.restore(w)
            }
            if events & native::MENU != 0 {
                self.toggle_popup(w, cx)
            }
            let style = events & (native::STYLE | native::RESTART) != 0;
            let latest = self.controller.latest();
            if style || latest.is_some() || others_changed {
                let mut appearance = style;
                if let Some(mut next) = latest {
                    if let Some(target) = &next.removed
                        && self.state.removed.as_ref() != Some(target)
                    {
                        let mut config = self.settings.value.clone();
                        config.remove_volume(target);
                        self.configure(config);
                        // The same file can also be open in another offline slot.
                        for slot in &self.others {
                            if slot.state.reason(Action::Remove).is_none()
                                && slot.state.removal_target().as_ref() == Some(target)
                            {
                                slot.controller.send(
                                    slot.state.generation,
                                    Request::Remove {
                                        target: target.clone(),
                                        delete_file: false,
                                    },
                                );
                            }
                        }
                        self.goto(Page::Volumes, w, cx);
                    }
                    self.maintenance.completed(&mut self.settings, &next);
                    next.prefs = self.settings.value.appearance;
                    if next.done && self.other_live().is_none() {
                        self.quit(cx);
                        return;
                    }
                    if next.generation != self.state.generation {
                        self.waiting = false
                    }
                    if next.session.is_none() && self.state.session.is_some() {
                        self.modal = None;
                        if matches!(self.page, Page::Active | Page::Details) {
                            self.page = Page::Volumes
                        }
                    }
                    if next.session.is_some() && self.state.session.is_none() {
                        self.page = Page::Active
                    }
                    if next.session.as_ref().is_some_and(|s| !s.verified())
                        && self.modal != Some(Decision::Forget)
                    {
                        self.modal = None
                    }
                    if next.selected.is_some()
                        && next.operation.is_none()
                        && next.error.is_none()
                        && self.state.selected.as_ref().map(|v| &v.info.uuid)
                            != next.selected.as_ref().map(|v| &v.info.uuid)
                    {
                        if let Some(v) = next.removal_target() {
                            let mut config = self.settings.value.clone();
                            if !config.volumes.contains(&v) {
                                config.volumes.retain(|entry| {
                                    entry.uuid != v.uuid
                                        && !entry
                                            .path
                                            .as_os_str()
                                            .eq_ignore_ascii_case(v.path.as_os_str())
                                });
                                config.volumes.push(v);
                                self.configure(config);
                            }
                        }
                        self.page = Page::Volumes;
                        self.validation = None;
                        self.scroll.handle.set_offset(Point::default());
                    }
                    if self.letter.is_empty()
                        || (next.session.is_some() && self.state.session.is_none())
                    {
                        self.letter = next.letter.clone()
                    }
                    if next.error.is_some()
                        && self.state.operation.is_some()
                        && self.page == Page::New
                    {
                        w.focus(&self.path.focus_handle(cx), cx)
                    }
                    appearance |= next.prefs != self.state.prefs;
                    self.state = next;
                }
                if appearance {
                    self.t = Theme::new(self.state.prefs);
                    w.set_background_appearance(self.t.background())
                }
                self.update_tray(style);
                if let Some(text) = std::iter::once(&self.state)
                    .chain(self.others.iter().map(|s| &s.state))
                    .find_map(|s| s.fatal.clone())
                {
                    self.fatal = Some(text);
                    self.modal = None;
                    self.selector = None;
                    self.dialog_scroll.handle.set_offset(Point::default());
                    if let Some(menu) = self.popup.take() {
                        let _ = menu.update(cx, |m, w, _| m.dismiss(w));
                    }
                    self.restore(w);
                    w.focus(&self.focus, cx);
                    cx.notify();
                    return;
                }
                if !self.tray.online && self.hidden {
                    self.restore(w)
                }
                if let Some(menu) = self.popup {
                    let rect =
                        style.then(|| self.tray.placement(popup::height(&self.state, self.t)));
                    if menu
                        .update(cx, |m, w, cx| {
                            if let Some(rect) = rect {
                                native::popup(w, rect);
                            }
                            m.sync(&self.state, self.t, w, cx)
                        })
                        .is_err()
                    {
                        self.popup = None
                    }
                }
                cx.notify()
            }
            while let Ok((action, generation, epoch)) = self.choices.try_recv() {
                if epoch != self.slot_epoch
                    || (action != Action::Show && generation != self.state.generation)
                {
                    continue;
                }
                let idle_exit = action == Action::Exit
                    && self.state.session.is_none()
                    && self.other_live().is_none()
                    && self.settings.error.is_none();
                if !idle_exit && !matches!(action, Action::OpenDrive | Action::Refresh) {
                    self.restore(w)
                }
                if self.modal.is_none() {
                    self.dispatch(action.into(), w, cx)
                }
            }
            if !self.waiting && !self.picking && !self.exit_after_save && events & native::END == 0
            {
                self.run_due();
            }
        }
        fn send_request(&mut self, r: Request) {
            if let Request::Visible(v) = r {
                for slot in &self.others {
                    slot.controller
                        .send(slot.state.generation, Request::Visible(v))
                }
            }
            if !matches!(
                r,
                Request::Visible(_) | Request::Refresh | Request::EndSession
            ) {
                if self.waiting {
                    return;
                }
                self.waiting = true;
            }
            self.controller.send(self.state.generation, r)
        }
        fn goto(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
            self.quota_drag = false;
            self.page = page;
            if page == Page::Settings && !self.installing {
                self.refresh_driver();
            }
            if page == Page::Benchmark && self.bench.drives.is_empty() {
                self.bench.launch(None);
            }
            self.changed = Instant::now();
            self.scroll.handle.set_offset(Point::default());
            self.selector = None;
            self.modal = None;
            self.validation = None;
            w.focus(&self.focus, cx);
        }
        fn refresh_driver(&mut self) {
            let result = zd_platform::driver_status();
            self.driver_error = result.as_ref().err().map(|e| format!("{e:#}"));
            self.driver = result.ok();
        }

        fn install_driver(&mut self, cx: &mut Context<Self>) {
            if self.installing {
                return;
            }
            self.installing = true;
            self.driver_error = None;
            let task = cx.background_spawn(async {
                let exe = std::env::current_exe()?;
                zd_platform::ensure_driver(exe.parent().unwrap())
            });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |s, cx| {
                    s.installing = false;
                    s.refresh_driver();
                    if let Err(e) = result {
                        s.driver_error = Some(format!("{e:#}"));
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        fn thread_volume(&self) -> Option<uuid::Uuid> {
            if self.page == Page::Volumes
                && let Some(v) = &self.state.selected
            {
                return Some(v.info.uuid);
            }
            self.state.session.as_ref().map(|s| s.id.uuid)
        }
        pub fn choices(&self, kind: Select) -> Vec<String> {
            match kind {
                Select::Threads | Select::VolumeThreads => {
                    let mut v = vec![];
                    if kind == Select::VolumeThreads {
                        v.push("Global".to_string());
                    }
                    v.push("Auto".into());
                    v.extend((1..=32).map(|n| n.to_string()));
                    v
                }
                Select::Period => crate::schedule::Period::labels(),
                Select::Unit => offline::QuotaUnit::ALL
                    .map(|unit| format!("{unit:?}"))
                    .to_vec(),
                Select::Level => (1..=9).map(|i| i.to_string()).collect(),
                Select::Chunk => [16, 64, 128, 256]
                    .iter()
                    .map(|v| format!("{v} KiB"))
                    .collect(),
                Select::Letter => ('A'..='Z').rev().map(|c| format!("{c}:")).collect(),
            }
        }
        pub fn current(&self, kind: Select) -> String {
            match kind {
                Select::Threads | Select::VolumeThreads => {
                    let config = &self.settings.value;
                    let idx = if kind == Select::Threads {
                        config.compression_threads as usize
                    } else {
                        self.thread_volume()
                            .and_then(|id| config.thread_overrides.get(&id))
                            .map_or(0, |n| *n as usize + 1)
                    };
                    self.choices(kind)[idx].clone()
                }
                Select::Period => self.interval.unit.label().to_owned(),
                Select::Unit => format!("{:?}", self.unit),
                Select::Level => self.level.to_string(),
                Select::Chunk => format!("{} KiB", self.chunk),
                Select::Letter => self.letter.clone(),
            }
        }
        fn picker(&mut self, open: bool, export: bool, w: &mut Window, cx: &mut Context<Self>) {
            if self.picking {
                return;
            }
            let generation = self.state.generation;
            self.picking = true;
            let dialog = cx.prompt_for_paths(PathPromptOptions {
                files: open,
                directories: !open,
                multiple: false,
                prompt: Some(
                    if open {
                        "Open container"
                    } else if export {
                        "Select export parent"
                    } else {
                        "Select parent directory"
                    }
                    .into(),
                ),
            });
            cx.spawn_in(w, async move |weak, cx| {
                let result = dialog.await;
                let _ = cx.update(|w, cx| {
                    weak.update(cx, |s, cx| {
                        s.picking = false;
                        if generation != s.state.generation {
                            return;
                        }
                        match result {
                            Ok(Ok(Some(paths))) if !paths.is_empty() => {
                                let path = paths[0].clone();
                                if open {
                                    s.open_volume(Request::Inspect(path), w, cx)
                                } else if export {
                                    s.send_request(Request::Export(
                                        path.join(format!(
                                            "ZDrive export {}",
                                            uuid::Uuid::new_v4()
                                        )),
                                    ))
                                } else {
                                    let value = path.join("ZDrive").join("scratch.zdrive");
                                    s.path
                                        .update(cx, |p, cx| p.set(&value.to_string_lossy(), w, cx));
                                    w.focus(&s.path.focus_handle(cx), cx)
                                }
                            }
                            Ok(Ok(_)) => {}
                            _ => {
                                s.validation = Some(
                                    "The Windows file picker could not open. Try again.".into(),
                                )
                            }
                        }
                        cx.notify()
                    })
                });
            })
            .detach();
        }
        // Keep each open volume in its own controller so switching volumes never
        // replaces a selection or redirects a live host's session journal.
        fn open_volume(&mut self, request: Request, w: &mut Window, cx: &mut Context<Self>) {
            if self.waiting || self.picking || self.state.operation.is_some() {
                return;
            }
            if let Request::Inspect(path) = &request {
                let same = |s: &Snapshot| {
                    s.volume_path()
                        .is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                };
                if let Some(i) = self.others.iter().position(|s| same(&s.state)) {
                    self.switch(i, w, cx);
                }
                if same(&self.state) {
                    if self.state.session.is_some() {
                        self.goto(Page::Active, w, cx);
                    } else {
                        self.send_request(request);
                    }
                    return;
                }
            }
            if self.state.volume_path().is_some() || self.state.blocked {
                let free = self.others.iter().position(|s| {
                    s.ready()
                        && s.state.volume_path().is_none()
                        && !s.state.blocked
                        && s.state.error.is_none()
                });
                let i = if let Some(i) = free {
                    i
                } else {
                    match Slot::empty(&self.settings.value) {
                        Ok(slot) => {
                            self.others.push(slot);
                            self.others.len() - 1
                        }
                        Err(e) => {
                            self.validation = Some(e.to_string());
                            return;
                        }
                    }
                };
                let page = self.page;
                self.switch(i, w, cx);
                self.page = page;
            }
            self.send_request(request);
        }

        fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let path = PathBuf::from(self.path.read(cx).content.as_ref());
            if !path.is_absolute()
                || !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zdrive"))
            {
                self.validation = Some("Enter a new absolute .zdrive path.".into());
                w.focus(&self.path.focus_handle(cx), cx);
                return;
            }
            self.open_volume(
                Request::Create(offline::Create {
                    windows_metadata: self.windows_metadata,
                    path,
                    quota: self.unit.bytes(self.quota_value(cx)),
                    chunk_kib: self.chunk,
                    level: self.level,
                }),
                w,
                cx,
            );
        }
        pub fn dispatch(&mut self, d: Do, w: &mut Window, cx: &mut Context<Self>) {
            use Do::*;
            if self.fatal.is_some() && !matches!(d, FatalOk | CopyError) {
                return;
            }
            if let Run(a) = d
                && self.state.reason(a).is_some()
            {
                return;
            }
            self.validation = None;
            match d {
                FatalOk => {
                    if self.fatal.is_some() {
                        cx.quit();
                    }
                }
                CopyError => {
                    if let Some(text) = &self.fatal {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    }
                }
                Run(Action::Show | Action::Progress) => self.goto(
                    if self.state.session.is_some() {
                        Page::Active
                    } else {
                        Page::Volumes
                    },
                    w,
                    cx,
                ),
                Run(Action::OpenContainer) => self.picker(true, false, w, cx),
                Run(Action::New) => self.goto(Page::New, w, cx),
                Run(Action::Recovery) => self.goto(Page::Recovery, w, cx),
                Run(Action::Settings) => self.goto(Page::Settings, w, cx),
                Run(Action::ChooseDrive) => self.goto(Page::Volumes, w, cx),
                Run(Action::Mount) => {
                    let system = self.system_mount.take().is_some_and(|id| {
                        self.state
                            .selected
                            .as_ref()
                            .is_some_and(|v| v.info.uuid == id.uuid && v.path == id.path)
                    });
                    self.send_request(if system {
                        Request::MountSystem(self.letter.clone())
                    } else {
                        Request::Mount(self.letter.clone())
                    })
                }
                Run(Action::Check) => self.send_request(Request::Check),
                Run(Action::Inspect) => {
                    if let Some(v) = &self.state.selected {
                        self.send_request(Request::Inspect(v.path.clone()))
                    }
                }
                Run(Action::Export) => self.picker(false, true, w, cx),
                Run(Action::OpenDrive) => self.send_request(Request::Open),
                Run(Action::Exit) if self.state.session.is_none() => {
                    if let Some(i) = self.other_live() {
                        self.switch(i, w, cx);
                        self.validation =
                            Some("Close the remaining active drive before exit.".into())
                    } else if !self.waiting && !self.picking {
                        self.quit(cx)
                    }
                }
                Run(
                    a @ (Action::Stop
                    | Action::Exit
                    | Action::Forget
                    | Action::Shrink
                    | Action::Remove),
                ) => {
                    self.dialog_scroll.handle.set_offset(Point::default());
                    self.modal = Some(match a {
                        Action::Stop => Decision::Stop,
                        Action::Exit => Decision::Exit,
                        Action::Shrink => Decision::Shrink,
                        Action::Remove => Decision::Remove(self.state.generation),
                        _ => Decision::Forget,
                    });
                    w.focus(&self.cancel_focus, cx);
                }
                Run(Action::Refresh) => self.send_request(Request::Refresh),
                Run(Action::Details) => self.goto(Page::Details, w, cx),
                Nav(page) => self.goto(page, w, cx),
                Close => self.close(w, cx),
                Min => w.minimize_window(),
                Max => native::toggle_maximize(w),
                Cancel => {
                    self.selector = None;
                    self.modal = None;
                    w.focus(&self.focus, cx)
                }
                Confirm | DeleteFile => {
                    let decision = self.modal.take();
                    w.focus(&self.focus, cx);
                    if let Some(what) = decision {
                        if let Decision::Remove(generation) = what {
                            let delete_file = d == DeleteFile;
                            if self.state.generation == generation
                                && self.state.reason(Action::Remove).is_none()
                                && (!delete_file || self.state.missing.is_none())
                                && let Some(target) = self.state.removal_target()
                            {
                                self.goto(Page::Volumes, w, cx);
                                self.send_request(Request::Remove {
                                    target,
                                    delete_file,
                                });
                            }
                        } else if d == DeleteFile {
                            return;
                        } else if what == Decision::Shrink {
                            if self.state.reason(Action::Shrink).is_none() {
                                self.scroll.handle.set_offset(Point::default());
                                self.send_request(Request::Shrink)
                            }
                        } else if what == Decision::Forget {
                            self.send_request(Request::Forget)
                        } else if self.state.reason(Action::Stop).is_none() {
                            self.goto(Page::Active, w, cx);
                            self.send_request(Request::Stop(
                                what == Decision::Exit && self.other_live().is_none(),
                            ))
                        }
                    }
                }
                Create => self.submit(w, cx),
                WindowsMetadata => self.windows_metadata = !self.windows_metadata,
                MountManager => {
                    if let Some(v) = &self.state.selected {
                        self.system_mount = if self
                            .system_mount
                            .as_ref()
                            .is_some_and(|id| id.uuid == v.info.uuid && id.path == v.path)
                        {
                            None
                        } else if zd_platform::is_elevated() {
                            Some(zd_control::VolumeRef {
                                uuid: v.info.uuid,
                                path: v.path.clone(),
                            })
                        } else {
                            self.validation =
                                Some("Run ZstdDrive as administrator to use Mount Manager.".into());
                            None
                        };
                    }
                }
                Browse => self.picker(false, false, w, cx),
                Manifest => {
                    if let Some(path) = &self.state.manifest {
                        cx.open_with_system(path)
                    }
                }
                Copy => {
                    let path = if matches!(self.page, Page::Active | Page::Details)
                        || self.state.selected.is_none()
                    {
                        self.state.session.as_ref().map(|s| &s.id.path)
                    } else {
                        self.state.selected.as_ref().map(|v| &v.path)
                    };
                    if let Some(path) = path {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            path.to_string_lossy().into_owned(),
                        ));
                    }
                }
                Reset | Motion | Transparency | Opacity(_) => {
                    let mut p = self.state.prefs;
                    match d {
                        Reset => p = Preferences::default(),
                        Motion => p.reduce_motion = !p.reduce_motion,
                        Transparency => p.reduce_transparency = !p.reduce_transparency,
                        Opacity(delta) => {
                            p.opacity = (i16::from(p.opacity) + delta).clamp(60, 100) as u8
                        }
                        _ => unreachable!(),
                    }
                    self.state.prefs = p;
                    self.t = Theme::new(p);
                    w.set_background_appearance(self.t.background());
                    let mut next = self.settings.value.clone();
                    next.appearance = p;
                    self.configure(next)
                }
                GlobalGpu | VolumeGpu(..) => {
                    let mut next = self.settings.value.clone();
                    if let VolumeGpu(id, override_gpu) = d {
                        if let Some(value) = override_gpu {
                            next.gpu_overrides.insert(id, value);
                        } else {
                            next.gpu_overrides.remove(&id);
                        }
                    } else {
                        next.gpu_enabled = !next.gpu_enabled;
                    }
                    self.configure(next);
                }
                Periodic | AfterUnmount => self.toggle_schedule(d),
                RemoveShrink(uuid) => {
                    let mut next = self.settings.value.clone();
                    next.shrink.retain(|s| s.uuid != uuid);
                    self.configure(next);
                }
                Disk(letter) => self.bench.chosen = Some(letter),
                TestDisk(letter) => {
                    self.bench.chosen = Some(letter);
                    self.goto(Page::Benchmark, w, cx);
                }
                Rescan => self.bench.launch(None),
                RunBench => {
                    if let Some(l) = self.bench.chosen {
                        self.bench.launch(Some(l));
                    }
                }
                InstallDriver => self.install_driver(cx),
                RefreshDriver => self.refresh_driver(),
                Startup => {
                    let mut next = self.settings.value.clone();
                    next.start_with_windows = !next.start_with_windows;
                    self.configure(next)
                }
                Switch(i) => self.switch(i, w, cx),
                RemoveAuto(i) => {
                    let mut next = self.settings.value.clone();
                    if i < next.auto_mount.len() {
                        next.auto_mount.remove(i);
                        self.configure(next)
                    }
                }
                Auto(active) => {
                    let item = if active {
                        self.state
                            .session
                            .as_ref()
                            .filter(|s| s.verified())
                            .map(|s| AutoMount {
                                path: s.id.path.clone(),
                                uuid: s.id.uuid,
                                drive: s.id.drive.clone(),
                            })
                    } else {
                        self.state.selected.as_ref().map(|v| AutoMount {
                            path: v.path.clone(),
                            uuid: v.info.uuid,
                            drive: self.letter.clone(),
                        })
                    };
                    if let Some(v) = item {
                        let mut next = self.settings.value.clone();
                        let exact = next.auto_mount.contains(&v);
                        next.auto_mount
                            .retain(|a| a.uuid != v.uuid || a.path != v.path);
                        if !exact {
                            next.auto_mount.push(v)
                        }
                        self.configure(next);
                    }
                }
                Pick(kind) => {
                    let i = self
                        .choices(kind)
                        .iter()
                        .position(|x| x == &self.current(kind))
                        .unwrap_or_default();
                    self.selector = Some((kind, i));
                    self.select_scroll.handle.scroll_to_item(i);
                    w.focus(&self.focus, cx);
                }
                Accept(i) => {
                    if let Some((kind, _)) = self.selector.take() {
                        match kind {
                            Select::Threads | Select::VolumeThreads => {
                                let mut next = self.settings.value.clone();
                                if kind == Select::Threads {
                                    next.compression_threads = i as u8;
                                } else if let Some(id) = self.thread_volume() {
                                    if i == 0 {
                                        next.thread_overrides.remove(&id);
                                    } else {
                                        next.thread_overrides.insert(id, (i - 1) as u8);
                                    }
                                }
                                self.configure(next);
                            }
                            Select::Period => self.set_period(i, w, cx),
                            Select::Unit => self.unit = offline::QuotaUnit::ALL[i],
                            Select::Level => self.level = i as u8 + 1,
                            Select::Chunk => self.chunk = [16, 64, 128, 256][i],
                            Select::Letter => self.letter = self.choices(kind)[i].clone(),
                        }
                        w.focus(&self.focus, cx);
                    }
                }
            }
            cx.notify();
        }
        pub fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
            let k = e.keystroke.key.as_str();
            if self.fatal.is_some() {
                if k == "tab" {
                    w.focus_next(cx);
                }
                if k == "enter" && !e.is_held && self.focus.is_focused(w) {
                    self.dispatch(Do::FatalOk, w, cx);
                }
                return;
            }
            if k == "escape" && (self.modal.is_some() || self.selector.is_some()) {
                self.dispatch(Do::Cancel, w, cx);
                return;
            }
            if let Some((kind, i)) = self.selector {
                let n = self.choices(kind).len();
                let j = match k {
                    "up" => (i + n - 1) % n,
                    "down" => (i + 1) % n,
                    "home" => 0,
                    "end" => n - 1,
                    "enter" | "space" if !e.is_held => return self.dispatch(Do::Accept(i), w, cx),
                    "tab" => return self.dispatch(Do::Cancel, w, cx),
                    _ => return,
                };
                self.selector = Some((kind, j));
                self.select_scroll.handle.scroll_to_item(j);
                cx.notify();
                return;
            }
            if k == "tab" {
                if e.keystroke.modifiers.shift {
                    w.focus_prev(cx)
                } else {
                    w.focus_next(cx)
                }
            }
            if self.modal.is_some() || e.is_held {
                return;
            }
            if k == "menu" || (k == "f10" && e.keystroke.modifiers.shift) {
                self.toggle_popup(w, cx)
            }
            if k == "f5" {
                self.send_request(Request::Refresh)
            }
            if e.keystroke.modifiers.control && k == "o" {
                self.dispatch(Action::OpenContainer.into(), w, cx)
            }
            if e.keystroke.modifiers.control && k == "n" {
                self.dispatch(Action::New.into(), w, cx)
            }
        }
    }
}
