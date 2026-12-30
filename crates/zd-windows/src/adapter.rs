use crate::metadata;
use crate::probe::{copy_sd, params};
use std::{
    collections::HashMap,
    ffi::c_void,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK;
use winfsp::{filesystem::*, host::*, *};
use zd_core::{self as z, Engine, NodeId};
use zd_platform as os;

fn status(e: z::StoreError) -> FspError {
    use z::StoreError::*;
    FspError::NTSTATUS(match e {
        Missing => STATUS_OBJECT_NAME_NOT_FOUND,
        Path => STATUS_OBJECT_PATH_NOT_FOUND,
        Exists => STATUS_OBJECT_NAME_COLLISION,
        Full => STATUS_DISK_FULL,
        Denied => STATUS_ACCESS_DENIED,
        Invalid => STATUS_OBJECT_NAME_INVALID,
        IsDir => STATUS_FILE_IS_A_DIRECTORY,
        NotDir => STATUS_NOT_A_DIRECTORY,
        NotEmpty => STATUS_DIRECTORY_NOT_EMPTY,
        Busy => STATUS_DEVICE_BUSY,
        Damage(..) | Corrupt(_) => STATUS_DATA_ERROR,
        _ => {
            let _ = writeln!(std::io::stderr(), "storage failure: {e}");
            STATUS_IO_DEVICE_ERROR
        }
    })
}
fn name(n: &U16CStr) -> Result<String> {
    n.to_string()
        .map_err(|_| FspError::NTSTATUS(STATUS_OBJECT_NAME_INVALID))
}
fn attrs(a: u32) -> Result<u32> {
    use windows_sys::Win32::Storage::FileSystem::*;
    const SUPPORTED: u32 = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_ARCHIVE
        | FILE_ATTRIBUTE_NORMAL
        | FILE_ATTRIBUTE_TEMPORARY
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    if a & !SUPPORTED != 0 {
        return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
    }
    Ok(a)
}
#[test]
fn indexing_hint_is_metadata_but_encryption_is_not_supported() {
    use windows_sys::Win32::Storage::FileSystem::*;
    let ordinary = FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    assert_eq!(attrs(ordinary).unwrap(), ordinary);
    for unsupported in [
        FILE_ATTRIBUTE_ENCRYPTED,
        FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_COMPRESSED,
    ] {
        assert!(attrs(ordinary | unsupported).is_err());
    }
}
fn is_shell_watch(node: NodeId, pid: u32, access: u32, shell: u32) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, SYNCHRONIZE,
    };
    node == z::ROOT
        && pid != 0
        && pid == shell
        && access == FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE
}
#[test]
fn shell_watch_filter() {
    assert!(is_shell_watch(z::ROOT, 42, 0x100081, 42));
    assert!(!is_shell_watch(z::ROOT, 43, 0x100081, 42));
    assert!(!is_shell_watch(z::ROOT, 42, 0x100083, 42));
    assert!(!is_shell_watch(NodeId(2), 42, 0x100081, 42));
}
struct File {
    id: NodeId,
    h: z::HandleId,
    _granted: u32,
    approved: AtomicBool,
}
struct State {
    shadow: z::gpu::Shadow,
    e: Engine,
    draining: bool,
    alloc: HashMap<NodeId, u64>,
    cleaned: HashMap<z::HandleId, NodeId>,
    origins: HashMap<z::HandleId, (NodeId, u32, u32, u32)>,
}
impl State {
    fn only_shell_or_cleaned(&self, shell: Option<u32>) -> bool {
        self.e.active() == self.origins.len()
            && self.origins.iter().all(|(h, &(node, pid, _, access))| {
                self.cleaned.contains_key(h)
                    || shell.is_some_and(|owner| is_shell_watch(node, pid, access, owner))
            })
    }
    fn normalized(&self, id: NodeId) -> Result<String> {
        let mut pieces = Vec::new();
        let mut parent = id;
        while parent != z::ROOT {
            let (p, n) = z::entry(self.e.db(), parent).map_err(status)?;
            pieces.push(n);
            parent = p;
        }
        pieces.reverse();
        Ok(format!("\\{}", pieces.join("\\")))
    }
    fn fill(&self, id: NodeId, f: &mut FileInfo) -> Result<()> {
        let n = z::node(self.e.db(), id).map_err(status)?;
        f.index_number = id.0 as u64;
        f.file_size = n.eof;
        f.allocation_size = n
            .eof
            .max(*self.alloc.get(&id).unwrap_or(&0))
            .next_multiple_of(4096);
        f.file_attributes = if n.attrs == 0 { 128 } else { n.attrs };
        if self.e.db().windows(id).is_some_and(|m| m.symlink.is_some()) {
            f.file_attributes = n.attrs | 0x400;
            f.reparse_tag = IO_REPARSE_TAG_SYMLINK;
        } else {
            f.reparse_tag = 0;
        }
        [
            f.creation_time,
            f.last_access_time,
            f.last_write_time,
            f.change_time,
        ] = n.times;
        Ok(())
    }
    fn open(
        &mut self,
        id: NodeId,
        options: u32,
        granted: u32,
        f: &mut OpenFileInfo,
    ) -> Result<File> {
        self.fill(id, f.as_mut())?;
        let dir = f.as_ref().file_attributes & 16 != 0;
        if dir && options & 64 != 0 {
            return Err(FspError::NTSTATUS(STATUS_FILE_IS_A_DIRECTORY));
        }
        if !dir && options & 1 != 0 {
            return Err(FspError::NTSTATUS(STATUS_NOT_A_DIRECTORY));
        }
        let path: Vec<u16> = self.normalized(id)?.encode_utf16().collect();
        if path.len() * 2 <= f.normalized_name_size() as usize
            && path.len() * 2 < winfsp::constants::FSP_FSCTL_TRANSACT_RSP_BUFFER_SIZEMAX
        {
            f.set_normalized_name(&path, None);
        }
        let h = self.e.register(id).map_err(status)?;
        Ok(File {
            id,
            h,
            _granted: granted,
            approved: AtomicBool::new(false),
        })
    }
    fn stats(&self, counts: &Counts) -> anyhow::Result<serde_json::Value> {
        let s = self.e.store();
        let p = &s.path;
        let main = os::allocated(p)?;
        let space = s.volume_space(self.e.used())?;
        Ok(serde_json::json!({
            "uuid": s.volume.uuid, "pid": std::process::id(), "logical": self.e.used(),
            "windows_metadata": self.e.db().has_windows_metadata(),
            "quota": s.volume.quota, "available": space.available, "main": main, "format":2, "wal": 0,
            "shm": 0, "allocated": main, "host_free": space.host_free,
            "read_bytes":counts.read_bytes.load(Relaxed),"write_bytes":counts.write_bytes.load(Relaxed),
            "compression_threads": self.e.policy.threads()?,
            "gpu": self.shadow.report.lock().ok().map(|r| r.clone()),
            "policy": self.e.policy.stats()?, "cache": self.e.db().cache_stats()?,
            "handles": self.e.active(), "latched": self.e.healthy().is_err(), "raw": self.e.raw,
            "queue_depth": counts.waiting.load(Relaxed),
            "peak_queue_depth": counts.peak_waiting.load(Relaxed),
            "inflight_bytes": counts.bytes.load(Relaxed),
            "peak_inflight_bytes": counts.peak_bytes.load(Relaxed),
            "oldest_reader_ms": counts.oldest_reader_ms(),
            "checkpoint": null,
            "callbacks": {
                "read": counts.read.load(Relaxed), "write": counts.write.load(Relaxed),
                "flush": counts.flush.load(Relaxed), "metadata": counts.metadata.load(Relaxed)
            }
        }))
    }
}
#[derive(Default)]
struct Counts {
    read_bytes: AtomicU64,
    write_bytes: AtomicU64,
    read: AtomicU64,
    write: AtomicU64,
    flush: AtomicU64,
    metadata: AtomicU64,
    waiting: AtomicU64,
    peak_waiting: AtomicU64,
    bytes: AtomicU64,
    peak_bytes: AtomicU64,
    started: [Mutex<Option<Instant>>; 4],
}
// Borrowed WinFsp buffers can be much larger than our staging budget. A single
// writer ticket spans all segments, including appends, so another request can't
// interleave them. No waiting callback reserves space for data it hasn't staged.
const SEGMENT: usize = 8 << 20;

fn transfer(
    counts: &Counts,
    offset: u64,
    size: usize,
    mut operation: impl FnMut(u64, std::ops::Range<usize>) -> z::Result<usize>,
) -> Result<u32> {
    if size > u32::MAX as usize || offset.checked_add(size as u64).is_none() {
        return Err(FspError::NTSTATUS(STATUS_INVALID_PARAMETER));
    }
    let _buffer = counts.buffer(size.min(SEGMENT))?;
    let mut done = 0;
    while done < size {
        let len = (size - done).min(SEGMENT);
        match operation(offset + done as u64, done..done + len) {
            Ok(n) if n == len => done += n,
            Ok(n) if n < len => return Ok((done + n) as u32),
            Ok(_) => return Err(FspError::NTSTATUS(STATUS_IO_DEVICE_ERROR)),
            Err(err) if done == 0 => return Err(status(err)),
            // WinFsp can return either an error or a byte count. A successful
            // prefix may already be durable, so never ask callers to retry it.
            Err(_) => break,
        }
    }
    Ok(done as u32)
}

#[test]
fn large_transfers_stage_only_one_segment() {
    let counts = Counts::default();
    let mut next = 0;
    let len = 192 << 20;
    let n = transfer(&counts, 123, len, |pos, range| {
        assert_eq!(pos, 123 + next as u64);
        assert_eq!(range.start, next);
        assert!(range.len() <= SEGMENT);
        next = range.end;
        Ok(range.len())
    })
    .unwrap();
    assert_eq!(n as usize, len);
    assert_eq!(next, len);
    assert_eq!(counts.bytes.load(Relaxed), 0);
    assert_eq!(counts.peak_bytes.load(Relaxed), SEGMENT as u64);
}

#[test]
fn partial_transfers_return_only_the_completed_prefix() {
    let counts = Counts::default();
    let len = 3 * SEGMENT;
    for (short, extra) in [(Ok(0), 0), (Ok(17), 17), (Err(z::StoreError::Full), 0)] {
        let mut short = Some(short);
        let n = transfer(&counts, 0, len, |pos, range| {
            if pos == 0 {
                Ok(range.len())
            } else {
                short.take().unwrap()
            }
        })
        .unwrap();
        assert_eq!(n as usize, SEGMENT + extra);
    }
    assert!(matches!(
        transfer(&counts, 0, len, |_, _| Err(z::StoreError::Full)),
        Err(FspError::NTSTATUS(STATUS_DISK_FULL))
    ));
    assert!(transfer(&counts, u64::MAX, len, |_, _| unreachable!()).is_err());
    assert_eq!(counts.bytes.load(Relaxed), 0);
}

#[test]
fn concurrent_segmented_appends_stay_contiguous() {
    // Invoke the adapter directly with an isolated engine, no WinFsp mount.
    let path = std::env::temp_dir().join(format!("zd-append-{}.zdrive", std::process::id()));
    let v = z::Store::format(&path, b"test", 64 << 20, 65536, 3).unwrap();
    let mut e = Engine::mount(&path, b"test").unwrap();
    let id = e.create("append", false, 0).unwrap();
    let file = File {
        id,
        h: e.register(id).unwrap(),
        _granted: 0,
        approved: AtomicBool::new(false),
    };
    let fs = Fs {
        state: Arc::new(z::WriterQueue::new(
            State {
                e,
                shadow: z::gpu::Shadow::new("off"),
                draining: false,
                alloc: HashMap::new(),
                cleaned: HashMap::new(),
                origins: HashMap::new(),
            },
            7,
        )),
        sd: Vec::new(),
        windows_metadata: false,
        counts: Arc::default(),
        v,
    };
    let len = SEGMENT + 51;
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for byte in [1, 2] {
            let (fs, file, gate) = (&fs, &file, &gate);
            scope.spawn(move || {
                let bytes = vec![byte; len];
                gate.wait();
                let n = fs
                    .write(
                        file,
                        &bytes,
                        u64::MAX,
                        true,
                        false,
                        &mut FileInfo::default(),
                    )
                    .unwrap();
                assert_eq!(n as usize, len);
            });
        }
    });
    let mut out = vec![0; 2 * len + 7];
    assert_eq!(fs.read(&file, &mut out, 0).unwrap() as usize, 2 * len);
    assert_ne!(out[0], out[len]);
    for block in out[..2 * len].chunks_exact(len) {
        assert!(block.iter().all(|&v| v == block[0]));
    }
    assert_eq!(
        fs.write(
            &file,
            &out[..len],
            (len + 1) as u64,
            false,
            true,
            &mut FileInfo::default()
        )
        .unwrap() as usize,
        len - 1
    );
    assert_eq!(fs.counts.peak_bytes.load(Relaxed), SEGMENT as u64);
    fs.close(file);
    Arc::into_inner(fs.state)
        .unwrap()
        .into_inner()
        .unwrap()
        .e
        .shutdown()
        .unwrap();
    std::fs::remove_file(path).unwrap();
}

struct CountGuard<'a>(&'a AtomicU64, u64);
impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Relaxed);
    }
}
struct ReadGuard<'a>(&'a Mutex<Option<Instant>>);
impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
impl Counts {
    fn queue(&self) -> CountGuard<'_> {
        let n = self.waiting.fetch_add(1, Relaxed) + 1;
        self.peak_waiting.fetch_max(n, Relaxed);
        CountGuard(&self.waiting, 1)
    }
    fn buffer(&self, size: usize) -> Result<CountGuard<'_>> {
        let n = size as u64;
        let old = self
            .bytes
            .try_update(Relaxed, Relaxed, |b| {
                b.checked_add(n).filter(|&v| v <= 64 << 20)
            })
            .map_err(|_| FspError::NTSTATUS(STATUS_INSUFFICIENT_RESOURCES))?;
        self.peak_bytes.fetch_max(old + n, Relaxed);
        Ok(CountGuard(&self.bytes, n))
    }
    fn start(&self, index: usize) -> ReadGuard<'_> {
        let slot = &self.started[index];
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        ReadGuard(slot)
    }
    fn oldest_reader_ms(&self) -> u64 {
        self.started
            .iter()
            .filter_map(|m| {
                m.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .map(|t| t.elapsed().as_millis() as u64)
            })
            .max()
            .unwrap_or(0)
    }
}
struct Fs {
    state: Arc<z::WriterQueue<State>>,
    sd: Vec<u8>,
    windows_metadata: bool,
    counts: Arc<Counts>,
    v: z::Volume,
}
impl Fs {
    fn security(&self, s: &State, id: NodeId, b: Option<&mut [c_void]>) -> Result<u64> {
        if self.windows_metadata {
            let m =
                s.e.db()
                    .windows(id)
                    .ok_or(FspError::NTSTATUS(STATUS_INVALID_SECURITY_DESCR))?;
            copy_sd(&m.security, b)
        } else {
            copy_sd(&self.sd, b)
        }
    }
    fn update_metadata(
        &self,
        id: NodeId,
        edit: impl FnOnce(&mut z::WindowsMetadata) -> Result<()>,
    ) -> Result<()> {
        let mut s = self.state()?;
        let mut m =
            s.e.db()
                .windows(id)
                .ok_or(FspError::NTSTATUS(STATUS_ACCESS_DENIED))?
                .clone();
        edit(&mut m)?;
        s.e.update_windows(id, m).map_err(status)
    }
    fn finish_open(
        &self,
        s: &mut State,
        id: NodeId,
        o: u32,
        g: u32,
        f: &mut OpenFileInfo,
    ) -> Result<File> {
        let file = s.open(id, o, g, f)?;
        {
            // SAFETY: both callers are handling WinFsp Create requests. The
            // high word is FSP_FSCTL_TRANSACT_REQ_TOKEN_PID, never a token handle.
            let pid =
                unsafe { self.with_operation_request(|r| (r.Req.Create.AccessToken >> 32) as u32) }
                    .unwrap_or(0);
            s.origins.insert(file.h, (id, pid, o, g));
        }
        Ok(file)
    }
    fn state(&self) -> Result<z::Writer<'_, State>> {
        self.counts.metadata.fetch_add(1, Relaxed);
        let _waiting = self.counts.queue();
        self.state
            .enter()
            .map_err(|_| FspError::NTSTATUS(STATUS_IO_DEVICE_ERROR))
    }
}
impl FileSystemContext for Fs {
    type FileContext = File;
    fn get_security_by_name(
        &self,
        n: &U16CStr,
        b: Option<&mut [c_void]>,
        resolve: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> Result<FileSecurity> {
        // Resolution calls back into get_reparse_point_by_name. Never hold
        // the writer queue while invoking the WinFsp resolver.
        if self.windows_metadata
            && let Some(found) = resolve(n)
        {
            return Ok(found);
        }
        let s = self.state()?;
        let id = z::lookup(s.e.db(), &name(n)?).map_err(status)?;
        let mut f = FileInfo::default();
        s.fill(id, &mut f)?;
        Ok(FileSecurity {
            reparse: false,
            attributes: f.file_attributes,
            sz_security_descriptor: self.security(&s, id, b)?,
        })
    }
    fn get_security(&self, c: &File, b: Option<&mut [c_void]>) -> Result<u64> {
        let s = self.state()?;
        self.security(&s, c.id, b)
    }
    fn set_security(&self, c: &File, info: u32, change: ModificationDescriptor) -> Result<()> {
        self.update_metadata(c.id, |m| metadata::modify_security(m, info, change))
    }
    fn get_reparse_point_by_name(&self, n: &U16CStr, _: bool, b: &mut [u8]) -> Result<u64> {
        let s = self.state()?;
        let id = z::lookup(s.e.db(), &name(n)?).map_err(status)?;
        metadata::get_link(s.e.db(), id, b)
    }
    fn get_reparse_point(&self, c: &File, _: &U16CStr, b: &mut [u8]) -> Result<u64> {
        metadata::get_link(self.state()?.e.db(), c.id, b)
    }
    fn set_reparse_point(&self, c: &File, _: &U16CStr, b: &[u8]) -> Result<()> {
        let target = metadata::parse_link(b)?;
        self.update_metadata(c.id, |m| {
            m.symlink = Some(target);
            Ok(())
        })
    }
    fn delete_reparse_point(&self, c: &File, _: &U16CStr, b: &[u8]) -> Result<()> {
        if b.len() != 8 || b[..4] != IO_REPARSE_TAG_SYMLINK.to_le_bytes() || b[4..6] != [0, 0] {
            return Err(FspError::NTSTATUS(STATUS_IO_REPARSE_TAG_MISMATCH));
        }
        self.update_metadata(c.id, |m| {
            m.symlink
                .take()
                .ok_or(FspError::NTSTATUS(STATUS_NOT_A_REPARSE_POINT))?;
            Ok(())
        })
    }
    fn open(&self, n: &U16CStr, o: u32, g: u32, f: &mut OpenFileInfo) -> Result<File> {
        let mut s = self.state()?;
        if s.draining {
            return Err(FspError::NTSTATUS(STATUS_DEVICE_BUSY));
        }
        let id = z::lookup(s.e.db(), &name(n)?).map_err(status)?;
        self.finish_open(&mut s, id, o, g, f)
    }
    fn create(
        &self,
        n: &U16CStr,
        o: u32,
        g: u32,
        a: u32,
        sd: Option<&[c_void]>,
        alloc: u64,
        extra: Option<&[u8]>,
        reparse: bool,
        f: &mut OpenFileInfo,
    ) -> Result<File> {
        if (!reparse && extra.is_some_and(|x| !x.is_empty())) || alloc > i64::MAX as u64 {
            return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
        }
        // SAFETY: this callback is processing Create. Inspect only the original
        // request, since WinFsp also supplies a synthesized descriptor for ordinary creates.
        let supplied = unsafe {
            self.with_operation_request(|req| req.Req.Create.SecurityDescriptor.Size != 0)
        };
        if !self.windows_metadata && (supplied != Some(false) || reparse) {
            return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
        }
        let metadata = if self.windows_metadata {
            let sd = sd.ok_or(FspError::NTSTATUS(STATUS_INVALID_SECURITY_DESCR))?;
            // SAFETY: WinFsp supplies GetSecurityDescriptorLength bytes of
            // self-relative descriptor, valid until this callback returns.
            let security =
                unsafe { std::slice::from_raw_parts(sd.as_ptr().cast::<u8>(), sd.len()) }.to_vec();
            let symlink = if reparse {
                Some(metadata::parse_link(extra.unwrap_or_default())?)
            } else {
                None
            };
            Some(z::WindowsMetadata { security, symlink })
        } else {
            None
        };
        let mut s = self.state()?;
        if s.draining {
            return Err(FspError::NTSTATUS(STATUS_DEVICE_BUSY));
        }
        let id =
            s.e.create_with_metadata(
                &name(n)?,
                o & 1 != 0,
                attrs(if reparse { a & !0x400 } else { a })?,
                metadata,
            )
            .map_err(status)?;
        if alloc > 0 {
            s.alloc.insert(id, alloc);
        }
        self.finish_open(&mut s, id, o, g, f)
    }
    fn get_file_info(&self, c: &File, f: &mut FileInfo) -> Result<()> {
        self.state()?.fill(c.id, f)
    }
    fn overwrite(
        &self,
        c: &File,
        a: u32,
        replace: bool,
        alloc: u64,
        extra: Option<&[u8]>,
        f: &mut FileInfo,
    ) -> Result<()> {
        if extra.is_some_and(|b| !b.is_empty()) || alloc > i64::MAX as u64 {
            return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
        }
        let mut s = self.state()?;
        let old = z::node(s.e.db(), c.id).map_err(status)?;
        s.e.truncate(
            c.id,
            0,
            Some(attrs(a)? | if replace { 0 } else { old.attrs }),
        )
        .map_err(status)?;
        s.alloc.insert(c.id, alloc);
        s.fill(c.id, f)
    }
    fn read(&self, c: &File, b: &mut [u8], off: u64) -> Result<u32> {
        let index = self.counts.read.fetch_add(1, Relaxed) as usize % self.counts.started.len();
        let waiting = self.counts.queue();
        let r = self
            .state
            .enter()
            .map_err(|_| FspError::NTSTATUS(STATUS_IO_DEVICE_ERROR))?;
        drop(waiting);
        let _reader = self.counts.start(index);
        let shadow = r.shadow.eligible(b.len());
        let mut batch = vec![];
        let len = transfer(&self.counts, off, b.len(), |pos, range| {
            z::read_observed(r.e.db(), &self.v, c.id, pos, &mut b[range], |f, bytes| {
                if shadow && batch.len() < 256 && (batch.len() + 1) * self.v.chunk <= 8 << 20 {
                    batch.push((f, bytes));
                    if batch.len() == 256 || batch.len() * self.v.chunk == 8 << 20 {
                        r.shadow.submit(std::mem::take(&mut batch));
                    }
                }
            })
        })?;
        if shadow && !batch.is_empty() {
            r.shadow.submit(batch);
        }
        self.counts.read_bytes.fetch_add(len as u64, Relaxed);
        if len == 0 && !b.is_empty() {
            return Err(FspError::NTSTATUS(STATUS_END_OF_FILE));
        }
        Ok(len)
    }
    fn write(
        &self,
        c: &File,
        b: &[u8],
        off: u64,
        append: bool,
        constrained: bool,
        f: &mut FileInfo,
    ) -> Result<u32> {
        self.counts.write.fetch_add(1, Relaxed);
        let mut s = self.state()?;
        let len = transfer(
            &self.counts,
            if append { 0 } else { off },
            b.len(),
            |pos, range| {
                s.e.write(c.id, (!append).then_some(pos), &b[range], constrained)
            },
        )?;
        s.fill(c.id, f)?;
        self.counts.write_bytes.fetch_add(len as u64, Relaxed);
        Ok(len)
    }
    fn set_basic_info(
        &self,
        c: &File,
        a: u32,
        created: u64,
        access: u64,
        write: u64,
        change: u64,
        f: &mut FileInfo,
    ) -> Result<()> {
        let mut s = self.state()?;
        let a = if a == u32::MAX { None } else { Some(attrs(a)?) };
        s.e.basic(c.id, a, [created, access, write, change])
            .map_err(status)?;
        s.fill(c.id, f)
    }
    fn set_file_size(&self, c: &File, size: u64, alloc: bool, f: &mut FileInfo) -> Result<()> {
        let mut s = self.state()?;
        let old = z::node(s.e.db(), c.id).map_err(status)?;
        if size > i64::MAX as u64 {
            return Err(FspError::NTSTATUS(STATUS_INVALID_PARAMETER));
        }
        if !alloc || size < old.eof {
            s.e.truncate(c.id, size, None).map_err(status)?
        }
        if alloc {
            s.alloc.insert(c.id, size);
        } else if size < old.eof {
            s.alloc.remove(&c.id);
        }
        s.fill(c.id, f)
    }
    fn rename(&self, c: &File, _: &U16CStr, dst: &U16CStr, replace: bool) -> Result<()> {
        self.state()?
            .e
            .rename(c.id, &name(dst)?, replace)
            .map_err(status)
    }
    fn set_delete(&self, c: &File, _: &U16CStr, delete: bool) -> Result<()> {
        if delete {
            let s = self.state()?;
            s.e.healthy().map_err(status)?;
            z::can_delete(s.e.db(), c.id).map_err(status)?;
        }
        c.approved.store(delete, Relaxed);
        Ok(())
    }
    fn cleanup(&self, c: &File, _: Option<&U16CStr>, flags: u32) {
        if let Ok(mut s) = self.state() {
            s.cleaned.insert(c.h, c.id);
            if flags & 2 != 0 {
                s.alloc.remove(&c.id);
            }
            if flags & 1 != 0 {
                s.alloc.remove(&c.id);
                // DELETE_ON_CLOSE may bypass SetDelete. Preserve a nonempty directory as MEMFS does.
                if !c.approved.load(Relaxed)
                    && matches!(z::can_delete(s.e.db(), c.id), Err(z::StoreError::NotEmpty))
                {
                    return;
                }
                if let Err(e) = s.e.unlink(c.id) {
                    s.e.latch();
                    let _ = writeln!(std::io::stderr(), "cleanup node {} failed: {e}", c.id.0);
                }
            }
        }
    }
    fn close(&self, c: File) {
        if let Ok(mut s) = self.state() {
            s.cleaned.remove(&c.h);
            s.origins.remove(&c.h);
            if let Err(e) = s.e.release(c.h) {
                s.e.latch();
                let _ = writeln!(std::io::stderr(), "release node {} failed: {e}", c.id.0);
            }
        }
    }
    fn flush(&self, c: Option<&File>, f: &mut FileInfo) -> Result<()> {
        self.counts.flush.fetch_add(1, Relaxed);
        let s = self.state()?;
        s.e.flush().map_err(status)?;
        if let Some(c) = c {
            s.fill(c.id, f)?
        }
        Ok(())
    }
    fn get_volume_info(&self, v: &mut VolumeInfo) -> Result<()> {
        let s = self.state()?;
        v.total_size = self.v.quota;
        v.free_size =
            s.e.store()
                .volume_space(s.e.used())
                .map_err(status)?
                .available;
        v.set_volume_label("50LAB ZDrive");
        Ok(())
    }
    fn get_dir_info_by_name(&self, c: &File, n: &U16CStr, out: &mut DirInfo) -> Result<()> {
        let s = self.state()?;
        let db = s.e.db();
        let id = z::child(db, c.id, &name(n)?).map_err(status)?;
        s.fill(id, out.file_info_mut())?;
        out.set_name(z::entry(db, id).map_err(status)?.1)
    }
    fn read_directory(
        &self,
        c: &File,
        _: Option<&U16CStr>,
        m: DirMarker,
        b: &mut [u8],
    ) -> Result<u32> {
        let s = self.state()?;
        let db = s.e.db();
        let len = b.len().min(SEGMENT);
        let b = &mut b[..len];
        let _buffer = self.counts.buffer(b.len())?;
        let mut count = 0;
        let marker = m.inner_as_cstr().map(name).transpose()?.unwrap_or_default();
        let mut add = |n: &str, id| -> Result<bool> {
            let mut d = DirInfo::<255>::new();
            d.set_name(n)?;
            s.fill(id, d.file_info_mut())?;
            Ok(d.append_to_buffer(b, &mut count))
        };
        if c.id != z::ROOT {
            if marker.is_empty() && !add(".", c.id)? {
                return Ok(count);
            }
            if (marker.is_empty() || marker == ".")
                && !add("..", z::entry(db, c.id).map_err(status)?.0)?
            {
                return Ok(count);
            }
        }
        let after = if matches!(marker.as_str(), "." | "..") {
            ""
        } else {
            &marker
        };
        let entries = z::list(db, c.id, after, 512).map_err(status)?;
        for (name, id) in &entries {
            if !add(name, *id)? {
                return Ok(count);
            }
        }
        if entries.len() < 512 {
            DirInfo::<255>::finalize_buffer(b, &mut count);
        }
        Ok(count)
    }
}

pub fn run(
    path: PathBuf,
    drive: String,
    raw: bool,
    managed: Option<crate::Managed>,
    options: z::Options,
    gpu: &str,
    mount_manager: bool,
) -> anyhow::Result<()> {
    let path = z::Store::prepare_backing(&path, managed.as_ref().map(|id| id.expected.as_str()))?;
    let mut pipe = os::Control::new(&drive)?;
    #[cfg(debug_assertions)]
    let mut fixture = None;
    #[cfg(not(debug_assertions))]
    let fixture: Option<Engine> = None;
    #[cfg(debug_assertions)]
    let run = std::env::var("ZDRIVE_TEST_RUN").ok();
    #[cfg(debug_assertions)]
    if let Some(run) = run.as_ref() {
        anyhow::ensure!(managed.is_none(), "managed mounts cannot use fixture hooks");
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing parent"))?;
        anyhow::ensure!(
            run.len() == 36
                && parent.ends_with(std::path::Path::new("runs").join(run))
                && path.ends_with("fixture.zdrive"),
            "test run mismatch"
        );
        fixture = Some(Engine::fixture(
            &path,
            &os::owner()?,
            &std::env::var("ZDRIVE_TEST_UUID")?,
        )?);
    }
    let mut e = match (fixture, &managed) {
        (Some(e), _) => e,
        (None, Some(id)) => Engine::mount_checked(&path, &os::owner()?, &id.expected)?,
        (None, None) => Engine::mount(&path, &os::owner()?)?,
    };
    e.raw = raw;
    let maintenance = options.maintenance != 0;
    e.policy.configure(options)?;
    let v = e.store().volume.clone();
    let uuid = v.uuid.to_string();
    let mut p = params();
    let windows_metadata = e.db().has_windows_metadata();
    p.persistent_acls(windows_metadata)
        .reparse_points(windows_metadata)
        .reparse_points_access_check(windows_metadata);
    p.volume_serial_number(v.uuid.as_u128() as u32)
        .volume_creation_time(z::node(e.db(), z::ROOT)?.times[0])
        .flush_and_purge_on_cleanup(true);
    let counts = Arc::new(Counts::default());
    // One ticket per dispatcher and one for the foreground control loop.
    const WORKERS: u32 = 6;
    let state = Arc::new(z::WriterQueue::new(
        State {
            shadow: z::gpu::Shadow::new(gpu),
            e,
            draining: false,
            alloc: HashMap::new(),
            cleaned: HashMap::new(),
            origins: HashMap::new(),
        },
        u64::from(WORKERS) + 1,
    ));
    let fs = Fs {
        state: state.clone(),
        sd: os::descriptor(false)?,
        windows_metadata,
        counts: counts.clone(),
        v,
    };
    let mut opts = FileSystemParams::default_params(p);
    opts.use_dir_info_by_name = true;
    let mut host = FileSystemHost::<Fs>::new_with_options(opts, fs)?;
    let interrupt = Arc::new(AtomicBool::new(false));
    let flag = interrupt.clone();
    ctrlc::set_handler(move || flag.store(true, Relaxed))?;
    let mount_point = if mount_manager {
        format!(r"\\?\{drive}")
    } else {
        drive.clone()
    };
    if let Err(err) = host.mount(mount_point) {
        drop(host);
        let state = Arc::try_unwrap(state)
            .map_err(|_| anyhow::anyhow!("dispatcher still active"))?
            .into_inner()
            .map_err(|_| anyhow::anyhow!("writer failure"))?;
        state.e.shutdown()?;
        if mount_manager {
            anyhow::bail!(
                "Mount Manager could not register {drive}. Run from an elevated terminal with an unused letter. {err}"
            );
        }
        return Err(err.into());
    }
    host.start_with_threads(WORKERS)?;
    let session = os::SessionDrive::capture(&drive)?;
    let _ = writeln!(
        std::io::stdout(),
        "mounted {drive} {uuid} pid={}",
        std::process::id()
    );
    let mut stop = false;
    let mut worker: Option<std::thread::JoinHandle<z::Result<Option<z::Replacement>>>> = None;
    let mut tick = Instant::now();
    let mut quiet = Instant::now();
    let mut activity = 0;
    while !stop {
        let mut handle = |msg: &str| {
            let Ok(mut s) = state.enter() else {
                return "host error".into();
            };
            #[cfg(debug_assertions)]
            if let Some(run) = run.as_ref()
                && let Some(reply) = crate::fault::command(msg, run, &uuid, &mut s.e)
            {
                return reply;
            }
            if msg == "stats" {
                let mut stats = match s.stats(&counts) {
                    Ok(stats) => stats,
                    Err(e) => return e.to_string(),
                };
                stats["mount_manager"] = mount_manager.into();
                if let Some(id) = &managed {
                    stats["managed_protocol"] = 1.into();
                    stats["drive"] = drive.as_str().into();
                    stats["mount_id"] = id.mount_id.as_str().into();
                    stats["mapping_matches"] = session.matches().into();
                }
                #[cfg(debug_assertions)]
                if run.is_some() {
                    let mut stats = stats;
                    stats["fixture_io"] = crate::fault::counters(&s.e);
                    let handles = s
                        .origins
                        .iter()
                        .take(16)
                        .map(|(h, (node, pid, options, granted))| {
                            serde_json::json!({"node":node,"pid":pid,"options":options,
                            "granted":granted,"cleaned":s.cleaned.contains_key(h)})
                        })
                        .collect::<Vec<_>>();
                    stats["fixture_handles"] = serde_json::Value::Array(handles);
                    return stats.to_string();
                }
                return stats.to_string();
            }
            if let Some(id) = &managed
                && let Some(mode) =
                    msg.strip_prefix(&format!("gpu-managed {uuid} {} ", id.mount_id))
                && matches!(mode, "off" | "shadow" | "auto")
                && session.matches()
                && !s.draining
            {
                s.shadow = z::gpu::Shadow::new(mode);
                return "updated".into();
            }
            if let Some(id) = &managed
                && let Some(n) = msg
                    .strip_prefix(&format!("threads-managed {uuid} {} ", id.mount_id))
                    .and_then(|s| s.parse::<u8>().ok())
                && session.matches()
                && !s.draining
                && s.e.policy.set_threads(n).is_ok()
            {
                return "updated".into();
            }
            if msg.starts_with("stop-managed ") {
                if !managed
                    .as_ref()
                    .is_some_and(|id| msg == format!("stop-managed {uuid} {}", id.mount_id))
                {
                    return "managed identity mismatch".into();
                }
            } else if msg != "stop " && msg != format!("stop {uuid}") {
                return "invalid command or UUID mismatch".into();
            }
            if !session.matches() {
                return "drive mapping changed".into();
            }
            // A closed mapping may leave Windows holding the last context. An ordinary
            // read-open/close asks WinFsp to purge it. Never force-release a live handle.
            let shell = if s.e.active() > 0 {
                os::shell_process()
            } else {
                None
            };
            if !s.cleaned.is_empty() && s.only_shell_or_cleaned(shell) {
                let paths: Vec<_> = s
                    .cleaned
                    .values()
                    .take(256)
                    .filter_map(|id| s.normalized(*id).ok())
                    .collect();
                drop(s);
                for path in paths {
                    drop(std::fs::File::open(format!("{drive}{path}")))
                }
                for _ in 0..25 {
                    if state.enter().is_ok_and(|g| g.cleaned.is_empty()) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let Ok(again) = state.enter() else {
                    return "host error".into();
                };
                s = again;
            }
            // Explorer may retain directory-change subscriptions indefinitely.
            // Only withdraw the Shell icon for its read-only root watches. No
            // context is force-closed and every Close must arrive before shutdown.
            if s.e.active() != 0 && s.cleaned.is_empty() && s.only_shell_or_cleaned(shell) {
                s.draining = true;
                drop(s);
                let _ = writeln!(std::io::stderr(), "waiting for Shell root watches to close");
                let notified = session.notify_shell(false).is_ok();
                if notified {
                    for _ in 0..100 {
                        if state.enter().is_ok_and(|g| g.e.active() == 0) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                let Ok(mut again) = state.enter() else {
                    return "host error".into();
                };
                if again.e.active() != 0 || !session.matches() {
                    again.draining = false;
                    let n = again.e.active();
                    drop(again);
                    if notified {
                        let _ = session.notify_shell(true);
                    }
                    return format!("busy: {n} open handles");
                }
                s = again;
            }
            if s.e.active() != 0 {
                return format!("busy: {} open handles", s.e.active());
            }
            if !session.matches() {
                s.draining = false;
                return "drive mapping changed".into();
            }
            s.draining = true;
            stop = true;
            "draining".into()
        };
        if interrupt.swap(false, Relaxed) {
            let _ = writeln!(std::io::stderr(), "{}", handle("stop "));
        }
        pipe.poll(handle)?;
        if maintenance && !stop && tick.elapsed().as_millis() >= 20 {
            tick = Instant::now();
            let now = counts.read.load(Relaxed) + counts.write.load(Relaxed);
            if now != activity {
                activity = now;
                quiet = Instant::now();
            }
            if quiet.elapsed().as_secs() >= 2
                && counts.waiting.load(Relaxed) == 0
                && counts.bytes.load(Relaxed) == 0
            {
                if worker.as_ref().is_some_and(|w| w.is_finished())
                    && let Some(w) = worker.take()
                    && let Ok(Ok(Some(r))) = w.join()
                    && let Ok(mut s) = state.enter()
                    && !s.draining
                    && counts.waiting.load(Relaxed) == 0
                {
                    let _ = s.e.maintain(r);
                }
                if worker.is_none()
                    && let Ok(s) = state.enter()
                    && !s.draining
                    && let Ok(Some(job)) = s.e.candidate()
                {
                    worker = std::thread::Builder::new()
                        .name("idle-zstd".into())
                        .spawn(move || job.run())
                        .ok();
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = writeln!(std::io::stderr(), "draining {drive}");
    host.unmount();
    host.stop();
    drop(host);
    let state = Arc::try_unwrap(state)
        .map_err(|_| anyhow::anyhow!("dispatcher still active"))?
        .into_inner()
        .map_err(|_| anyhow::anyhow!("writer failure"))?;
    state.e.shutdown()?;
    let _ = writeln!(std::io::stdout(), "closed {uuid}");
    Ok(())
}
