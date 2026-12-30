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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configuration {
    pub gpu_enabled: bool,
    pub gpu_overrides: std::collections::BTreeMap<Uuid, bool>,
    pub start_with_windows: bool,
    pub appearance: Preferences,
    pub auto_mount: Vec<AutoMount>,
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            gpu_enabled: false,
            gpu_overrides: Default::default(),
            start_with_windows: true,
            appearance: Preferences::default(),
            auto_mount: vec![],
        }
    }
}
impl Configuration {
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
            (60..=100).contains(&self.appearance.opacity),
            "Invalid appearance opacity"
        );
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
        let config: Self = toml::from_str(&bytes)
            .map_err(|e| anyhow::anyhow!("Invalid config.toml. {}", e.message()))?;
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
        let mut add = |dir: PathBuf, entry: Option<AutoMount>| -> Result<()> {
            let controller = Controller::with_paths(
                dir,
                exe.with_file_name("zd-windows.exe"),
                exe.with_file_name("zdrive.exe"),
            )?;
            let state = controller.initial()?;
            controller.send(state.generation, Request::Decoder(config.clone()));
            slots.push(Self {
                controller,
                state,
                entry,
            });
            Ok(())
        };
        add(base.clone(), None)?;
        for entry in &config.auto_mount {
            add(
                base.join(format!("managed-{}", entry.uuid)),
                Some(entry.clone()),
            )?;
        }
        // An auto-mount may have been disabled while its host was still running.
        let record = format!("session-{}.json", os::session_number()?);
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
                add(path, None)?
            }
        }
        Ok(slots)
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
        c.auto_mount.push(a);
        assert!(c.save(&path).is_err());
        fs::write(&path, "[broken").unwrap();
        assert!(Configuration::load(&path).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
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
