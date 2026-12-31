use crate::{
    codec::Record,
    policy::{self, Settings},
    port, storage,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::*;

#[derive(Clone)]
struct Root {
    dir: PathBuf,
    nt: PathBuf,
}
impl Root {
    fn open(path: &Path) -> Result<Self> {
        let (dir, nt) = storage::root(path)?;
        port::attach(&dir)?;
        Ok(Self { dir, nt })
    }
    fn translate(&self, name: &Path) -> Option<PathBuf> {
        // Opened names can use caller casing. Resolve the actual handle again
        // before modifying a file, including on case-sensitive NTFS directories.
        let mut components = name.components();
        for part in self.nt.components() {
            let got = components.next()?;
            if got != part
                && got.as_os_str().to_str()?.to_lowercase()
                    != part.as_os_str().to_str()?.to_lowercase()
            {
                return None;
            }
        }
        let rel = components.as_path();
        if rel.as_os_str().is_empty()
            || rel.to_str()?.contains(':')
            || !rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        Some(self.dir.join(rel))
    }
}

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
type Shared = Arc<Mutex<Stats>>;
fn update(
    stats: &Shared,
    res: Result<Option<Record>>,
    recall: bool,
    start: Instant,
    path: &Path,
) -> Result<()> {
    let mut s = stats.lock().unwrap();
    match res {
        Ok(Some(r)) if recall => {
            s.recalled += 1;
            s.output += r.size;
            s.read_secs += start.elapsed().as_secs_f64();
        }
        Ok(Some(r)) => {
            s.packed += 1;
            s.input += r.size;
            s.stored += r.stored;
            s.pack_secs += start.elapsed().as_secs_f64();
        }
        Ok(None) => {}
        Err(e) => {
            s.errors += 1;
            s.last_error = format!("{} · {e:#}", path.display());
            eprintln!("{}", s.last_error);
            return Err(e);
        }
    }
    Ok(())
}
fn pool(n: usize) -> Result<rayon::ThreadPool> {
    Ok(rayon::ThreadPoolBuilder::new().num_threads(n).build()?)
}
fn scan(
    root: &Root,
    settings: &Settings,
    restore: bool,
    workers: &rayon::ThreadPool,
    stats: &Shared,
) -> Result<()> {
    let mut dirs = vec![root.dir.clone()];
    let mut failed = 0;
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let p = item.path();
            let meta = item.metadata()?;
            let attr = meta.file_attributes();
            let tagged = attr & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            if attr & FILE_ATTRIBUTE_DIRECTORY != 0 {
                if !tagged {
                    dirs.push(p)
                }
                continue;
            }
            if restore != tagged
                || (!restore && (!settings.eligible(&root.dir, &p) || meta.len() < 65536))
            {
                continue;
            }
            let start = Instant::now();
            let result = if restore {
                storage::restore(&p, &root.nt)
            } else {
                storage::pack(&p, &root.nt, workers)
            };
            if update(stats, result, restore, start, &p).is_err() {
                failed += 1
            }
        }
    }
    ensure!(failed == 0, "{failed} files could not be processed");
    Ok(())
}

fn bench(root: &Root, n: usize, stats: &Shared) -> Result<Vec<Bench>> {
    let tmp = tempfile::Builder::new()
        .prefix("ZstdDrive-benchmark-")
        .tempdir_in(&root.dir)?;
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
        let workers = pool(count)?;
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
            let r =
                storage::pack(&path, &root.nt, &workers)?.context("Benchmark file was skipped")?;
            packs[i] = rate(len, start.elapsed().as_secs_f64());
            stored += r.stored;
            update(stats, Ok(Some(r)), false, start, &path)?;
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
                Some(crate::offsets::compare(
                    tmp.path(),
                    &data,
                    &root.nt,
                    &workers,
                )?)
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
    Scan,
    Benchmark(PathBuf),
    Restore(PathBuf),
    Stop,
}
pub fn recover(dir: &Path) -> Result<()> {
    let (dir, nt) = storage::root(dir)?;
    scan(
        &Root { dir, nt },
        &Settings::default(),
        true,
        &pool(1)?,
        &Shared::default(),
    )
}
pub fn run(state: &Path) -> Result<()> {
    let settings_path = state.join("settings.json");
    let stats = Shared::default();
    let roots = Arc::new(RwLock::new(Vec::<Root>::new()));
    let (tx, rx) = mpsc::sync_channel::<PathBuf>(1024);
    let paths = roots.clone();
    let meter = stats.clone();
    let slots = Arc::new(std::array::from_fn::<_, 32, _>(|_| {
        Mutex::new(storage::Slot::default())
    }));
    let locks = slots.clone();
    let control = port::listen(move |name, req, bytes| {
        if req.op == zd_wire::CLOSE {
            locks[req.id[0] as usize % locks.len()]
                .lock()
                .unwrap()
                .forget(req.id);
            return Ok((0, vec![]));
        }
        let found = paths
            .read()
            .unwrap()
            .iter()
            .find_map(|r| r.translate(name).map(|p| (r.clone(), p)));
        if req.op == zd_wire::DIRTY {
            if let Some((_, p)) = found
                && tx.try_send(p).is_ok()
            {
                meter.lock().unwrap().hints += 1
            }
            return Ok((0, vec![]));
        }
        let (r, p) = found.context("Outside active roots")?;
        let mut guard = locks[req.id[0] as usize % locks.len()].lock().unwrap();
        let start = Instant::now();
        let result = guard.transfer(&p, &r.nt, req, bytes);
        let mut s = meter.lock().unwrap();
        match &result {
            Ok((_, data)) if req.op == zd_wire::READ => {
                s.reads += 1;
                s.output += data.len() as u64;
                s.read_secs += start.elapsed().as_secs_f64();
            }
            Ok(_) => {
                s.writes += 1;
                s.changed += req.count as u64;
            }
            Err(e) => {
                s.errors += 1;
                s.last_error = format!("{} · {e:#}", p.display());
            }
        }
        result
    })?;
    let meter = stats.clone();
    let status = state.join("status.json");
    let query = control.clone();
    thread::spawn(move || {
        loop {
            let mut snapshot = meter.lock().unwrap().clone();
            snapshot.heartbeat = now();
            match port::cache(&query, zd_wire::CACHE_QUERY, 0) {
                Ok(c) => snapshot.cache = c.into(),
                Err(e) => {
                    snapshot.errors += 1;
                    snapshot.last_error = e.to_string();
                }
            }
            if let Err(e) = policy::write(&status, &snapshot) {
                eprintln!("Status error {e}")
            }
            thread::sleep(Duration::from_millis(300));
        }
    });
    let mut last = None;
    let mut settings = Settings::default();
    let mut workers = pool(settings.workers())?;
    let mut next = Instant::now();
    let action_path = state.join("action.json");
    let mut pending = std::collections::HashMap::new();
    loop {
        let bytes = match fs::read(&settings_path) {
            Ok(bytes) => bytes,
            Err(e) if last.is_some() => {
                stats.lock().unwrap().last_error =
                    format!("Settings unavailable. Keeping recall online. {e}");
                thread::sleep(Duration::from_secs(1));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if last.as_ref() != Some(&bytes) {
            let updated: Settings = match serde_json::from_slice(&bytes) {
                Ok(s) => s,
                Err(e) if last.is_some() => {
                    let mut s = stats.lock().unwrap();
                    s.errors += 1;
                    s.last_error = format!("Invalid settings. Keeping the previous policy. {e}");
                    last = Some(bytes);
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let change_limit = last.is_none() || settings.cache_limit() != updated.cache_limit();
            let roots_changed = settings.folders != updated.folders;
            let rescan = last.is_none()
                || roots_changed
                || settings.include != updated.include
                || settings.exclude != updated.exclude
                || settings.rules != updated.rules;
            if change_limit
                && let Err(e) = port::cache(&control, zd_wire::CACHE_CONFIG, updated.cache_limit())
            {
                let _ = port::cache(&control, zd_wire::CACHE_CONFIG, 0);
                let _ = update(&stats, Err(e), false, Instant::now(), state);
            }
            settings = updated;
            workers = pool(settings.workers())?;
            if !rescan {
                last = Some(bytes);
                continue;
            }
            let mut list = vec![];
            for p in &settings.folders {
                match Root::open(p) {
                    Ok(r) => list.push(r),
                    Err(e) => {
                        let _ = update(&stats, Err(e), false, Instant::now(), p);
                    }
                }
            }
            stats.lock().unwrap().active = list.len();
            *roots.write().unwrap() = list;
            if roots_changed {
                port::cache(&control, zd_wire::CACHE_CLEAR, 0)?;
            }
            last = Some(bytes);
            next = Instant::now();
        }
        let list = roots.read().unwrap().clone();
        let action = if action_path.try_exists()? {
            let a = serde_json::from_slice(&fs::read(&action_path)?);
            fs::remove_file(&action_path)?;
            match a {
                Ok(a) => Some(a),
                Err(e) => {
                    let _ = update(&stats, Err(e.into()), false, Instant::now(), &action_path);
                    continue;
                }
            }
        } else if Instant::now() >= next {
            Some(Action::Scan)
        } else {
            None
        };
        if let Some(a) = action {
            if matches!(a, Action::Stop) {
                return Ok(());
            }
            let mut s = stats.lock().unwrap();
            s.task = match a {
                Action::Scan => "Compressing folders",
                Action::Benchmark(_) => "Benchmarking",
                Action::Restore(_) => "Restoring files",
                _ => unreachable!(),
            }
            .into();
            drop(s);
            let result = (|| -> Result<()> {
                match a {
                    Action::Scan => {
                        for r in &list {
                            if let Err(e) = scan(r, &settings, false, &workers, &stats) {
                                let mut s = stats.lock().unwrap();
                                if s.errors == 0 {
                                    s.errors += 1;
                                    s.last_error = format!("Scan {}: {e:#}", r.dir.display())
                                }
                                eprintln!("Scan {}: {e:#}", r.dir.display())
                            }
                        }
                        next = Instant::now() + Duration::from_secs(120);
                    }
                    Action::Benchmark(p) => {
                        let r = list
                            .iter()
                            .find(|r| r.dir == p)
                            .context("Choose an active folder")?;
                        let rows = bench(r, settings.workers(), &stats)?;
                        stats.lock().unwrap().benchmark = rows;
                    }
                    Action::Restore(p) => {
                        let r = list
                            .iter()
                            .find(|r| r.dir == p)
                            .context("Choose an active folder")?;
                        for slot in slots.iter() {
                            *slot.lock().unwrap() = storage::Slot::default();
                        }
                        scan(r, &settings, true, &workers, &stats)?;
                        ensure!(
                            fs::read(&settings_path)? == *last.as_ref().unwrap(),
                            "Settings changed during restore"
                        );
                        // Keep the live settings intact until the reload computes the root change.
                        let mut updated = settings.clone();
                        updated.rules.remove(&p);
                        updated.folders.retain(|d| *d != p);
                        policy::write(&settings_path, &updated)?;
                    }
                    Action::Stop => unreachable!(),
                }
                Ok(())
            })();
            if let Err(e) = result {
                let _ = update(&stats, Err(e), false, Instant::now(), state);
            }
            stats.lock().unwrap().task.clear();
            continue;
        }
        if let Ok(p) = rx.recv_timeout(Duration::from_millis(120))
            && pending.len() < 4096
        {
            pending.insert(p, Instant::now() + Duration::from_millis(800));
        }
        pending.retain(|p, when| {
            if *when > Instant::now() {
                return true;
            }
            if let Some(r) = list.iter().find(|r| p.starts_with(&r.dir))
                && settings.eligible(&r.dir, p)
                && p.is_file()
            {
                let start = Instant::now();
                let _ = update(&stats, storage::pack(p, &r.nt, &workers), false, start, p);
            }
            false
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_boundaries() {
        let r = Root {
            dir: r"R:\foo".into(),
            nt: r"\Device\Volume4\foo".into(),
        };
        assert_eq!(
            r.translate(Path::new(r"\Device\Volume4\FOO\X.txt"))
                .unwrap(),
            PathBuf::from(r"R:\foo\X.txt")
        );
        assert_eq!(
            r.translate(Path::new(r"\Device\Volume4\foo\子\a.txt"))
                .unwrap(),
            PathBuf::from(r"R:\foo\子\a.txt")
        );
        for n in [
            r"\Device\Volume4\foobar\a.txt",
            r"\Device\Volume4\foo\..\escape",
            r"\Device\Volume4\foo\file:stream",
        ] {
            assert!(r.translate(Path::new(n)).is_none())
        }
    }
}
