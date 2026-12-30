//! Durable desktop configuration is independent of the short-lived session journals.
use crate::{Controller, Preferences, Request, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
};
use uuid::Uuid;
use zd_platform as os;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoMount {
    pub path: PathBuf,
    pub drive: String,
    pub uuid: Uuid,
}

pub const SHRINK_MIN_MINUTES: u32 = 30;
pub const SHRINK_MAX_MINUTES: u32 = 30 * 24 * 60;

/// A policy belongs to one container, regardless of its current drive letter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShrinkSchedule {
    pub path: PathBuf,
    pub uuid: Uuid,
    pub after_unmount: bool,
    pub interval_minutes: Option<u32>,
    /// UTC seconds since the epoch. Failed or skipped runs never advance this.
    pub last_shrink: Option<u64>,
    pub enabled_at: u64,
}
impl ShrinkSchedule {
    pub fn new(uuid: Uuid, path: &Path, now: u64) -> Self {
        Self {
            path: path.to_owned(),
            uuid,
            after_unmount: false,
            interval_minutes: None,
            last_shrink: None,
            enabled_at: now,
        }
    }
    pub fn matches(&self, uuid: Uuid, path: &Path) -> bool {
        self.uuid == uuid && same_path(&self.path, path)
    }
    pub fn due(&self, now: u64) -> bool {
        self.interval_minutes.is_some_and(|minutes| {
            let start = self.enabled_at.max(self.last_shrink.unwrap_or_default());
            now.saturating_sub(start) >= u64::from(minutes) * 60
        })
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    a == b || a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configuration {
    pub volumes: Vec<crate::VolumeRef>,
    pub compression_threads: u8,
    pub thread_overrides: std::collections::BTreeMap<Uuid, u8>,
    pub gpu_enabled: bool,
    pub gpu_overrides: std::collections::BTreeMap<Uuid, bool>,
    pub start_with_windows: bool,
    pub appearance: Preferences,
    pub auto_mount: Vec<AutoMount>,
    pub shrink: Vec<ShrinkSchedule>,
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            volumes: Vec::new(),
            compression_threads: 0,
            thread_overrides: Default::default(),
            gpu_enabled: false,
            gpu_overrides: Default::default(),
            start_with_windows: true,
            appearance: Preferences::default(),
            auto_mount: vec![],
            shrink: vec![],
        }
    }
}
impl Configuration {
    pub fn remove_volume(&mut self, target: &crate::VolumeRef) {
        self.volumes
            .retain(|v| v.uuid != target.uuid || !same_path(&v.path, &target.path));
        self.auto_mount
            .retain(|a| a.uuid != target.uuid || !same_path(&a.path, &target.path));
        self.shrink
            .retain(|s| !s.matches(target.uuid, &target.path));
        if !self.auto_mount.iter().any(|a| a.uuid == target.uuid)
            && !self.shrink.iter().any(|s| s.uuid == target.uuid)
        {
            self.gpu_overrides.remove(&target.uuid);
            self.thread_overrides.remove(&target.uuid);
        }
    }

    pub fn shrink_for(&self, uuid: Uuid, path: &Path) -> Option<&ShrinkSchedule> {
        self.shrink.iter().find(|s| s.matches(uuid, path))
    }
    pub fn mark_shrunk(&mut self, uuid: Uuid, path: &Path, now: u64) -> bool {
        if let Some(item) = self.shrink.iter_mut().find(|s| s.matches(uuid, path)) {
            item.last_shrink = Some(now);
            true
        } else {
            false
        }
    }
    pub fn update_shrink(&mut self, item: ShrinkSchedule) {
        self.shrink
            .retain(|s| s.uuid != item.uuid && !same_path(&s.path, &item.path));
        if item.after_unmount || item.interval_minutes.is_some() {
            self.shrink.push(item);
        }
    }
    pub fn threads(&self, id: Uuid) -> u8 {
        self.thread_overrides
            .get(&id)
            .copied()
            .unwrap_or(self.compression_threads)
    }
    pub fn decoder(&self, id: Uuid) -> &'static str {
        if self
            .gpu_overrides
            .get(&id)
            .copied()
            .unwrap_or(self.gpu_enabled)
        {
            "auto"
        } else {
            "off"
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.compression_threads <= 32
                && self
                    .thread_overrides
                    .iter()
                    .all(|(id, n)| !id.is_nil() && *n <= 32),
            "Compression threads must be automatic or 1 through 32."
        );
        ensure!(
            (60..=100).contains(&self.appearance.opacity),
            "Invalid appearance opacity"
        );
        for (i, item) in self.volumes.iter().enumerate() {
            ensure!(
                item.path.is_absolute()
                    && !item.uuid.is_nil()
                    && !self.volumes[..i]
                        .iter()
                        .any(|v| v.uuid == item.uuid || same_path(&item.path, &v.path)),
                "Each volume needs a unique identifier and absolute path."
            );
        }
        for (i, item) in self.shrink.iter().enumerate() {
            ensure!(
                item.path.is_absolute()
                    && !item.uuid.is_nil()
                    && item
                        .path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("zdrive")),
                "A shrink schedule needs an absolute container path and volume UUID."
            );
            ensure!(
                item.after_unmount || item.interval_minutes.is_some(),
                "Choose a shrink interval or shrink after unmount."
            );
            if let Some(minutes) = item.interval_minutes {
                ensure!(
                    (SHRINK_MIN_MINUTES..=SHRINK_MAX_MINUTES).contains(&minutes),
                    "Shrink intervals must be between 30 minutes and 30 days."
                );
            }
            ensure!(
                !self.shrink[..i]
                    .iter()
                    .any(|other| { other.uuid == item.uuid || same_path(&other.path, &item.path) }),
                "Choose only one shrink schedule per volume."
            );
        }
        for (i, item) in self.auto_mount.iter().enumerate() {
            ensure!(
                item.path.is_absolute()
                    && !item.uuid.is_nil()
                    && os::drive(&item.drive)? == item.drive,
                "An auto-mount entry needs an absolute path, volume UUID and uppercase drive letter."
            );
            ensure!(
                !self.auto_mount[..i]
                    .iter()
                    .any(|other| other.drive == item.drive
                        || other.uuid == item.uuid
                        || other
                            .path
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&item.path.to_string_lossy())),
                "Each auto-mount needs a different volume and drive letter."
            );
        }
        Ok(())
    }
    fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            let value = Self::default();
            value.save(path)?;
            return Ok(value);
        }
        let bytes = fs::read_to_string(os::plain_path(path)?)?;
        let mut config: Self = toml::from_str(&bytes)
            .map_err(|e| anyhow::anyhow!("Invalid config.toml. {}", e.message()))?;
        for entry in &mut config.auto_mount {
            entry.drive = os::drive(&entry.drive)?;
        }
        config.validate()?;
        Ok(config)
    }
    fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        os::plain_path(path)?;
        let temp = path.with_file_name(format!("config-{}.tmp", Uuid::new_v4()));
        let mut file = File::create_new(&temp)?;
        file.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        os::publish_record(&temp, path)
    }
}

const NAME: &str = "ZstdDrive";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
trait StartEntry {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, value: Option<&str>) -> Result<()>;
}
impl StartEntry for windows_registry::Key {
    fn get(&self) -> Result<Option<String>> {
        match self.get_string(NAME) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code().0 as u32 == 0x80070002 => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, value: Option<&str>) -> Result<()> {
        if let Some(command) = value {
            self.set_string(NAME, command)?
        } else {
            self.remove_value(NAME)?
        }
        Ok(())
    }
}
fn reconcile(key: &impl StartEntry, exe: &Path, enabled: bool) -> Result<()> {
    let path = exe.to_str().context("Invalid executable path")?;
    ensure!(
        exe.is_absolute() && !path.contains('"'),
        "Invalid executable path"
    );
    let expected = enabled.then(|| format!("\"{path}\" --startup"));
    if key.get()? != expected {
        key.set(expected.as_deref())?
    }
    ensure!(
        key.get()? == expected,
        "Windows startup preference could not be verified."
    );
    Ok(())
}
fn register(isolated: bool, exe: &Path, on: bool) -> Result<()> {
    if !isolated {
        reconcile(&windows_registry::CURRENT_USER.create(RUN)?, exe, on)
            .context("Check the ZstdDrive entry under Windows startup apps.")?;
    }
    Ok(())
}

pub struct Settings {
    pub value: Configuration,
    pub error: Option<String>,
    pub pending: usize,
    tx: Sender<Configuration>,
    rx: Receiver<Result<()>>,
}
impl Settings {
    pub fn load(isolated: bool, exe: PathBuf) -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("USERPROFILE").context("Missing USERPROFILE")?);
        ensure!(home.is_absolute(), "Invalid profile directory");
        if isolated {
            ensure!(
                std::env::var_os("LOCALAPPDATA").as_deref() == Some(home.as_os_str()),
                "Isolated testing requires a disposable profile."
            )
        }
        let dir = home.join(".zdrive");
        let file = dir.join("config.toml");
        let loaded = (|| -> Result<Configuration> {
            // Respect an existing, user-managed directory. Create new directories with a private ACL.
            let path = os::plain_path(&dir)?;
            if !path.try_exists()? {
                os::private_dir(&path)?
            }
            Configuration::load(&file)
        })();
        let writable = loaded.is_ok();
        let (value, error) = match loaded {
            Ok(value) => {
                let err = register(isolated, &exe, value.start_with_windows)
                    .err()
                    .map(|e| format!("{e:#}"));
                (value, err)
            }
            Err(e) => (
                Configuration {
                    start_with_windows: false,
                    ..Default::default()
                },
                Some(format!(
                    "Configuration unchanged. Correct .zdrive/config.toml and restart. {e:#}"
                )),
            ),
        };
        let (tx, requests) = mpsc::channel::<Configuration>();
        let (replies, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("zdrive-settings".into())
            .spawn(move || {
                while let Ok(mut next) = requests.recv() {
                    let mut count = 1;
                    for recent in requests.try_iter() {
                        next = recent;
                        count += 1
                    }
                    let result = (|| {
                        ensure!(
                            writable,
                            "Correct the existing config.toml and restart before saving changes."
                        );
                        next.save(&file)?;
                        register(isolated, &exe, next.start_with_windows)
                    })();
                    for _ in 1..count {
                        let _ = replies.send(Ok(()));
                    }
                    if replies.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            value,
            error,
            pending: 0,
            tx,
            rx,
        })
    }
    pub fn save(&mut self, next: Configuration) -> Result<()> {
        next.validate()?;
        self.tx.send(next.clone())?;
        self.value = next;
        self.pending += 1;
        Ok(())
    }
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for reply in self.rx.try_iter() {
            changed = true;
            self.pending -= 1;
            self.error = reply
                .err()
                .map(|e| format!("Settings update failed. {e:#}"));
        }
        changed
    }
}

/// Each slot owns exactly one controller and its own per-session journal.
/// Only journals in the private application directory can be reconciled.
pub struct Slot {
    pub controller: Controller,
    pub state: Snapshot,
    pub entry: Option<AutoMount>,
}
impl Slot {
    pub fn poll(&mut self) -> bool {
        if let Some(next) = self.controller.latest() {
            self.state = next;
            true
        } else {
            false
        }
    }
    pub fn ready(&self) -> bool {
        self.state.operation.is_none()
    }
    pub fn start(exe: &Path, config: &Configuration) -> Result<Vec<Self>> {
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
            .join("50LAB ZDrive");
        os::private_dir(&base)?;
        let mut slots = vec![];
        let slot = |dir: PathBuf, entry: Option<AutoMount>| -> Result<Self> {
            let controller = Controller::with_paths(
                dir,
                exe.with_file_name("zd-windows.exe"),
                exe.with_file_name("zdrive.exe"),
            )?;
            let state = controller.initial()?;
            controller.send(state.generation, Request::Decoder(config.clone()));
            Ok(Self {
                controller,
                state,
                entry,
            })
        };
        slots.push(slot(base.clone(), None)?);
        for entry in &config.auto_mount {
            slots.push(slot(
                base.join(format!("managed-{}", entry.uuid)),
                Some(entry.clone()),
            )?);
        }
        // An auto-mount may have been disabled while its host was still running.
        let record = format!("session-{}.json", os::session_number()?);
        let mut managed = std::collections::HashSet::new();
        for item in fs::read_dir(&base)? {
            let item = item?;
            let name = item.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("managed-"))
                .and_then(|s| s.parse::<Uuid>().ok())
            else {
                continue;
            };
            if config.auto_mount.iter().any(|v| v.uuid == id) {
                continue;
            }
            let path = os::plain_path(&item.path())?;
            if path.join(&record).try_exists()? {
                slots.push(slot(path, None)?);
                managed.insert(id);
            }
        }
        // Remembered and scheduled volumes do not imply permission to auto-mount.
        // Let a journal or an explicit auto-mount own a matching slot instead.
        let mut offline = config.volumes.clone();
        offline.extend(config.shrink.iter().map(|s| crate::VolumeRef {
            uuid: s.uuid,
            path: s.path.clone(),
        }));
        for item in &offline {
            if managed.contains(&item.uuid)
                || config
                    .auto_mount
                    .iter()
                    .any(|a| a.uuid == item.uuid || same_path(&a.path, &item.path))
                || slots.iter().any(|s| {
                    s.state.session.as_ref().is_some_and(|s| {
                        s.id.uuid == item.uuid || same_path(&s.id.path, &item.path)
                    })
                })
            {
                continue;
            }
            managed.insert(item.uuid);
            let mut scheduled = slot(base.join(format!("managed-{}", item.uuid)), None)?;
            if !scheduled.state.blocked
                && scheduled.state.session.is_none()
                && scheduled.state.missing.is_none()
            {
                scheduled.controller.send(
                    scheduled.state.generation,
                    Request::InspectScheduled(item.path.clone(), item.uuid),
                );
                scheduled.state.operation = Some("Checking saved volume…".into());
            }
            slots.push(scheduled);
        }
        Ok(slots)
    }
    pub fn empty(config: &Configuration) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
            .join("50LAB ZDrive")
            .join(format!("managed-{}", Uuid::new_v4()));
        let controller = Controller::with_paths(
            dir,
            exe.with_file_name("zd-windows.exe"),
            exe.with_file_name("zdrive.exe"),
        )?;
        let state = controller.initial()?;
        controller.send(state.generation, Request::Decoder(config.clone()));
        Ok(Self {
            controller,
            state,
            entry: None,
        })
    }
    pub fn auto_start(slots: &mut [Slot]) {
        let blocked = slots.iter().any(|v| v.state.blocked);
        let active: Vec<_> = slots
            .iter()
            .filter_map(|slot| slot.state.session.as_ref().map(|s| s.id.clone()))
            .collect();
        for slot in slots {
            let Some(v) = slot.entry.clone() else {
                continue;
            };
            if slot.state.session.is_some()
                || slot.state.missing.is_some()
                || blocked
                || active
                    .iter()
                    .any(|s| s.uuid == v.uuid || s.path == v.path || s.drive == v.drive)
            {
                continue;
            }
            slot.state.letter = v.drive.clone();
            slot.controller
                .send(slot.state.generation, Request::Auto(v));
            slot.state.operation = Some("Verifying auto-mount…".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    #[derive(Default)]
    struct FakeKey(RefCell<Option<String>>);
    impl StartEntry for FakeKey {
        fn get(&self) -> Result<Option<String>> {
            Ok(self.0.borrow().clone())
        }
        fn set(&self, v: Option<&str>) -> Result<()> {
            *self.0.borrow_mut() = v.map(str::to_owned);
            Ok(())
        }
    }
    #[test]
    fn startup_rechecked_and_respects_opt_out() {
        let key = FakeKey::default();
        let exe = Path::new(r"C:\Program Files\ZstdDrive.exe");
        for old in [None, Some("stale".to_string())] {
            *key.0.borrow_mut() = old;
            reconcile(&key, exe, true).unwrap();
            assert_eq!(
                key.get().unwrap().unwrap(),
                r#""C:\Program Files\ZstdDrive.exe" --startup"#
            );
        }
        reconcile(&key, exe, false).unwrap();
        reconcile(&key, exe, false).unwrap();
        assert!(key.get().unwrap().is_none());
    }
    #[test]
    fn config_round_trip_refuses_duplicates_and_preserves_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut c = Configuration::load(&path).unwrap();
        assert!(c.start_with_windows);
        let a = AutoMount {
            drive: "Y:".into(),
            path: dir.path().join("é scratch.zdrive"),
            uuid: Uuid::new_v4(),
        };
        c.auto_mount.push(a.clone());
        c.start_with_windows = false;
        c.save(&path).unwrap();
        assert_eq!(Configuration::load(&path).unwrap(), c);
        let saved = fs::read_to_string(&path).unwrap();
        for alias in ["y", "y:", "Y:/"] {
            fs::write(&path, saved.replace("Y:", alias)).unwrap();
            assert_eq!(Configuration::load(&path).unwrap(), c);
        }
        c.auto_mount.push(a);
        assert!(c.save(&path).is_err());
        fs::write(&path, "[broken").unwrap();
        assert!(Configuration::load(&path).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
    }

    #[test]
    fn interval_limits_and_success_survive_restart_without_auto_mount() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let path = dir.path().join("projects.zdrive");
        let uuid = Uuid::new_v4();
        let mut c: Configuration = toml::from_str("start_with_windows = false").unwrap();
        assert!(c.shrink.is_empty());
        let mut s = ShrinkSchedule::new(uuid, &path, 10);
        s.after_unmount = true;
        assert!(!s.due(u64::MAX));
        for min in [0, 29, 43_201] {
            s.interval_minutes = Some(min);
            c.update_shrink(s.clone());
            assert!(c.validate().is_err());
        }
        for min in [30, 43_200] {
            s.interval_minutes = Some(min);
            c.update_shrink(s.clone());
            c.validate().unwrap();
            assert!(!s.due(9 + u64::from(min) * 60));
            assert!(s.due(10 + u64::from(min) * 60));
        }
        assert!(!c.mark_shrunk(Uuid::new_v4(), &path, 300));
        assert!(!c.mark_shrunk(uuid, &path.with_file_name("other.zdrive"), 300));
        assert!(c.mark_shrunk(uuid, &path, 300));
        c.save(&file).unwrap();
        let mut restored = Configuration::load(&file).unwrap();
        assert!(restored.auto_mount.is_empty());
        assert_eq!(restored, c);
        assert!(
            !restored
                .shrink_for(uuid, &path)
                .unwrap()
                .due(10 + 43_200 * 60)
        );
        restored.shrink.push(s.clone());
        assert!(restored.validate().is_err());
        s.interval_minutes = None;
        s.after_unmount = false;
        restored.update_shrink(s);
        assert!(restored.shrink.is_empty());
    }
}
#[test]
fn gpu_override() {
    let mut settings = Configuration::default();
    let a = Uuid::new_v4();
    assert_eq!(settings.decoder(a), "off");
    settings.gpu_enabled = true;
    settings.gpu_overrides.insert(a, false);
    let loaded: Configuration = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
    assert_eq!(loaded.decoder(a), "off");
    assert_eq!(loaded.decoder(Uuid::new_v4()), "auto");
}

#[test]
fn threads_and_saved_volumes_round_trip() {
    let mut c: Configuration = toml::from_str("gpu_enabled = true").unwrap();
    let id = Uuid::new_v4();
    let item = crate::VolumeRef {
        uuid: id,
        path: std::env::temp_dir().join("volume.zdrive"),
    };
    assert_eq!(c.threads(id), 0);
    c.compression_threads = 6;
    c.thread_overrides.insert(id, 0);
    c.volumes.push(item.clone());
    let mut c: Configuration = toml::from_str(&toml::to_string(&c).unwrap()).unwrap();
    c.validate().unwrap();
    assert_eq!(c.threads(id), 0);
    assert_eq!(c.threads(Uuid::new_v4()), 6);
    c.thread_overrides.insert(id, 33);
    assert!(c.validate().is_err());
    c.remove_volume(&item);
    assert_eq!(c.threads(id), 6);
    assert!(c.volumes.is_empty());
    c.compression_threads = 33;
    assert!(c.validate().is_err());
}
