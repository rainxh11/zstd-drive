use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::SystemTime};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub opacity: u8,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            opacity: 78,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }
}
impl Preferences {
    pub fn load(bytes: &[u8]) -> Self {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|v| (60..=100).contains(&v.opacity))
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Metadata {
    #[serde(default)]
    pub windows_metadata: bool,
    pub uuid: Uuid,
    pub quota: u64,
    pub chunk: u64,
    pub level: u8,
    pub clean: bool,
}
impl Metadata {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.uuid.is_nil()
                && self.quota > 0
                && [16384, 65536, 131072, 262144].contains(&self.chunk)
                && (1..=9).contains(&self.level),
            "invalid volume metadata"
        );
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct Volume {
    pub path: PathBuf,
    pub info: Metadata,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Report {
    pub nodes: u64,
    pub chunks: u64,
    pub logical: u64,
    pub orphans: u64,
    pub full: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default)]
    pub mount_manager: bool,
    pub schema: u8,
    pub path: PathBuf,
    pub uuid: Uuid,
    pub drive: String,
    pub mount_id: Uuid,
    pub exe: PathBuf,
    pub process: Option<(u32, u64)>,
}
impl Record {
    pub fn validate(&self) -> Result<()> {
        let d = self.drive.as_bytes();
        ensure!(
            self.schema == 1
                && self.path.is_absolute()
                && self.exe.is_absolute()
                && !self.uuid.is_nil()
                && !self.mount_id.is_nil()
                && d.len() == 2
                && d[0].is_ascii_uppercase()
                && d[1] == b':'
                && self.process.is_none_or(|(id, c)| id > 0 && c > 0),
            "invalid saved session"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct Stats {
    #[serde(default)]
    pub mount_manager: bool,
    #[serde(default)]
    pub windows_metadata: bool,
    #[serde(default)]
    pub compression_threads: usize,
    #[serde(default)]
    pub read_bytes: u64,
    #[serde(default)]
    pub write_bytes: u64,
    #[serde(default)]
    pub gpu: Decoder,
    pub uuid: Uuid,
    pub managed_protocol: u8,
    pub mount_id: Uuid,
    pub drive: String,
    pub mapping_matches: bool,
    pub pid: u32,
    pub quota: u64,
    pub logical: u64,
    pub main: u64,
    pub allocated: u64,
    pub host_free: u64,
    pub available: u64,
    pub handles: u64,
    pub latched: bool,
    pub raw: bool,
}
impl Stats {
    pub fn verify(&self, id: &Record, server: u32, original: (u32, u64)) -> Result<()> {
        ensure!(
            self.managed_protocol == 1
                && self.mount_manager == id.mount_manager
                && self.mount_id == id.mount_id
                && self.drive == id.drive
                && self.uuid == id.uuid,
            "host identity or protocol changed"
        );
        ensure!(
            self.pid == server && server == original.0 && id.process.is_none_or(|p| p == original),
            "host process changed"
        );
        ensure!(self.mapping_matches, "drive mapping changed");
        ensure!(
            self.quota > 0
                && self.logical <= self.quota
                && self.available <= self.quota - self.logical,
            "invalid quota or write budget"
        );
        Ok(())
    }
    pub fn space_warning(&self) -> Option<&'static str> {
        if self.available > 0 {
            None
        } else if self.logical >= self.quota {
            Some("Quota exhausted. Remove scratch files to make room.")
        } else {
            Some("No writable space. Free host disk space outside the drive.")
        }
    }
}
pub fn compression(info: Option<&Metadata>, raw: bool) -> Option<String> {
    if raw {
        Some("Raw for new writes".into())
    } else {
        info.map(|v| format!("Zstd · Level {}", v.level))
    }
}
pub fn bytes(n: u64) -> String {
    for (unit, scale, digits) in [("GiB", 1 << 30, 2), ("MiB", 1 << 20, 1), ("KiB", 1024, 1)] {
        if n >= scale {
            return format!("{:.*} {unit}", digits, n as f64 / scale as f64);
        }
    }
    format!("{n} B")
}
pub fn meter(used: u64, quota: u64) -> Option<(String, f32)> {
    if quota == 0 {
        return None;
    }
    let n = used.min(quota);
    let tenths = u128::from(n) * 1000 / u128::from(quota);
    let ratio = if n == quota {
        1.
    } else {
        (n as f32 / quota as f32).min(1.0_f32.next_down())
    };
    Some((format!("{}.{:01}%", tenths / 10, tenths % 10), ratio))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Waiting,
    Mounted,
    Busy,
    Stopping,
    Draining,
    Stale,
}
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Decoder {
    pub requested: String,
    pub active: String,
    pub reason: String,
    pub batches: u64,
}
#[derive(Clone, Debug, Default)]
pub struct History {
    pub points: std::collections::VecDeque<Speed>,
    previous: Option<(std::time::Instant, u64, u64)>,
}
#[derive(Clone, Copy, Debug)]
pub struct Speed {
    pub at: std::time::Instant,
    pub read: u64,
    pub write: u64,
}
impl History {
    pub fn record(&mut self, at: std::time::Instant, read: u64, write: u64) {
        if let Some((last, r, w)) = self.previous {
            let dt = at.saturating_duration_since(last).as_secs_f64();
            if dt < 0.5 {
                return;
            }
            self.points
                .retain(|p| at.saturating_duration_since(p.at).as_secs() < 3600);
            if dt <= 15. && read >= r && write >= w {
                self.points.push_back(Speed {
                    at,
                    read: ((read - r) as f64 / dt).round() as u64,
                    write: ((write - w) as f64 / dt).round() as u64,
                });
            }
        }
        self.previous = Some((at, read, write));
    }
    pub fn rates(&self) -> (String, String) {
        if let Some(p) = self
            .points
            .back()
            .filter(|p| p.at.elapsed().as_secs() <= 15)
        {
            (
                format!("{}/s", bytes(p.read)),
                format!("{}/s", bytes(p.write)),
            )
        } else {
            ("—".into(), "—".into())
        }
    }
}
#[derive(Clone, Debug)]
pub struct Session {
    pub history: History,
    pub id: Record,
    pub info: Option<Metadata>,
    pub phase: Phase,
    pub stats: Option<Stats>,
    pub sampled: Option<SystemTime>,
    pub exit_requested: bool,
    pub reason: Option<String>,
}
impl Session {
    pub fn new(id: Record, info: Option<Metadata>) -> Self {
        Self {
            id,
            info,
            phase: Phase::Starting,
            history: History::default(),
            stats: None,
            sampled: None,
            exit_requested: false,
            reason: None,
        }
    }
    pub fn verified(&self) -> bool {
        matches!(self.phase, Phase::Mounted | Phase::Busy) && self.stats.is_some()
    }
    pub fn can_open(&self) -> bool {
        self.verified() && self.stats.as_ref().is_some_and(|s| !s.latched)
    }
    pub fn status(&self) -> &'static str {
        use Phase::*;
        match self.phase {
            Starting => "Mounting",
            Waiting => "Still waiting for host",
            Stopping | Draining => "Unmounting",
            Stale => "Status unavailable",
            _ if self.stats.as_ref().is_some_and(|s| s.latched) => "Storage error",
            Busy => "Drive in use",
            Mounted if self.stats.as_ref().is_some_and(|s| s.available == 0) => "No writable space",
            Mounted => "Mounted",
        }
    }
    pub fn fail(&mut self, reason: String) {
        self.phase = Phase::Stale;
        self.reason = Some(reason);
        self.exit_requested = false;
    }
    pub fn sample(&mut self, stats: Stats, when: SystemTime) {
        if matches!(self.phase, Phase::Stopping | Phase::Draining) {
            return;
        }
        if self.phase != Phase::Busy {
            self.phase = Phase::Mounted;
            self.reason = None
        }
        self.history.record(
            std::time::Instant::now(),
            stats.read_bytes,
            stats.write_bytes,
        );
        self.sampled = Some(when);
        self.stats = Some(stats);
    }
    pub fn stopping(&mut self, exit: bool) -> bool {
        if !self.verified() {
            return false;
        }
        self.exit_requested = exit;
        self.phase = Phase::Stopping;
        self.reason = None;
        true
    }
    pub fn reply(&mut self, result: &str) {
        if self.phase != Phase::Stopping {
            return;
        }
        match result {
            "draining" => self.phase = Phase::Draining,
            s if s.starts_with("busy:") => {
                self.phase = Phase::Busy;
                self.exit_requested = false;
                self.reason = Some(format!(
                    "{} is still in use. Close open files and retry. {s}",
                    self.id.drive
                ))
            }
            "managed identity mismatch" | "drive mapping changed" | "host error" => {
                self.fail(result.into())
            }
            _ => self.fail("Stop unconfirmed. Refresh status before retrying.".into()),
        }
    }
    pub fn closed(&self, code: u32, free: bool) -> Closure {
        if code != 0 || self.sampled.is_none() {
            Closure::Failed
        } else if !free {
            Closure::Reassigned
        } else if self.phase == Phase::Draining && self.exit_requested {
            Closure::Exit
        } else {
            Closure::Offline
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Closure {
    Failed,
    Reassigned,
    Exit,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Show,
    OpenContainer,
    New,
    Recovery,
    Settings,
    ChooseDrive,
    Mount,
    Check,
    Shrink,
    Remove,
    Export,
    Inspect,
    OpenDrive,
    Stop,
    Exit,
    Refresh,
    Details,
    Progress,
    Forget,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub action: Action,
    pub label: String,
    pub disabled: Option<&'static str>,
    pub divider: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeRef {
    pub path: PathBuf,
    pub uuid: Uuid,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub retry: Option<u8>,
    pub fatal: Option<String>,
    pub selected: Option<Volume>,
    pub missing: Option<VolumeRef>,
    pub removed: Option<VolumeRef>,
    pub session: Option<Session>,
    pub operation: Option<String>,
    pub shrink_progress: Option<u8>,
    pub last_shrink: Option<(Uuid, PathBuf, u64)>,
    pub report: Option<Report>,
    pub manifest: Option<PathBuf>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub prefs: Preferences,
    pub blocked: bool,
    pub done: bool,
    pub generation: u64,
    pub letter: String,
    pub runtime_issue: Option<String>,
}
impl Snapshot {
    pub fn failing(&self) -> bool {
        self.retry.is_some()
            || self.fatal.is_some()
            || self.blocked
            || self.error.is_some()
            || self.session.as_ref().is_some_and(|s| {
                matches!(s.phase, Phase::Waiting | Phase::Stale)
                    || s.stats.as_ref().is_some_and(|v| v.latched)
            })
    }

    pub fn volume_path(&self) -> Option<&std::path::Path> {
        self.session
            .as_ref()
            .map(|s| s.id.path.as_path())
            .or_else(|| self.selected.as_ref().map(|v| v.path.as_path()))
            .or_else(|| self.missing.as_ref().map(|v| v.path.as_path()))
    }

    pub fn removal_target(&self) -> Option<VolumeRef> {
        self.missing.clone().or_else(|| {
            self.selected.as_ref().map(|v| VolumeRef {
                path: v.path.clone(),
                uuid: v.info.uuid,
            })
        })
    }

    pub fn reason(&self, a: Action) -> Option<&'static str> {
        use Action::*;
        let live = self.session.as_ref();
        if matches!(a, Show | Settings | Details | Progress) {
            return None;
        }
        if a == Refresh {
            return live
                .filter(|s| matches!(s.phase, Phase::Stopping | Phase::Draining))
                .map(|_| "Waiting for the drive to close.");
        }
        if self.operation.is_some() {
            return Some("Wait for the current operation to finish.");
        }
        if a == Remove {
            if self.blocked || live.is_some() {
                return Some("Unmount the volume before removing it.");
            }
            if self.missing.is_none() && self.selected.is_none() {
                return Some("Choose a volume first.");
            }
        }
        if a == Forget {
            return (!self.blocked || live.as_ref().is_some_and(|s| s.verified()))
                .then_some("No unresolved record.");
        }
        if a == Exit && live.is_none() {
            return None;
        }
        if self.blocked && matches!(a, Mount | Stop | OpenDrive | Exit) {
            return Some("Resolve the saved session first.");
        }
        if live.is_some_and(|s| !s.verified()) {
            return Some("Wait for verified host status.");
        }
        if matches!(a, OpenDrive | Stop) && live.is_none() {
            return Some("No owned drive.");
        }
        if a == OpenDrive && !live.is_some_and(Session::can_open) {
            return Some("Check the storage error first.");
        }
        if a == Shrink {
            if live.is_some() || self.blocked {
                return Some("Unmount the volume before shrinking it.");
            }
            if self.selected.as_ref().is_some_and(|v| !v.info.clean) {
                return Some("A clean unmount is required before shrinking.");
            }
        }
        if a == Mount && live.is_some() {
            return Some("Unmount the active drive first.");
        }
        if a == Mount && self.runtime_issue.is_some() {
            return Some("Check the bundled driver and mount host.");
        }
        if matches!(
            a,
            ChooseDrive | Mount | Check | Shrink | Export | Inspect | Recovery
        ) && self.selected.is_none()
        {
            return Some("Open a closed container first.");
        }
        None
    }
    pub fn menu(&self) -> Vec<Row> {
        use Action::*;
        let mut rows = vec![];
        let mut push = |action, label: String| {
            rows.push(Row {
                action,
                label,
                disabled: self.reason(action),
                divider: matches!(action, New | Exit),
            })
        };
        push(Show, "Show ZstdDrive".into());
        if self.operation.is_some()
            || self.session.as_ref().is_some_and(|s| {
                matches!(s.phase, Phase::Starting | Phase::Stopping | Phase::Draining)
            })
        {
            push(Progress, "View progress".into());
        } else if self.blocked || self.session.as_ref().is_some_and(|s| !s.verified()) {
            push(Refresh, "Refresh status".into());
            push(Details, "View details".into());
        } else if let Some(s) = &self.session {
            if s.can_open() {
                push(OpenDrive, format!("Open {} in Explorer", s.id.drive))
            }
            if !s.can_open() || s.stats.as_ref().is_some_and(|v| v.available == 0) {
                push(
                    Details,
                    if s.can_open() {
                        "View storage details"
                    } else {
                        "View details"
                    }
                    .into(),
                );
            }
            push(Stop, format!("Unmount {}…", s.id.drive));
        } else if self.selected.is_some() {
            push(ChooseDrive, "Mount…".into());
            push(Recovery, "Recovery…".into());
        } else {
            push(OpenContainer, "Open container…".into())
        }
        push(New, "New volume…".into());
        push(Settings, "Settings…".into());
        push(
            Exit,
            if self.session.is_some() {
                "Exit ZstdDrive…"
            } else {
                "Exit ZstdDrive"
            }
            .into(),
        );
        rows
    }
    pub fn tooltip(&self) -> String {
        if self.blocked {
            return "ZstdDrive · Status unavailable".into();
        }
        let Some(s) = &self.session else {
            return "ZstdDrive · No drive mounted".into();
        };
        if s.verified()
            && let Some(v) = &s.stats
        {
            return format!(
                "ZstdDrive · {} {} · {} available",
                s.id.drive,
                s.status(),
                bytes(v.available)
            );
        }
        format!("ZstdDrive · {}", s.status())
    }
}
#[test]
fn rate_sampling() {
    let mut h = History::default();
    let now = std::time::Instant::now();
    h.record(now, 0, 100);
    h.record(now + std::time::Duration::from_secs(2), 600, 200);
    assert_eq!(h.points[0].read, 300);
    assert_eq!(h.points[0].write, 50);
    h.record(now + std::time::Duration::from_secs(3602), 500, 0);
    assert!(h.points.is_empty());
}
