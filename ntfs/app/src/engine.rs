//! Dashboard commands and explicit benchmark fixtures. The driver outlives every client.
use crate::{policy, port, storage};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct DriverCache {
    pub limit_mib: u64,
    pub blocks: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub rejected: u64,
    pub bypass: u64,
    pub hit_bytes: u64,
}
impl From<zd_wire::CacheStats> for DriverCache {
    fn from(c: zd_wire::CacheStats) -> Self {
        Self {
            limit_mib: c.limit * zd_wire::BLOCK as u64 / 1048576,
            blocks: c.resident,
            hits: c.hits,
            misses: c.misses,
            evictions: c.evictions,
            invalidations: c.invalidations,
            rejected: c.rejected,
            bypass: c.bypass,
            hit_bytes: c.hit_bytes,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    #[serde(default)]
    pub policy_id: u64,
    #[serde(default)]
    pub cache: DriverCache,
    pub heartbeat: u64,
    pub active: usize,
    pub packed: u64,
    pub recalled: u64,
    pub input: u64,
    pub stored: u64,
    pub output: u64,
    pub pack_secs: f64,
    pub read_secs: f64,
    pub errors: u64,
    pub last_error: String,
    pub task: String,
    pub benchmark: Vec<Bench>,
    pub hints: u64,
    #[serde(default)]
    pub reads: u64,
    #[serde(default)]
    pub writes: u64,
    #[serde(default)]
    pub changed: u64,
    #[serde(default)]
    pub file_write_bytes: u64,
    #[serde(default)]
    pub rejected_files: u64,
    #[serde(default)]
    pub scans_finished: u64,
    #[serde(default)]
    pub deferred: u64,
    #[serde(default)]
    pub retry_attempts: u64,
    #[serde(default)]
    pub retry_dropped: u64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Bench {
    pub threads: usize,
    pub write: f64,
    pub pack: f64,
    pub recall: f64,
    pub ratio: f64,
    #[serde(default)]
    pub access: Option<[crate::offsets::Access; 2]>,
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn rate(n: u64, s: f64) -> f64 {
    if s <= 0.0 {
        0.0
    } else {
        n as f64 / 1048576.0 / s
    }
}
fn bench(root: &Path, n: usize, port: &port::Control) -> Result<Vec<Bench>> {
    let tmp = tempfile::Builder::new()
        .prefix("ZstdDrive-benchmark-")
        .tempdir_in(root)?;
    let mut out = vec![];
    let data = (0..16 * 1024 * 1024u32)
        .map(|i| ((i.wrapping_mul(397) ^ ((i >> 12) * 7)) % 251) as u8)
        .collect::<Vec<_>>();
    let len = data.len() as u64;
    let median = |mut v: [f64; 3]| {
        v.sort_by(f64::total_cmp);
        v[1]
    };
    for count in if n == 1 { vec![1] } else { vec![1, n] } {
        let (mut writes, mut packs, mut reads) = ([0.; 3], [0.; 3], [0.; 3]);
        let mut stored = 0;
        for i in 0..3 {
            let path = tmp.path().join(format!("{count}-{i}.dat"));
            let start = Instant::now();
            let mut file = File::create_new(&path)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            writes[i] = rate(len, start.elapsed().as_secs_f64());
            let start = Instant::now();
            let r = port.fixture(&path, count)?;
            packs[i] = rate(len, start.elapsed().as_secs_f64());
            stored += r;

            let start = Instant::now();
            let got = fs::read(&path).context("Ordinary open did not recall benchmark file")?;
            reads[i] = rate(len, start.elapsed().as_secs_f64());
            ensure!(got == data, "Benchmark byte mismatch");
            fs::remove_file(path)?;
        }
        out.push(Bench {
            threads: count,
            write: median(writes),
            pack: median(packs),
            recall: median(reads),
            ratio: stored as f64 / (3 * len) as f64,
            access: if count == n {
                Some(crate::offsets::compare(tmp.path(), &data, port, count)?)
            } else {
                None
            },
        });
    }
    tmp.close()?;
    Ok(out)
}

#[derive(Serialize, Deserialize)]
pub enum Action {
    Apply,
    Scan,
    Benchmark(PathBuf),
    Restore(PathBuf),
    Stop,
}
pub fn execute(dir: &Path, action: Action) -> Result<Vec<Bench>> {
    let path = dir.join("settings.json");
    if matches!(action, Action::Apply) {
        crate::driver::ensure_loaded()?
    }
    let port = port::Control::open()?;
    match action {
        Action::Apply => {
            port.apply(&policy::load(&path)?)?;
            let _ = fs::remove_file(dir.join("status.json"));
        }
        Action::Scan => {
            port.send(&zd_wire::SCAN.to_le_bytes())?;
        }
        Action::Stop => {
            port.send(&zd_wire::DISABLE.to_le_bytes())?;
        }
        Action::Benchmark(folder) => {
            let settings = policy::load(&path)?;
            ensure!(
                settings.folders.contains(&folder),
                "Select a configured folder"
            );
            return bench(&folder, settings.compression_threads(), &port);
        }
        Action::Restore(folder) => {
            let mut settings = policy::load(&path)?;
            ensure!(
                settings.folders.contains(&folder),
                "Select a configured folder"
            );
            port.restore(&folder)?;
            settings = policy::load(&path)?;
            settings.folders.retain(|p| p != &folder);
            settings.rules.remove(&folder);
            policy::write(&path, &settings)?;
            port.apply(&settings)?;
        }
    }
    Ok(vec![])
}
// Explicit emergency tool, never called by the dashboard or filter.
pub fn recover(path: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let (dir, nt) = storage::root(path)?;
    let mut dirs = vec![dir];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let meta = item.metadata()?;
            let tagged = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            if meta.is_dir() {
                if !tagged {
                    dirs.push(item.path())
                }
            } else if tagged {
                storage::restore(&item.path(), &nt)?;
            }
        }
    }
    Ok(())
}
