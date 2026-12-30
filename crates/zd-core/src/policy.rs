use super::*;
use rayon::prelude::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};
type Key = (NodeId, u64);
#[derive(Default, Debug, Clone, serde::Serialize)]
pub struct Metrics {
    pub hole: u64,
    pub raw: u64,
    pub attempted: u64,
    pub batch_encode_ns: u64,
    pub compressed: u64,
    pub levels: [u64; 6],
    pub stale: u64,
    pub reclaimed: u64,
    pub extra_payload: u64,
}
#[derive(Default)]
struct Heat {
    times: VecDeque<u64>,
    hot: bool,
    pass: u8,
}
impl Heat {
    fn record(&mut self, t: u64) -> bool {
        if self
            .times
            .back()
            .is_some_and(|&prev| t.saturating_sub(prev) >= 5000)
        {
            self.hot = false;
        }
        self.times.retain(|&prev| t.saturating_sub(prev) <= 2000);
        if self.times.len() == 8 {
            self.times.pop_front();
        }
        self.times.push_back(t);
        self.hot |= self.times.len() >= 8;
        self.pass = 0;
        self.hot
    }
}
#[derive(Default, Clone)]
pub struct Options {
    /// Zero selects available logical processors, capped to bound per-volume memory.
    pub threads: u8,
    pub adaptive: bool,
    pub fixed: Option<i32>,
    pub scratch: Vec<String>,
    pub cargo: Vec<String>,
    pub dense: Vec<String>,
    pub maintenance: u8,
}
fn matches_root(path: &[Vec<u8>], roots: &[String]) -> bool {
    roots.iter().any(|root| {
        let parts: Vec<_> = root
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .map(names::key)
            .collect();
        !parts.is_empty() && path.starts_with(&parts)
    })
}
fn classify(p: &Options, attrs: u32, path: &[Vec<u8>]) -> i32 {
    if attrs & 0x100 != 0 || matches_root(path, &p.scratch) {
        -3
    } else if matches_root(path, &p.cargo) {
        -1
    } else if matches_root(path, &p.dense) {
        3
    } else {
        1
    }
}
#[derive(Clone)]
pub struct Policy(Arc<Mutex<Inner>>);
pub const MAX_THREADS: u8 = 32;
pub fn compression_threads(requested: u8) -> usize {
    if requested == 0 {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_THREADS as usize)
    } else {
        requested.min(MAX_THREADS) as usize
    }
}
struct Inner {
    pool: Option<Arc<rayon::ThreadPool>>,
    threads: usize,
    start: Instant,
    opts: Options,
    heat: HashMap<Key, Heat>,
    order: VecDeque<Key>,
    paths: HashMap<NodeId, (u32, i32)>,
    stats: Metrics,
}
impl Inner {
    fn set_threads(&mut self, n: u8) -> Result<()> {
        if n > MAX_THREADS {
            return Err(Invalid);
        }
        let count = compression_threads(n);
        if self.threads != count {
            self.pool = None;
            self.threads = count;
        }
        self.opts.threads = n;
        Ok(())
    }
    fn class(&mut self, c: &Index, id: NodeId) -> Result<i32> {
        let attrs = c.nodes.get(&id).ok_or(Missing)?.attrs;
        if let Some(&(a, l)) = self.paths.get(&id)
            && a == attrs
        {
            return Ok(l);
        }
        let mut cur = id;
        let mut path = vec![];
        while cur != ROOT {
            let Some((p, name)) = c.nodes.get(&cur).ok_or(Missing)?.link.as_ref() else {
                break;
            };
            path.push(names::key(name));
            cur = *p;
            if path.len() > c.nodes.len() {
                return Err(Invalid);
            }
        }
        path.reverse();
        let level = classify(&self.opts, attrs, &path);
        if self.paths.len() >= 8192 {
            self.paths.clear();
        }
        self.paths.insert(id, (attrs, level));
        Ok(level)
    }
    fn level(&mut self, c: &Index, v: &Volume, k: Key, raw: bool) -> Result<i32> {
        if raw {
            return Ok(0);
        }
        if let Some(n) = self.opts.fixed {
            return Ok(n);
        }
        if !self.opts.adaptive && self.opts.maintenance == 0 {
            return Ok(v.level);
        }
        let t = self.start.elapsed().as_millis() as u64;
        if !self.heat.contains_key(&k) {
            if self.order.len() >= 65536
                && let Some(old) = self.order.pop_front()
            {
                self.heat.remove(&old);
            }
            self.order.push_back(k);
        }
        let hot = self.heat.entry(k).or_default().record(t);
        if !self.opts.adaptive {
            return Ok(v.level);
        }
        if hot {
            return Ok(-5);
        }
        self.class(c, k.0)
    }
}
impl Default for Policy {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Inner {
            start: Instant::now(),
            opts: Options::default(),
            pool: None,
            threads: compression_threads(0),
            heat: HashMap::new(),
            order: VecDeque::new(),
            paths: HashMap::new(),
            stats: Metrics::default(),
        })))
    }
}
impl Policy {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>> {
        self.0.lock().map_err(|_| Latched)
    }
    pub fn configure(&self, opts: Options) -> Result<()> {
        let mut p = self.lock()?;
        p.set_threads(opts.threads)?;
        p.opts = opts;
        p.paths.clear();
        Ok(())
    }
    pub fn stats(&self) -> Result<Metrics> {
        Ok(self.lock()?.stats.clone())
    }
    pub(crate) fn renamed(&self) -> Result<()> {
        self.lock()?.paths.clear();
        Ok(())
    }
    pub fn set_threads(&self, n: u8) -> Result<()> {
        self.lock()?.set_threads(n)
    }
    pub fn threads(&self) -> Result<usize> {
        Ok(self.lock()?.threads)
    }

    // Plan adaptive levels on the writer. Indexed parallel collection preserves
    // frame order and joins every task before the borrowed input can be released.
    pub(crate) fn encode_full(
        &self,
        c: &Index,
        v: &Volume,
        id: NodeId,
        first: u64,
        src: &[u8],
    ) -> Result<Vec<Option<zd_codec::Chunk>>> {
        let started = Instant::now();
        let (pool, levels) = {
            let mut p = self.lock()?;
            if p.pool.is_none() && p.threads > 1 {
                let pool = rayon::ThreadPoolBuilder::new()
                    .num_threads(p.threads)
                    .thread_name(|i| format!("zstd-encoder-{i}"))
                    .build()
                    .map_err(std::io::Error::other)?;
                p.pool = Some(Arc::new(pool));
            }
            let mut levels = Vec::with_capacity(src.len() / v.chunk);
            for (i, data) in src.chunks_exact(v.chunk).enumerate() {
                let level = if data.iter().all(|&b| b == 0) {
                    0
                } else {
                    p.level(c, v, (id, first + i as u64), false)?
                };
                levels.push(level);
            }
            (p.pool.clone(), levels)
        };
        let encode = |(i, bytes): (usize, &[u8])| {
            v.address(id, first + i as u64)
                .encode(bytes, levels[i])
                .map_err(StoreError::from)
        };
        let chunks: Vec<_> = if let Some(pool) = pool {
            pool.install(|| {
                src.par_chunks_exact(v.chunk)
                    .enumerate()
                    .map(encode)
                    .collect::<Result<Vec<_>>>()
            })?
        } else {
            src.chunks_exact(v.chunk)
                .enumerate()
                .map(encode)
                .collect::<Result<Vec<_>>>()?
        };
        let mut p = self.lock()?;
        p.stats.batch_encode_ns = p
            .stats
            .batch_encode_ns
            .saturating_add(started.elapsed().as_nanos() as u64);
        for (level, chunk) in levels.into_iter().zip(&chunks) {
            p.stats.attempt(level);
            p.stats.record(chunk);
        }
        Ok(chunks)
    }
    pub(crate) fn encode(
        &self,
        c: &Index,
        v: &Volume,
        k: Key,
        bytes: &[u8],
        raw: bool,
    ) -> Result<Option<zd_codec::Chunk>> {
        let zero = bytes.iter().all(|&x| x == 0);
        let l = if zero {
            0
        } else {
            self.lock()?.level(c, v, k, raw)?
        };
        let chunk = v.address(k.0, k.1).encode(bytes, l)?;
        let mut p = self.lock()?;
        let m = &mut p.stats;
        m.attempt(l);
        m.record(&chunk);
        Ok(chunk)
    }
}
impl Metrics {
    fn attempt(&mut self, l: i32) {
        if l != 0 {
            self.attempted += 1;
            if let Some(i) = [-5, -3, -1, 1, 3, 5].iter().position(|n| *n == l) {
                self.levels[i] += 1;
            }
        }
    }
    fn record(&mut self, chunk: &Option<zd_codec::Chunk>) {
        match chunk {
            None => self.hole += 1,
            Some(b) if b.codec == 0 => self.raw += 1,
            _ => self.compressed += 1,
        }
    }
}
#[test]
fn heat_and_roots() {
    let mut h = Heat::default();
    for i in 0..7 {
        assert!(!h.record(i * 250));
    }
    assert!(h.record(2000));
    assert!(h.record(6999));
    assert!(!h.record(11999));
    let o = Options {
        scratch: vec![r"src\target\scratch".into()],
        cargo: vec!["src/target".into()],
        dense: vec!["src".into()],
        ..Default::default()
    };
    for (s, a, l) in [
        ("src/TARGET/scratch/z", 0, -3),
        ("src/TARGET/a", 0, -1),
        ("src/TARGET/a", 256, -3),
        ("src/target2", 0, 3),
        ("a.obj", 0, 1),
    ] {
        assert_eq!(
            classify(&o, a, &s.split('/').map(names::key).collect::<Vec<_>>()),
            l
        );
    }
}
pub struct Job {
    key: Key,
    generation: u64,
    old: Frame,
    volume: Volume,
    level: i32,
}
pub struct Replacement {
    job: Job,
    new: zd_codec::Chunk,
}
fn worth(old: usize, new: usize) -> bool {
    let o = old.next_multiple_of(512);
    let n = new.next_multiple_of(512);
    n < o && n * 10 <= o * 9
}
impl Job {
    pub fn run(self) -> Result<Option<Replacement>> {
        let (id, i) = self.key;
        let bytes = self.old.decode(&self.volume, id, i)?;
        let a = self.volume.address(id, i);
        let Some(new) = a.encode(&bytes, self.level)? else {
            return Ok(None);
        };
        if !worth(self.old.payload.len(), new.payload.len()) {
            return Ok(None);
        }
        if a.decode(new.codec, a.size as i64, &new.digest, &new.payload)
            .map_err(|_| Damage(id.0, i))?
            != bytes
        {
            return Err(Damage(id.0, i));
        }
        Ok(Some(Replacement { job: self, new }))
    }
}
impl Engine {
    pub fn candidate(&self) -> Result<Option<Job>> {
        let mut p = self.policy.lock()?;
        if self.raw || p.opts.maintenance == 0 || p.opts.fixed.is_some() {
            return Ok(None);
        }
        let now = p.start.elapsed().as_millis() as u64;
        let deep = p.opts.maintenance == 5;
        for _ in 0..p.order.len().min(128) {
            let k = p.order.pop_front().ok_or(Invalid)?;
            p.order.push_back(k);
            let heat = p.heat.get_mut(&k).ok_or(Invalid)?;
            let idle = now.saturating_sub(*heat.times.back().ok_or(Invalid)?);
            let level = if deep && idle >= 1800000 {
                5
            } else if idle >= 300000 {
                3
            } else {
                continue;
            };
            if heat.pass >= level {
                continue;
            }
            heat.pass = level;
            let Some(n) = self.db().nodes.get(&k.0) else {
                continue;
            };
            if n.orphan || p.class(self.db(), k.0)? == -3 {
                continue;
            }
            require_volume_space(&self.store.path, 10 << 20)?;
            let Some(old) = self.db().frame(&self.store.volume, k.0, k.1)? else {
                continue;
            };
            if old.payload.len() <= 512 {
                continue;
            }
            return Ok(Some(Job {
                key: k,
                generation: n.generation,
                old,
                volume: self.store.volume.clone(),
                level: level.into(),
            }));
        }
        Ok(None)
    }
    pub fn maintain(&mut self, r: Replacement) -> Result<bool> {
        let Replacement { job, new } = r;
        let (id, i) = job.key;
        if self.store.volume.uuid != job.volume.uuid
            || !self
                .db()
                .nodes
                .get(&id)
                .is_some_and(|n| !n.orphan && n.generation == job.generation)
            || !self
                .db()
                .frame(&self.store.volume, id, i)?
                .is_some_and(|b| {
                    b.digest == job.old.digest
                        && b.offset == job.old.offset
                        && b.payload == job.old.payload
                })
        {
            self.policy.lock()?.stats.stale += 1;
            return Ok(false);
        }
        let extra = new.payload.len().next_multiple_of(512) as u64;
        let saved = job.old.payload.len().next_multiple_of(512) as u64 - extra;
        self.change(|_, b, _, _, _| {
            b.write(id, i, Some(new));
            Ok(())
        })?;
        let mut p = self.policy.lock()?;
        p.stats.reclaimed += saved;
        p.stats.extra_payload += extra;
        Ok(true)
    }
}
#[test]
fn stale_job() {
    assert!(!worth(890, 600));
    assert!(!worth(65536, 62000));
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("idle.zdrive");
    Store::format(&path, b"owner", 1 << 30, 65536, 1).unwrap();
    let mut e = Engine::mount(&path, b"owner").unwrap();
    e.policy
        .configure(Options {
            maintenance: 5,
            ..Default::default()
        })
        .unwrap();
    let id = e.create(r"\x", false, 0).unwrap();
    e.raw = true;
    e.write(id, Some(0), &vec![3; 65536], false).unwrap();
    e.raw = false;
    e.write(id, Some(65536), &[2], false).unwrap();
    {
        let mut p = e.policy.lock().unwrap();
        p.heat.insert(
            (id, 0),
            Heat {
                times: VecDeque::from([0]),
                ..Default::default()
            },
        );
        p.order.push_front((id, 0));
        p.start -= std::time::Duration::from_secs(301);
    }
    let r = e.candidate().unwrap().unwrap().run().unwrap().unwrap();
    e.write(id, Some(5), &[9], false).unwrap();
    assert!(!e.maintain(r).unwrap());
    assert_eq!(e.db().load(&e.store.volume, id, 0).unwrap()[5], 9);
    // An accepted replacement changes only the mapping, never user metadata.
    e.raw = true;
    e.write(id, Some(0), &vec![8; 65536], false).unwrap();
    e.raw = false;
    let before = node(e.db(), id).unwrap();
    {
        let mut p = e.policy.lock().unwrap();
        p.start -= std::time::Duration::from_secs(1801);
    }
    let candidate = e.candidate().unwrap().unwrap().run().unwrap().unwrap();
    assert!(e.maintain(candidate).unwrap());
    let after = node(e.db(), id).unwrap();
    assert_eq!(
        (before.times, before.generation, before.eof),
        (after.times, after.generation, after.eof)
    );
    assert_eq!(e.db().load(&e.store.volume, id, 0).unwrap(), vec![8; 65536]);
    assert!(e.policy.stats().unwrap().reclaimed > 0);
    e.shutdown().unwrap();
}

#[test]
fn parallel_writes_preserve_order_and_partial_chunks() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("parallel.zdrive");
    let chunk = 16384;
    let v = Store::format(&path, b"owner", 1 << 30, chunk, 3).unwrap();
    let mut e = Engine::mount(&path, b"owner").unwrap();
    assert_eq!(e.policy.threads().unwrap(), compression_threads(0));
    assert!(e.policy.set_threads(33).is_err());
    let id = e.create(r"\x", false, 0).unwrap();
    let mut expected = vec![0; 134 * chunk];
    for n in [1, 2, 4, 6, 8, 12, 0] {
        e.policy.set_threads(n).unwrap();
        let data: Vec<_> = (0..132 * chunk + 17)
            .map(|i| {
                if (i / chunk) % 5 == 0 {
                    0
                } else {
                    (i / chunk) as u8 + n
                }
            })
            .collect();
        let off = usize::from(n) + 7;
        e.write(id, Some(off as u64), &data, false).unwrap();
        expected[off..off + data.len()].copy_from_slice(&data);
        let mut got = vec![0; expected.len()];
        read(e.db(), &v, id, 0, &mut got).unwrap();
        assert_eq!(got, expected);
        let p = e.policy.lock().unwrap();
        assert_eq!(
            p.pool.as_ref().map_or(1, |p| p.current_num_threads()),
            compression_threads(n)
        );
    }
    e.shutdown().unwrap();
    Store::open(&path, Some(b"owner"))
        .unwrap()
        .check(true)
        .unwrap();
}
