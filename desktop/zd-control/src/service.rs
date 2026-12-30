//! One serialized pipe owner. A separate, single offline slot keeps long checks
//! and manifest streaming independent of process observation.
use crate::{offline::*, *};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zd_platform as os;

#[derive(Debug)]
pub enum Request {
    Decoder(crate::Configuration),
    Create(Create),
    Inspect(PathBuf),
    InspectScheduled(PathBuf, Uuid),
    Due(PathBuf, Uuid),
    Check,
    Shrink,
    Remove {
        target: VolumeRef,
        delete_file: bool,
    },
    Export(PathBuf),
    Mount(String),
    MountSystem(String),
    Open,
    Stop(bool),
    Refresh,
    Forget,
    Visible(bool),
    EndSession,
    Auto(crate::AutoMount),
}
impl Request {
    fn action(&self) -> Option<Action> {
        Some(match self {
            Self::Create(_) => Action::New,
            Self::Inspect(_) | Self::InspectScheduled(..) => Action::OpenContainer,
            Self::Check => Action::Check,
            Self::Shrink => Action::Shrink,
            Self::Remove { .. } => Action::Remove,
            Self::Export(_) => Action::Export,
            Self::Mount(_) | Self::MountSystem(_) => Action::Mount,
            Self::Open => Action::OpenDrive,
            Self::Stop(_) => Action::Stop,
            Self::Forget => Action::Forget,
            _ => return None,
        })
    }
}
enum Outcome {
    Selected(Volume),
    Deleted(VolumeRef),
    Checked(Report),
    Shrunk(ShrinkResult, Uuid, PathBuf),
    Exported(u64),
}
enum Event {
    User(u64, Request),
    Finished(u64, Result<Outcome>),
    Shrinking(u64, u8),
}
pub struct Controller {
    tx: Sender<Event>,
    updates: Receiver<Snapshot>,
    cancel: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}
impl Controller {
    pub fn start() -> Result<Self> {
        let dir = PathBuf::from(
            std::env::var_os("LOCALAPPDATA").context("Local application directory unavailable")?,
        )
        .join("50LAB ZDrive");
        let exe = std::env::current_exe()?;
        Self::with_paths(
            dir,
            exe.with_file_name("zd-windows.exe"),
            exe.with_file_name("zdrive.exe"),
        )
    }
    pub fn with_paths(dir: PathBuf, host: PathBuf, cli: PathBuf) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (out, updates) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let refresh = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            config: Default::default(),
            apply_settings: true,
            dir,
            host,
            cli,
            tx: tx.clone(),
            out,
            cancel: cancel.clone(),
            refresh: refresh.clone(),
            state: Snapshot::default(),
            process: None,
            mapping: None,
            visible: true,
            phase_since: Instant::now(),
            next: Instant::now(),
            backoff: 100,
            record: PathBuf::new(),
            missing_record: None,
            operation: 0,
            exit_after_shrink: false,
            pending_shrink: None,
            retry_at: None,
            attempts: 0,
            healthy_since: None,
            stopping: false,
            last_output: String::new(),
        };
        std::thread::Builder::new()
            .name("zdrive-control".into())
            .spawn(move || worker.run(rx))?;
        Ok(Self {
            tx,
            updates,
            cancel,
            refresh,
        })
    }
    pub fn send(&self, generation: u64, req: Request) {
        if matches!(req, Request::Refresh) && self.refresh.swap(true, Relaxed) {
            return;
        }
        let _ = self.tx.send(Event::User(generation, req));
    }
    pub fn latest(&self) -> Option<Snapshot> {
        self.updates.try_iter().last()
    }
    pub(crate) fn initial(&self) -> Result<Snapshot> {
        Ok(self.updates.recv_timeout(Duration::from_secs(5))?)
    }
}
fn save(dir: &Path, path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let temp = dir.join(format!("{}.tmp", Uuid::new_v4()));
    let mut file = File::create_new(&temp)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    drop(file);
    os::publish_record(&temp, path)
}
fn issue(host: &Path) -> Option<String> {
    if !host.is_file() {
        return Some("Missing zd-windows.exe. Extract the complete package to mount.".into());
    }
    os::runtime_path().err().map(|e| e.to_string())
}
fn suggest() -> String {
    ('D'..='Z')
        .rev()
        .chain(['B', 'A'])
        .find_map(|c| os::free_drive(&format!("{c}:")).ok())
        .unwrap_or_default()
}

struct Worker {
    config: crate::Configuration,
    apply_settings: bool,
    dir: PathBuf,
    host: PathBuf,
    cli: PathBuf,
    record: PathBuf,
    missing_record: Option<Record>,
    tx: Sender<Event>,
    out: Sender<Snapshot>,
    cancel: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
    state: Snapshot,
    process: Option<os::Process>,
    mapping: Option<os::SessionDrive>,
    visible: bool,
    phase_since: Instant,
    next: Instant,
    backoff: u64,
    operation: u64,
    exit_after_shrink: bool,
    pending_shrink: Option<(PathBuf, Uuid, bool)>,
    retry_at: Option<Instant>,
    attempts: u8,
    healthy_since: Option<Instant>,
    stopping: bool,
    last_output: String,
}
impl Worker {
    fn missing_after_exit(id: &Record) -> bool {
        let Some((pid, created)) = id.process else {
            return false;
        };
        matches!(id.path.try_exists(), Ok(false))
            && os::free_drive(&id.drive).is_ok()
            && matches!(os::Process::recorded_exited(pid, created), Ok(true))
    }

    fn init(&mut self) -> Result<()> {
        os::private_dir(&self.dir)?;
        self.record = self
            .dir
            .join(format!("session-{}.json", os::session_number()?));
        self.state.runtime_issue = issue(&self.host);
        self.state.letter = suggest();
        if self.record.try_exists()? {
            let id: Record = serde_json::from_slice(&fs::read(os::plain_path(&self.record)?)?)?;
            id.validate()?;
            if Self::missing_after_exit(&id) {
                self.state.missing = Some(VolumeRef {
                    path: id.path.clone(),
                    uuid: id.uuid,
                });
                self.missing_record = Some(id);
                return Ok(());
            }
            ensure!(
                id.exe == self.host,
                "Launch the original package at {} to reconnect.",
                id.exe.display()
            );
            let pid = id.process;
            self.state.letter = id.drive.clone();
            self.state.session = Some(Session::new(id, None));
            if let Some((pid, created)) = pid {
                self.process = Some(
                    os::Process::reopen(pid, &self.host, Some(created))
                        .context("Previous exit unverified. Preserve the backing directory.")?,
                );
            }
        }
        Ok(())
    }
    fn publish(&self) {
        let _ = self.out.send(self.state.clone());
    }
    fn run(mut self, rx: Receiver<Event>) {
        if let Err(e) = self.init() {
            self.state.blocked = true;
            let mut message = format!("Cannot verify saved session. {e:#} No mount was adopted.");
            if let Some(s) = &mut self.state.session {
                message.push_str(&format!(
                    " Check the saved drive with zdrive stats {} --json",
                    s.id.drive
                ));
                s.fail("Previous exit unverified".into());
            }
            self.state.error = Some(message);
        }
        self.publish();
        while !self.cancel.load(Relaxed) {
            if let Ok(event) = rx.recv_timeout(Duration::from_millis(80)) {
                if let Err(e) = self.handle(event) {
                    self.state.error = Some(format!("{e:#}"))
                }
                if self.state.operation.is_none()
                    && let Some((path, uuid, exit)) = self.pending_shrink.take()
                {
                    if let Err(err) = self.start_offline(Request::Shrink, Some((path, uuid))) {
                        self.state.error = Some(format!("{err:#}"));
                    } else {
                        self.exit_after_shrink = exit;
                    }
                }
                self.publish();
            }
            if self.state.session.is_some()
                && !self.state.blocked
                && self.state.fatal.is_none()
                && let Err(e) = self.tick()
            {
                if let Some(s) = &mut self.state.session {
                    s.fail(format!("{e:#}"))
                }
                self.next = Instant::now() + Duration::from_secs(2);
                self.publish();
            }
        }
    }
    fn handle(&mut self, event: Event) -> Result<()> {
        let (generation, request) = match event {
            Event::Shrinking(id, percent) => {
                if self.operation == id && self.state.operation.is_some() {
                    self.state.shrink_progress = Some(percent);
                }
                return Ok(());
            }
            Event::Finished(n, result) => {
                if n != self.operation || self.state.operation.is_none() {
                    return Ok(());
                }
                self.state.operation = None;
                self.state.shrink_progress = None;
                self.state.generation += 1;
                let exit = std::mem::take(&mut self.exit_after_shrink);
                match result? {
                    Outcome::Selected(v) => {
                        self.state.missing = None;
                        self.state.selected = Some(v);
                        self.state.report = None;
                        self.state.manifest = None;
                        self.state.runtime_issue = issue(&self.host);
                        if self.state.letter.is_empty() {
                            self.state.letter = suggest()
                        }
                    }
                    Outcome::Deleted(target) => self.clear_volume(target, true),
                    Outcome::Shrunk(result, uuid, path) => {
                        let now = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        self.config.mark_shrunk(uuid, &path, now);
                        self.state.last_shrink = Some((uuid, path, now));
                        self.state.done = exit;
                        self.state.shrink_progress = Some(100);
                        let reclaimed = result.before.saturating_sub(result.allocated);
                        self.state.notice = Some(format!(
                            "{} reclaimed on disk · File size {} → {} · Quota unchanged",
                            bytes(reclaimed),
                            bytes(result.old_length),
                            bytes(result.length)
                        ));
                    }
                    Outcome::Checked(report) => self.state.report = Some(report),
                    Outcome::Exported(count) => {
                        self.state.notice = Some(format!("Export complete · {count} entries."))
                    }
                }
                return Ok(());
            }
            Event::User(generation, req) => (generation, req),
        };
        match request {
            Request::Decoder(config) => {
                if self.config.gpu_enabled != config.gpu_enabled
                    || self.config.gpu_overrides != config.gpu_overrides
                    || self.config.compression_threads != config.compression_threads
                    || self.config.thread_overrides != config.thread_overrides
                {
                    self.apply_settings = true;
                    self.next = Instant::now();
                }
                self.config = config;
                return Ok(());
            }
            Request::Visible(v) => {
                self.visible = v;
                if v {
                    self.next = Instant::now()
                }
                return Ok(());
            }
            Request::Refresh => {
                self.refresh.store(false, Relaxed);
                self.next = Instant::now();
                self.state.runtime_issue = issue(&self.host);
                if self.state.blocked
                    && self.process.is_none()
                    && !self.record.as_os_str().is_empty()
                {
                    self.state.session = None;
                    self.init()?;
                    self.state.blocked = false;
                    self.state.error = None;
                }
                return Ok(());
            }
            Request::EndSession => {
                self.stopping = true;
                self.retry_at = None;
                if self.state.session.as_ref().is_some_and(Session::verified) {
                    return self.control(true, false);
                }
                return Ok(());
            }
            _ => {}
        }
        if generation != self.state.generation {
            return Ok(());
        }
        if let Request::Due(path, uuid) = &request {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if self.state.session.is_some()
                || self.state.blocked
                || self.state.operation.is_some()
                || !self
                    .config
                    .shrink_for(*uuid, path)
                    .is_some_and(|item| item.due(now))
            {
                return Ok(());
            }
        }
        if let Some(reason) = request.action().and_then(|a| self.state.reason(a)) {
            anyhow::bail!("{reason}")
        }
        self.state.generation += 1;
        self.state.error = None;
        self.state.notice = None;
        self.state.shrink_progress = None;
        self.state.removed = None;
        // A missing saved file is a list entry, never a placeholder volume.
        // Preserve permission and validation errors as errors.
        let saved = match &request {
            Request::Auto(entry) => Some((&entry.path, entry.uuid)),
            Request::InspectScheduled(path, uuid) => Some((path, *uuid)),
            _ => None,
        };
        if let Some((path, uuid)) = saved
            && !path.try_exists()?
        {
            self.state.missing = Some(VolumeRef {
                path: path.clone(),
                uuid,
            });
            self.state.selected = None;
            return Ok(());
        }
        match request {
            Request::Remove {
                target,
                delete_file,
            } => {
                ensure!(
                    self.state.removal_target().as_ref() == Some(&target),
                    "Volume selection changed."
                );
                if delete_file {
                    ensure!(
                        self.state.missing.is_none(),
                        "Only list removal is available."
                    );
                    self.offline(Request::Remove {
                        target,
                        delete_file,
                    })
                } else {
                    if let Some(saved) = &self.missing_record
                        && target.uuid == saved.uuid
                        && target.path == saved.path
                    {
                        let record: Record =
                            serde_json::from_slice(&fs::read(os::plain_path(&self.record)?)?)?;
                        ensure!(
                            &record == saved && Self::missing_after_exit(&record),
                            "The saved session changed. Reopen ZstdDrive to check its status."
                        );
                        fs::rename(
                            &self.record,
                            self.dir.join(format!("unresolved-{}.json", Uuid::new_v4())),
                        )?;
                        self.missing_record = None;
                    }
                    self.clear_volume(target, false);
                    Ok(())
                }
            }
            Request::Auto(entry) => {
                ensure!(
                    !self.state.blocked
                        && self.state.session.is_none()
                        && self.state.operation.is_none(),
                    "An existing session needs attention."
                );
                self.state.letter = entry.drive.clone();
                let drive = os::free_drive(&entry.drive)?;
                os::mount_candidate(&entry.path)?;
                compatible(&self.cli)?;
                let v = inspect(&self.cli, &entry.path)?;
                ensure!(
                    v.info.uuid == entry.uuid,
                    "Auto-mount refused. The volume UUID changed."
                );
                self.state.selected = Some(v);
                self.mount(&drive, false)
            }
            Request::Due(path, uuid) => self.start_offline(Request::Shrink, Some((path, uuid))),
            Request::Mount(d) => self.mount(&d, false),
            Request::MountSystem(d) => self.mount(&d, true),
            Request::Open => self.control(false, false),
            Request::Stop(exit) => self.control(true, exit),
            Request::Forget => {
                ensure!(
                    self.process.is_none() && !self.record.as_os_str().is_empty(),
                    "Cannot discard a supervised process."
                );
                if let Some(s) = &self.state.session {
                    compatible(&self.cli)?;
                    let v = inspect(&self.cli, &s.id.path)
                        .context("Cannot confirm offline access. Close the original host first.")?;
                    ensure!(v.info.uuid == s.id.uuid, "The original path has changed.");
                    self.state.selected = Some(v);
                }
                fs::rename(
                    &self.record,
                    self.dir.join(format!("unresolved-{}.json", Uuid::new_v4())),
                )?;
                self.state.blocked = false;
                self.state.session = None;
                self.state.notice=Some("Saved session set aside. Previous exit unverified. Preserve the directory and check a copy.".into());
                Ok(())
            }
            other => self.offline(other),
        }
    }

    fn clear_volume(&mut self, target: VolumeRef, deleted: bool) {
        self.config.remove_volume(&target);
        self.state.selected = None;
        self.state.missing = None;
        self.state.report = None;
        self.state.manifest = None;
        self.state.last_shrink = None;
        self.state.notice = Some(
            if deleted {
                "Volume and container file deleted."
            } else {
                "Volume removed from the list. No file was deleted."
            }
            .into(),
        );
        self.state.removed = Some(target);
    }

    fn offline(&mut self, request: Request) -> Result<()> {
        let target = self
            .state
            .selected
            .as_ref()
            .map(|v| (v.path.clone(), v.info.uuid));
        self.start_offline(request, target)
    }
    fn start_offline(&mut self, request: Request, selected: Option<(PathBuf, Uuid)>) -> Result<()> {
        let cli = self.cli.clone();
        let manifest = self.dir.join(format!("export-{}.jsonl", Uuid::new_v4()));
        let shrinking = matches!(&request, Request::Shrink);
        let label = match &request {
            Request::Create(_) => "Creating volume…",
            Request::Inspect(_) | Request::InspectScheduled(..) => "Inspecting volume…",
            Request::Shrink => "Shrinking volume…",
            Request::Remove {
                delete_file: true, ..
            } => "Deleting container…",
            Request::Check => {
                self.state.report = None;
                "Checking volume…"
            }
            Request::Export(_) => {
                ensure!(
                    !self.record.as_os_str().is_empty(),
                    "Private manifest directory unavailable."
                );
                self.state.manifest = Some(manifest.clone());
                "Exporting files…"
            }
            _ => anyhow::bail!("Invalid offline request"),
        };
        let tx = self.tx.clone();
        self.operation += 1;
        let id = self.operation;
        let execute = move || -> Result<Outcome> {
            compatible(&cli)?;
            match request {
                Request::Create(spec) => Ok(Outcome::Selected(create(&cli, spec)?)),
                Request::Inspect(path) => Ok(Outcome::Selected(inspect(&cli, &path)?)),
                Request::Remove {
                    target,
                    delete_file: true,
                } => {
                    delete_container(&cli, &target)?;
                    Ok(Outcome::Deleted(target))
                }
                Request::InspectScheduled(path, uuid) => {
                    let volume = inspect(&cli, &path)?;
                    ensure!(
                        volume.info.uuid == uuid,
                        "Saved volume has changed. Inspect it again."
                    );
                    Ok(Outcome::Selected(volume))
                }
                _ => {
                    let (path, uuid) = selected.context("No closed volume selected.")?;
                    let current = inspect(&cli, &path)?;
                    ensure!(
                        current.info.uuid == uuid,
                        "Container changed. Inspect it again."
                    );
                    match request {
                        Request::Shrink => {
                            let result = shrink(&cli, &current, |pct| {
                                let _ = tx.send(Event::Shrinking(id, pct));
                            })?;
                            Ok(Outcome::Shrunk(result, current.info.uuid, current.path))
                        }
                        Request::Check => Ok(Outcome::Checked(check(&cli, &path)?)),
                        Request::Export(to) => {
                            let message = "Export incomplete. Keep any partial files and manifest. Retry to a fresh folder.";
                            let count = export(&cli, &path, &to, &manifest).context(message)?;
                            Ok(Outcome::Exported(count))
                        }
                        _ => unreachable!(),
                    }
                }
            }
        };
        let finished = self.tx.clone();
        std::thread::Builder::new()
            .name("zdrive-offline".into())
            .spawn(move || {
                let _ = finished.send(Event::Finished(id, execute()));
            })?;
        if shrinking {
            self.state.shrink_progress = Some(0);
        }
        self.state.operation = Some(label.into());
        Ok(())
    }
    fn mount(&mut self, d: &str, mount_manager: bool) -> Result<()> {
        ensure!(
            !mount_manager || os::is_elevated(),
            "Run ZstdDrive as administrator to use Mount Manager."
        );
        let v = self
            .state
            .selected
            .as_ref()
            .context("Inspect a closed volume first.")?;
        self.state.letter = d.into();
        let drive = os::free_drive(d).context("Choose a free drive letter.")?;
        compatible(&self.cli)?;
        os::runtime_path()?;
        os::mount_candidate(&v.path)
            .context("Check the volume owner and private NTFS directory.")?;
        let id = Record {
            mount_manager,
            schema: 1,
            path: v.path.clone(),
            uuid: v.info.uuid,
            drive,
            mount_id: Uuid::new_v4(),
            exe: self.host.clone(),
            process: None,
        };
        let info = v.info.clone();
        self.attempts = 0;
        self.stopping = false;
        self.last_output.clear();
        self.state.selected = None;
        self.state.report = None;
        self.state.manifest = None;
        self.launch(Session::new(id, Some(info)))
    }

    fn launch(&mut self, mut session: Session) -> Result<()> {
        let id = &session.id;
        let result = (|| -> Result<_> {
            os::free_drive(&id.drive)?;
            os::mount_candidate(&id.path)?;
            let mut cmd = native(&self.host)?;
            ensure!(
                !self.record.try_exists()?,
                "Unresolved controller record. Restart the desktop."
            );
            let (out, err) = self.logs(id.mount_id);
            cmd.arg("mount-managed")
                .arg(&id.path)
                .arg(&id.drive)
                .arg("--expect-uuid")
                .arg(id.uuid.to_string())
                .arg("--mount-id")
                .arg(id.mount_id.to_string())
                .args(["--gpu", self.config.decoder(id.uuid)])
                .args(["--threads", &self.config.threads(id.uuid).to_string()])
                .stdout(File::create_new(out)?)
                .stderr(File::create_new(err)?);
            if id.mount_manager {
                cmd.arg("--mount-manager");
            }
            save(&self.dir, &self.record, id)?;
            match cmd.spawn() {
                Ok(child) => Ok(child),
                Err(e) => {
                    fs::remove_file(&self.record)?;
                    Err(e.into())
                }
            }
        })();
        let child = match result {
            Ok(child) => child,
            Err(err) => {
                self.retry(session, format!("Could not start zd-windows.exe. {err:#}"));
                return Ok(());
            }
        };
        self.process = os::Process::child(child).ok();
        session.id.process = self.process.as_ref().map(|p| (p.pid, p.created));
        self.state.session = Some(session);
        self.phase_since = Instant::now();
        self.next = self.phase_since;
        self.backoff = 100;
        save(
            &self.dir,
            &self.record,
            &self.state.session.as_ref().unwrap().id,
        )
        .context("Host started. Pending identity retained on disk.")
    }

    fn logs(&self, id: Uuid) -> (PathBuf, PathBuf) {
        (
            self.dir.join(format!("host-{id}.stdout.log")),
            self.dir.join(format!("host-{id}.log")),
        )
    }

    fn output(&self, id: Uuid) -> String {
        use std::io::{Read, Seek, SeekFrom};
        fn tail(path: &Path) -> std::io::Result<String> {
            let mut file = File::open(path)?;
            let start = file.metadata()?.len().saturating_sub(8192);
            file.seek(SeekFrom::Start(start))?;
            let mut bytes = Vec::new();
            file.take(8192).read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes).replace('\0', "�");
            Ok(if text.is_empty() {
                "(empty)".into()
            } else if start > 0 {
                format!("…{text}")
            } else {
                text
            })
        }
        let (out, err) = self.logs(id);
        let read = |p: &Path| tail(p).unwrap_or_else(|e| format!("Unavailable ({e})"));
        format!(
            "stdout\n{}\n\nstderr\n{}\n\nLogs\n{}\n{}",
            read(&out),
            read(&err),
            out.display(),
            err.display()
        )
    }

    fn retry(&mut self, mut s: Session, reason: String) {
        const LIMIT: u8 = 5;
        self.healthy_since = None;
        if self.attempts >= LIMIT {
            let output = if self.last_output.is_empty() {
                "stdout\n(no output)\n\nstderr\n(no output)"
            } else {
                &self.last_output
            };
            self.state.fatal = Some(format!(
                "{} · {}\n{reason}\n\n{output}",
                s.id.path.display(),
                s.id.drive
            ));
            self.state.retry = None;
            self.state.session = None;
            return;
        }
        self.attempts += 1;
        self.state.retry = Some(self.attempts);
        s.id.process = None;
        s.id.mount_id = Uuid::new_v4();
        let mut pending = Session::new(s.id, s.info);
        pending.reason = Some(format!(
            "{reason} Retrying zd-windows.exe · {}/{LIMIT}",
            self.attempts
        ));
        self.state.session = Some(pending);
        self.retry_at =
            Some(Instant::now() + Duration::from_millis(500 * u64::from(self.attempts)));
    }

    fn sample(&mut self) -> Result<()> {
        let s = self.state.session.as_mut().context("No active session")?;
        let client = os::Client::connect(&s.id.drive)?;
        let candidate = if self.process.is_none() {
            ensure!(s.id.process.is_none(), "Unverified recorded process");
            Some(os::Process::reopen(client.server(), &s.id.exe, None)?)
        } else {
            None
        };
        let p = self
            .process
            .as_ref()
            .or(candidate.as_ref())
            .context("Missing process")?;
        let server = client.server();
        let mapping = os::SessionDrive::capture(&s.id.drive)?;
        let reply = client.exchange(p, "stats", &self.cancel)?;
        let stats: Stats = serde_json::from_str(&reply).context("Invalid managed host reply")?;
        stats.verify(&s.id, server, (p.pid, p.created))?;
        ensure!(
            p.exit()?.is_none()
                && mapping.matches()
                && self.mapping.as_ref().is_none_or(os::SessionDrive::matches),
            "Drive or process changed"
        );
        if let Some(p) = candidate {
            s.id.process = Some((p.pid, p.created));
            self.process = Some(p);
            save(&self.dir, &self.record, &s.id)?;
        }
        self.mapping = Some(mapping);
        if self.apply_settings {
            let mode = self.config.decoder(s.id.uuid);
            if stats.gpu.requested != mode && !stats.gpu.requested.is_empty() {
                let message = format!("gpu-managed {} {} {mode}", s.id.uuid, s.id.mount_id);
                let host = self.process.as_ref().context("Missing process")?;
                let reply =
                    os::Client::connect(&s.id.drive)?.exchange(host, &message, &self.cancel)?;
                ensure!(
                    reply == "updated",
                    "Decoder change rejected. Remount to apply."
                );
            }
            if stats.compression_threads != 0 {
                let n = self.config.threads(s.id.uuid);
                let message = format!("threads-managed {} {} {n}", s.id.uuid, s.id.mount_id);
                let host = self.process.as_ref().context("Missing process")?;
                let reply =
                    os::Client::connect(&s.id.drive)?.exchange(host, &message, &self.cancel)?;
                ensure!(
                    reply == "updated",
                    "Compression setting rejected. Remount to apply."
                );
            }
            self.apply_settings = false;
        }
        s.sample(stats, SystemTime::now());
        if s.verified() {
            self.stopping = false;
        }
        self.state.retry = None;
        // A host that starts successfully and immediately crashes still counts.
        if self
            .healthy_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            >= Duration::from_secs(30)
        {
            self.attempts = 0;
        }
        Ok(())
    }

    fn control(&mut self, stop: bool, exit: bool) -> Result<()> {
        let before = self.sample();
        let s = self.state.session.as_mut().context("No drive")?;
        if let Err(e) = before {
            s.fail(format!("{e:#}"));
            return Ok(());
        }
        let p = self.process.as_ref().context("Missing process")?;
        if stop {
            self.stopping = true;
            ensure!(s.stopping(exit), "Stop already in progress");
            self.publish();
            let s = self.state.session.as_mut().unwrap();
            let reply = os::Client::connect(&s.id.drive).and_then(|client| {
                client.exchange(
                    p,
                    &format!("stop-managed {} {}", s.id.uuid, s.id.mount_id),
                    &self.cancel,
                )
            });
            match reply {
                Ok(reply) => s.reply(&reply),
                Err(e) => s.fail(format!("Stop unconfirmed. {e:#} Refresh status.")),
            }
            self.stopping = s.phase != Phase::Busy;
            self.phase_since = Instant::now();
        } else {
            ensure!(s.can_open(), "Storage error. Inspect details and unmount.");
            let explorer =
                PathBuf::from(std::env::var_os("SystemRoot").context("Windows directory missing")?)
                    .join("explorer.exe");
            let mut cmd = native(&explorer)?;
            ensure!(
                p.exit()?.is_none() && self.mapping.as_ref().is_some_and(os::SessionDrive::matches),
                "Drive no longer available"
            );
            cmd.arg(format!("{}\\", s.id.drive)).spawn()?;
        }
        Ok(())
    }
    fn tick(&mut self) -> Result<()> {
        if let Some(deadline) = self.retry_at {
            if Instant::now() >= deadline {
                self.retry_at = None;
                let session = self.state.session.take().context("Missing retry target")?;
                self.launch(session)?;
                self.publish();
            }
            return Ok(());
        }
        if let Some(p) = &self.process
            && let Some(code) = p.exit()?
        {
            self.finish(code)?;
            self.publish();
            return Ok(());
        }
        let phase = self.state.session.as_ref().unwrap().phase;
        let elapsed = self.phase_since.elapsed();
        if phase == Phase::Draining {
            ensure!(
                elapsed < Duration::from_secs(15),
                "Shutdown timed out. Still watching the original host."
            );
            return Ok(());
        }
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_secs(if self.visible { 1 } else { 3 });
        if let Err(e) = self.sample() {
            self.healthy_since = None;
            if matches!(phase, Phase::Starting | Phase::Waiting) {
                if elapsed >= Duration::from_secs(15) {
                    let s = self.state.session.as_mut().unwrap();
                    s.phase = Phase::Waiting;
                    s.reason = Some(format!(
                        "Status unavailable. {e:#} Refresh status or inspect the known drive with zdrive stats {} --json.",
                        s.id.drive
                    ));
                    if self.process.is_none() {
                        self.state.blocked = true;
                    }
                }
                self.next = Instant::now() + Duration::from_millis(self.backoff);
                self.backoff = (self.backoff * 2).min(2000);
            } else {
                return Err(e);
            }
        }
        self.publish();
        Ok(())
    }
    fn finish(&mut self, code: u32) -> Result<()> {
        let s = self.state.session.take().unwrap();
        self.process = None;
        self.mapping = None;
        self.state.generation += 1;
        let closure = s.closed(code, os::free_drive(&s.id.drive).is_ok());
        match closure {
            Closure::Exit => self.state.done = true,
            Closure::Offline => {
                self.state.notice = Some("Drive closed. The container remains on disk.".into())
            }
            Closure::Reassigned => {
                self.state.error = Some(
                    "Host exited but the drive letter is occupied. Do not use its new mapping."
                        .into(),
                )
            }
            Closure::Failed => {
                self.last_output = self.output(s.id.mount_id);
                let reason =
                    format!("zd-windows.exe exited unexpectedly (code {code}, 0x{code:08X}).");
                // An abrupt exit can leave both output streams empty. Record the
                // observed status before retry replaces the mount ID and journal.
                let path = self.dir.join(format!("host-{}.exit.log", s.id.mount_id));
                if let Ok(mut file) = File::create_new(path) {
                    let _ = writeln!(file, "{} {} {reason}", s.id.drive, s.id.uuid);
                }
                if !self.stopping {
                    if let Err(err) = fs::remove_file(&self.record) {
                        self.state.blocked = true;
                        self.state.error =
                            Some(format!("{reason} Could not retire session record. {err}"));
                        return Ok(());
                    }
                    self.retry(s, reason);
                    return Ok(());
                }
                self.state.error = Some(format!(
                    "{reason} Clean shutdown unverified. Check a copy before reuse. {}",
                    self.last_output
                ));
            }
        }
        self.state.retry = None;
        self.healthy_since = None;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let shrink = matches!(closure, Closure::Exit | Closure::Offline)
            && self
                .config
                .shrink_for(s.id.uuid, &s.id.path)
                .is_some_and(|entry| entry.after_unmount || entry.due(now));
        if self.state.selected.is_none()
            && let Some(mut info) = s.info
        {
            info.clean = matches!(closure, Closure::Exit | Closure::Offline);
            self.state.selected = Some(Volume {
                path: s.id.path.clone(),
                info,
            });
        } else if self.state.selected.is_none() {
            self.state.notice = Some(format!(
                "Inspect the closed volume before recovery. {}",
                s.id.path.display()
            ));
        }
        if let Err(e) = fs::remove_file(&self.record) {
            self.state.done = false;
            self.state.blocked = true;
            return Err(e.into());
        }
        if shrink {
            let exit = std::mem::take(&mut self.state.done);
            // A different closed file may be selected alongside the active mount.
            // Bind the job to the session that actually exited, never that selection.
            if self.state.operation.is_some() {
                self.pending_shrink = Some((s.id.path, s.id.uuid, exit));
                return Ok(());
            }
            self.state.notice = None;
            self.state.shrink_progress = None;
            self.start_offline(Request::Shrink, Some((s.id.path, s.id.uuid)))?;
            self.exit_after_shrink = exit;
        }
        Ok(())
    }
}
