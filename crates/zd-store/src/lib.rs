#![forbid(unsafe_code)]
use StoreError::{Corrupt, Damage, Denied, Full, Invalid, Version};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
mod capacity;
mod check;
mod disk;
pub mod names;
pub use capacity::*;
pub use check::*;
use disk::*;
pub const ROOT: NodeId = NodeId(1);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub i64);
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("missing leaf")]
    Missing,
    #[error("missing ancestor")]
    Path,
    #[error("name collision")]
    Exists,
    #[error("directory not empty")]
    NotEmpty,
    #[error("not a directory")]
    NotDir,
    #[error("is a directory")]
    IsDir,
    #[error("quota or host space exhausted")]
    Full,
    #[error("busy")]
    Busy,
    #[error("access denied")]
    Denied,
    #[error("invalid name or range")]
    Invalid,
    #[error("unsupported format or case mapping (requires a compatible ZDrive v2 reader)")]
    Version,
    #[error("corrupt volume: {0}")]
    Corrupt(String),
    #[error("damaged chunk at node {0}, index {1}")]
    Damage(i64, u64),
    #[error("volume requires inspection")]
    Latched,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
pub type Result<T> = std::result::Result<T, StoreError>;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    pub uuid: Uuid,
    pub chunk: usize,
    pub quota: u64,
    pub level: i32,
    pub clean: bool,
    #[serde(skip)]
    pub owner: Vec<u8>,
}
impl Volume {
    pub fn address(&self, file: NodeId, index: u64) -> zd_codec::Address<'_> {
        zd_codec::Address {
            uuid: self.uuid.as_bytes(),
            file: file.0 as u64,
            index,
            size: self.chunk,
        }
    }
}
pub fn now() -> i64 {
    116444736000000000
        + (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            / 100) as i64
}

fn acquire(path: &Path, create: bool, write: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(write).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(3);
    }
    #[cfg(windows)]
    let file = if create {
        zd_platform::create_container(path)?
    } else {
        options.open(path)?
    };
    #[cfg(not(windows))]
    let file = options.open(path)?;
    #[cfg(windows)]
    zd_platform::lock(&file).map_err(|_| StoreError::Busy)?;
    #[cfg(not(windows))]
    file.try_lock().map_err(|_| StoreError::Busy)?;
    Ok(file)
}
/// Budget for unattended test jobs, benchmarks and bulk exports. This is
/// deliberately stricter than normal, incrementally committed volume writes.
pub fn space(path: &Path) -> Result<(u64, u64)> {
    let free = fs2::available_space(path)?;
    let reserve = (10u64 << 30).max(fs2::total_space(path)?.div_ceil(20));
    Ok((free, free.saturating_sub(reserve)))
}
pub fn require_space(path: &Path, estimate: u64) -> Result<()> {
    if space(path)?.1 < estimate {
        return Err(StoreError::Full);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub dir: bool,
    pub eof: u64,
    pub attrs: u32,
    pub generation: u64,
    pub times: [u64; 4],
    pub orphan: bool,
    pub link: Option<(NodeId, String)>,
}
impl Node {
    pub fn writable(&self) -> Result<()> {
        if self.attrs & 1 != 0 {
            Err(Denied)
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Block {
    extent: Extent,
    digest: [u8; 32],
    codec: i64,
}
/// Stored separately to keep the original v2 node records byte-compatible.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct WindowsMetadata {
    pub security: Vec<u8>,
    pub symlink: Option<String>,
}
impl WindowsMetadata {
    pub fn validate(&self) -> Result<()> {
        if !(20..=65536).contains(&self.security.len()) {
            return Err(Invalid);
        }
        #[cfg(windows)]
        if !zd_platform::valid_descriptor(&self.security) {
            return Err(Invalid);
        }
        if let Some(target) = &self.symlink {
            // Only downward, volume-local links. Moving a directory containing
            // a link must never change it to a path outside the mount.
            if target.encode_utf16().count() > 4000 {
                return Err(Invalid);
            }
            for component in target.split('\\') {
                names::validate(component)?;
            }
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
enum Edit {
    Set(Node),
    Remove(NodeId),
    Cut(NodeId, u64),
    Put(NodeId, u64, Option<Block>),
    Windows(NodeId, WindowsMetadata),
}
#[derive(Default)]
pub struct Batch {
    edits: Vec<Edit>,
    writes: Vec<(NodeId, u64, Option<zd_codec::Chunk>)>,
}
impl Batch {
    pub fn windows(&mut self, id: NodeId, metadata: WindowsMetadata) -> Result<()> {
        metadata.validate()?;
        self.edits.push(Edit::Windows(id, metadata));
        Ok(())
    }
    pub fn set(&mut self, n: Node) {
        self.edits.push(Edit::Set(n))
    }
    pub fn remove(&mut self, id: NodeId) {
        self.edits.push(Edit::Remove(id))
    }
    pub fn cut(&mut self, id: NodeId, from: u64) {
        self.edits.push(Edit::Cut(id, from))
    }
    pub fn write(&mut self, id: NodeId, i: u64, b: Option<zd_codec::Chunk>) {
        self.writes.push((id, i, b))
    }
}
pub struct Frame {
    pub offset: u64,
    pub payload: Vec<u8>,
    pub codec: i64,
    pub digest: [u8; 32],
}
impl Frame {
    pub fn decode(&self, v: &Volume, id: NodeId, i: u64) -> Result<Vec<u8>> {
        v.address(id, i)
            .decode(self.codec, v.chunk as i64, &self.digest, &self.payload)
            .map_err(|_| Damage(id.0, i))
    }
}
type CacheKey = (NodeId, u64, u64, [u8; 32]);
#[derive(Default)]
struct Cache {
    map: BTreeMap<CacheKey, std::sync::Arc<[u8]>>,
    order: std::collections::VecDeque<CacheKey>,
    hits: u64,
    misses: u64,
}
pub struct Index {
    cache: std::sync::Mutex<Cache>,
    file: std::sync::Mutex<File>,
    pub nodes: BTreeMap<NodeId, Node>,
    pub entries: BTreeMap<(NodeId, Vec<u8>), NodeId>,
    windows: BTreeMap<NodeId, WindowsMetadata>,
    chunks: BTreeMap<(NodeId, u64), Block>,
    pub last: i64,
}
impl Index {
    pub fn windows(&self, id: NodeId) -> Option<&WindowsMetadata> {
        self.windows.get(&id)
    }
    pub fn has_windows_metadata(&self) -> bool {
        self.windows.contains_key(&ROOT)
    }
    fn new(file: File) -> Self {
        Self {
            file: std::sync::Mutex::new(file),
            cache: Default::default(),
            nodes: BTreeMap::new(),
            entries: BTreeMap::new(),
            windows: BTreeMap::new(),
            chunks: BTreeMap::new(),
            last: 0,
        }
    }
    pub fn frame(&self, v: &Volume, id: NodeId, i: u64) -> Result<Option<Frame>> {
        let Some(b) = self.chunks.get(&(id, i)) else {
            return Ok(None);
        };
        let mut f = self.file.lock().map_err(|_| StoreError::Latched)?;
        let payload = read_bytes(&mut f, b.extent, v.chunk)?;
        Ok(Some(Frame {
            offset: b.extent.offset,
            payload,
            codec: b.codec,
            digest: b.digest,
        }))
    }
    pub fn load(&self, v: &Volume, id: NodeId, i: u64) -> Result<Vec<u8>> {
        match self.frame(v, id, i)? {
            None => Ok(vec![0; v.chunk]),
            Some(f) => f.decode(v, id, i),
        }
    }
    pub fn cache_stats(&self) -> Result<(u64, u64)> {
        let cache = self.cache.lock().map_err(|_| StoreError::Latched)?;
        Ok((cache.hits, cache.misses))
    }
    // Only used for foreground reads. Offline check and read-modify-write always inspect disk.
    pub fn cached(
        &self,
        v: &Volume,
        id: NodeId,
        i: u64,
        generation: u64,
        observe: impl FnOnce(Frame, std::sync::Arc<[u8]>),
    ) -> Result<std::sync::Arc<[u8]>> {
        let Some(b) = self.chunks.get(&(id, i)) else {
            return Ok(vec![0; v.chunk].into());
        };
        let key = (id, i, generation, b.digest);
        let mut cache = self.cache.lock().map_err(|_| StoreError::Latched)?;
        if let Some(bytes) = cache.map.get(&key).cloned() {
            cache.hits += 1;
            return Ok(bytes);
        }
        cache.misses += 1;
        let f = self.frame(v, id, i)?.ok_or(Damage(id.0, i))?;
        let bytes: std::sync::Arc<[u8]> = f.decode(v, id, i)?.into();
        if cache.order.len() >= (128 << 20) / v.chunk
            && let Some(old) = cache.order.pop_front()
        {
            cache.map.remove(&old);
        }
        cache.order.push_back(key);
        cache.map.insert(key, bytes.clone());
        drop(cache);
        if f.codec == 1 {
            observe(f, bytes.clone());
        }
        Ok(bytes)
    }
    fn apply(&mut self, edit: Edit, retired: &mut Vec<Extent>) -> Result<()> {
        match edit {
            Edit::Set(n) => {
                if let Some(old) = self.nodes.get(&n.id)
                    && let Some((p, name)) = &old.link
                {
                    self.entries.remove(&(*p, names::key(name)));
                }
                if let Some((p, name)) = &n.link {
                    names::validate(name)?;
                    if self.entries.insert((*p, names::key(name)), n.id).is_some() {
                        return Err(Corrupt("duplicate entry".into()));
                    }
                }
                self.nodes.insert(n.id, n);
            }
            Edit::Remove(id) => {
                self.windows.remove(&id);
                if !self.nodes.remove(&id).is_some_and(|n| n.orphan) {
                    return Err(Corrupt("invalid deletion".into()));
                }
            }
            Edit::Windows(id, metadata) => {
                if !self.nodes.contains_key(&id) {
                    return Err(Corrupt("missing Windows metadata node".into()));
                }
                metadata
                    .validate()
                    .map_err(|_| Corrupt("invalid Windows metadata".into()))?;
                self.windows.insert(id, metadata);
            }
            Edit::Cut(id, first) => {
                while let Some((&key, _)) = self.chunks.range((id, first)..=(id, u64::MAX)).next() {
                    if let Some(b) = self.chunks.remove(&key) {
                        retired.push(b.extent)
                    }
                }
            }
            Edit::Put(id, i, b) => {
                let old = if let Some(b) = b {
                    self.chunks.insert((id, i), b)
                } else {
                    self.chunks.remove(&(id, i))
                };
                if let Some(b) = old {
                    retired.push(b.extent)
                }
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Point {
    BeforeChunk,
    AfterChunk,
    BeforeEof,
    AfterEof,
    BeforeRename,
    AfterRename,
    BeforeCommit,
    DataDurable,
    RootWritten,
    RootDurable,
    BeforeReclaim,
    AfterReclaim,
    AfterCommit,
    BeforeCheckpoint,
    AfterCheckpoint,
    BeforeClose,
    AfterClose,
}
#[derive(Default)]
pub struct Hooks {
    #[cfg(debug_assertions)]
    pub fault: Option<Box<dyn Fn(Point) -> Result<()> + Send>>,
}
impl Hooks {
    pub fn hit(&self, _point: Point) -> Result<()> {
        #[cfg(debug_assertions)]
        if let Some(f) = &self.fault {
            return f(_point);
        }
        Ok(())
    }
}

pub struct Store {
    pub db: Index,
    pub volume: Volume,
    pub path: PathBuf,
    disk: Disk,
}
impl Store {
    pub fn format(
        path: &Path,
        owner: &[u8],
        quota: u64,
        chunk: usize,
        level: i32,
    ) -> Result<Volume> {
        Self::format_with_security(path, owner, quota, chunk, level, None)
    }
    pub fn format_with_security(
        path: &Path,
        owner: &[u8],
        quota: u64,
        chunk: usize,
        level: i32,
        root: Option<Vec<u8>>,
    ) -> Result<Volume> {
        let metadata = root.map(|security| WindowsMetadata {
            security,
            symlink: None,
        });
        if let Some(m) = &metadata {
            m.validate()?;
        }
        let volume = Volume {
            uuid: Uuid::new_v4(),
            chunk,
            quota,
            level,
            clean: true,
            owner: owner.to_vec(),
        };
        if !volume.valid() {
            return Err(Invalid);
        }
        require_volume_space(
            std::path::absolute(path)?.parent().ok_or(Invalid)?,
            16 << 20,
        )?;
        let file = acquire(path, true, true)?;
        #[cfg(windows)]
        zd_platform::make_sparse(&file)?;
        let mut db = Index::new(file);
        let mut disk = Disk::new(true);
        disk.initialize(&mut db, &volume, metadata)?;
        Ok(volume)
    }
    pub fn open(path: &Path, writer: Option<&[u8]>) -> Result<Self> {
        let file = acquire(path, false, writer.is_some())?;
        Self::from_locked_file(path, file, writer)
    }
    fn from_locked_file(path: &Path, file: File, writer: Option<&[u8]>) -> Result<Self> {
        let mut db = Index::new(file);
        let (disk, volume) = Disk::open(&mut db, writer)?;
        let store = Self {
            db,
            volume,
            path: path.into(),
            disk,
        };
        store.check(false)?;
        Ok(store)
    }
    /// Upgrade only the owner mismatch produced by older elevated Windows builds.
    #[cfg(windows)]
    pub fn prepare_backing(path: &Path, expected: Option<&str>) -> anyhow::Result<PathBuf> {
        let (path, elevated) = zd_platform::mount_candidate(path)?;
        if elevated {
            zd_platform::repair_elevated_owner(&path, |file| {
                let store = Self::from_locked_file(&path, file, Some(&zd_platform::owner()?))?;
                anyhow::ensure!(
                    expected.is_none_or(|id| id == store.volume.uuid.to_string()),
                    "Volume changed. Owner correction cancelled."
                );
                Ok(())
            })?;
        }
        zd_platform::backing(&path, false)
    }

    #[cfg(windows)]
    pub fn delete(path: &Path, expected: Uuid) -> anyhow::Result<()> {
        let file = zd_platform::open_for_removal(path)?;
        let store = Self::from_locked_file(path, file, Some(&zd_platform::owner()?))?;
        anyhow::ensure!(
            store.volume.uuid == expected,
            "Volume changed. Deletion cancelled."
        );
        let file = store.db.file.into_inner().map_err(|_| Invalid)?;
        zd_platform::delete_on_close(file)
    }
    /// Called only after the owner, requested UUID and unclean payloads pass validation.
    pub fn begin_mount(&mut self) -> Result<()> {
        if !self.disk.writable {
            return Err(Denied);
        }
        self.disk.restore_sparse(&mut self.db)
    }
    pub fn commit(&mut self, b: Batch, clean: bool, hooks: &Hooks) -> Result<()> {
        if !self.disk.writable {
            return Err(Denied);
        }
        let last = b
            .edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Set(n) => Some(n.id.0),
                _ => None,
            })
            .fold(self.db.last, i64::max);
        self.disk
            .publish(&mut self.db, b, last, clean, &self.path, hooks)
    }
    pub fn flush(&self) -> Result<()> {
        self.disk.flush(&self.db)
    }
    pub fn close(self) -> Result<()> {
        Ok(())
    }
}
impl Volume {
    fn valid(&self) -> bool {
        !self.uuid.is_nil()
            && !self.owner.is_empty()
            && self.owner.len() <= 256
            && self.quota > 0
            && self.quota <= i64::MAX as u64
            && [16384, 65536, 131072, 262144].contains(&self.chunk)
            && (1..=9).contains(&self.level)
    }
}
