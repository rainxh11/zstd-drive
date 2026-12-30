#![forbid(unsafe_code)]
use StoreError::*;

use std::{collections::HashMap, path::Path};
pub use zd_store::*;
pub mod gpu;
mod policy;
pub use policy::*;
mod ranges;
mod writer;
pub use ranges::*;
pub use writer::{Writer, WriterQueue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HandleId(pub u64);

pub fn node(c: &Index, id: NodeId) -> Result<Node> {
    c.nodes.get(&id).cloned().ok_or(Missing)
}
pub fn child(c: &Index, p: NodeId, name: &str) -> Result<NodeId> {
    names::validate(name)?;
    c.entries
        .get(&(p, names::key(name)))
        .copied()
        .ok_or(Missing)
}
fn parent<'a>(c: &Index, path: &'a str) -> Result<(NodeId, &'a str)> {
    let s = path.strip_prefix('\\').unwrap_or(path);
    let mut parts = s.split('\\').peekable();
    let mut p = ROOT;
    while let Some(name) = parts.next() {
        names::validate(name)?;
        if parts.peek().is_none() {
            return Ok((p, name));
        }
        p = child(c, p, name).map_err(|e| if matches!(e, Missing) { Path } else { e })?;
        if !node(c, p)?.dir || c.windows(p).is_some_and(|m| m.symlink.is_some()) {
            return Err(Path);
        }
    }
    Err(Invalid)
}
pub fn lookup(c: &Index, path: &str) -> Result<NodeId> {
    if path == "\\" {
        return Ok(ROOT);
    }
    let (p, n) = parent(c, path)?;
    child(c, p, n)
}

pub fn entry(c: &Index, id: NodeId) -> Result<(NodeId, String)> {
    node(c, id)?.link.ok_or(Missing)
}
pub fn list(c: &Index, p: NodeId, marker: &str, limit: usize) -> Result<Vec<(String, NodeId)>> {
    use std::ops::Bound::{Excluded, Unbounded};
    if !node(c, p)?.dir {
        return Err(NotDir);
    }
    c.entries
        .range((Excluded((p, names::key(marker))), Unbounded))
        .take_while(|((parent, _), _)| *parent == p)
        .take(limit.min(4096))
        .map(|(_, &id)| Ok((entry(c, id)?.1, id)))
        .collect()
}
pub fn can_delete(c: &Index, id: NodeId) -> Result<()> {
    if id == ROOT {
        return Err(Denied);
    }
    let n = node(c, id)?;
    n.writable()?;
    if n.dir && !list(c, id, "", 1)?.is_empty() {
        return Err(NotEmpty);
    }
    Ok(())
}
fn orphan(c: &Index, b: &mut Batch, id: NodeId) -> Result<()> {
    can_delete(c, id)?;
    let mut n = node(c, id)?;
    n.link.take().ok_or(Missing)?;
    n.orphan = true;
    b.set(n);
    Ok(())
}
fn touch(c: &Index, b: &mut Batch, p: NodeId, t: i64) -> Result<()> {
    let mut n = node(c, p)?;
    n.generation = n.generation.checked_add(1).ok_or(Full)?;
    n.times[2..].fill(t as u64);
    b.set(n);
    Ok(())
}
/// All handle and namespace decisions are made on the single writer.
pub struct Engine {
    store: Store,
    used: u64,
    handles: HashMap<HandleId, NodeId>,
    next: u64,
    pub clock: fn() -> i64,
    pub hooks: Hooks,
    pub raw: bool,
    pub policy: Policy,
    latched: bool,
}
impl Engine {
    pub fn mount(path: &Path, owner: &[u8]) -> Result<Self> {
        let store = Store::open(path, Some(owner))?;
        Self::start(store)
    }

    pub fn mount_checked(path: &Path, owner: &[u8], uuid: &str) -> Result<Self> {
        let store = Store::open(path, Some(owner))?;
        if store.volume.uuid.to_string() != uuid {
            return Err(Denied);
        }
        Self::start(store)
    }
    #[cfg(debug_assertions)]
    pub fn fixture(path: &Path, owner: &[u8], uuid: &str) -> Result<Self> {
        Self::mount_checked(path, owner, uuid)
    }
    #[cfg(debug_assertions)]
    pub fn arm(&mut self, point: usize, count: usize) {
        self.store.arm(point, count)
    }
    fn start(mut store: Store) -> Result<Self> {
        let report = store.check(!store.volume.clean)?;
        require_volume_space(&store.path, 16 << 20)?;
        store.begin_mount()?;
        store.commit(Batch::default(), false, &Hooks::default())?;
        let mut e = Self {
            store,
            used: report.logical,
            handles: HashMap::new(),
            next: 0,
            clock: now,
            hooks: Hooks::default(),
            raw: false,
            policy: Policy::default(),
            latched: false,
        };
        let ids = e
            .db()
            .nodes
            .values()
            .filter(|n| n.orphan)
            .map(|n| n.id)
            .collect::<Vec<_>>();
        for id in ids {
            e.collect(id)?
        }
        Ok(e)
    }
    pub fn db(&self) -> &Index {
        &self.store.db
    }
    pub fn store(&self) -> &Store {
        &self.store
    }
    pub fn used(&self) -> u64 {
        self.used
    }
    pub fn active(&self) -> usize {
        self.handles.len()
    }
    pub fn latch(&mut self) {
        self.latched = true;
    }
    pub fn healthy(&self) -> Result<()> {
        if self.latched { Err(Latched) } else { Ok(()) }
    }
    pub fn register(&mut self, id: NodeId) -> Result<HandleId> {
        if node(self.db(), id)?.orphan {
            return Err(Missing);
        }
        self.next = self.next.checked_add(1).ok_or(Busy)?;
        let handle = HandleId(self.next);
        self.handles.insert(handle, id);
        Ok(handle)
    }
    pub fn release(&mut self, h: HandleId) -> Result<()> {
        let id = self.handles.remove(&h).ok_or(Missing)?;
        if node(self.db(), id)?.orphan {
            self.collect(id)?
        }
        Ok(())
    }

    fn change<T>(
        &mut self,
        f: impl FnOnce(&Index, &mut Batch, &Volume, &Hooks, i64) -> Result<T>,
    ) -> Result<T> {
        self.healthy()?;
        let mut batch = Batch::default();
        let value = f(
            self.db(),
            &mut batch,
            &self.store.volume,
            &self.hooks,
            (self.clock)(),
        )?;
        // Check the staged, encoded batch before publication. A refusal here
        // leaves the mounted volume healthy and the old root untouched.
        batch.check_space(&self.store.path)?;
        self.hooks.hit(Point::BeforeCommit)?;
        if let Err(error) = self
            .store
            .commit(batch, false, &self.hooks)
            .and_then(|_| self.hooks.hit(Point::AfterCommit))
        {
            self.latch();
            return Err(error);
        }
        Ok(value)
    }
    pub fn create(&mut self, path: &str, dir: bool, attrs: u32) -> Result<NodeId> {
        self.create_with_metadata(path, dir, attrs, None)
    }
    pub fn create_with_metadata(
        &mut self,
        path: &str,
        dir: bool,
        attrs: u32,
        metadata: Option<WindowsMetadata>,
    ) -> Result<NodeId> {
        self.change(|c, b, _, _, t| {
            if c.has_windows_metadata() != metadata.is_some() {
                return Err(Invalid);
            }
            let (p, n) = parent(c, path)?;
            match child(c, p, n) {
                Ok(_) => return Err(Exists),
                Err(Missing) => (),
                Err(e) => return Err(e),
            }

            let id = NodeId(c.last.checked_add(1).ok_or(Full)?);
            let attrs = (attrs & !0x90) | if dir { 16 } else { 32 };
            b.set(Node {
                id,
                dir,
                attrs,
                eof: 0,
                generation: 1,
                times: [t as u64; 4],
                orphan: false,
                link: Some((p, n.to_owned())),
            });
            if let Some(metadata) = metadata {
                b.windows(id, metadata)?;
            }
            touch(c, b, p, t)?;
            Ok(id)
        })
    }
    pub fn update_windows(&mut self, id: NodeId, metadata: WindowsMetadata) -> Result<()> {
        self.change(|c, b, _, _, t| {
            let mut n = node(c, id)?;
            let old = c.windows(id).ok_or(Invalid)?;
            if old.symlink != metadata.symlink
                && (id == ROOT || n.eof != 0 || (n.dir && !list(c, id, "", 1)?.is_empty()))
            {
                return Err(Denied);
            }
            b.windows(id, metadata)?;
            n.times[3] = t as u64;
            n.generation = n.generation.checked_add(1).ok_or(Full)?;
            b.set(n);
            Ok(())
        })
    }
    pub fn basic(&mut self, id: NodeId, attrs: Option<u32>, times: [u64; 4]) -> Result<()> {
        self.change(|c, b, _, _, t| {
            let mut n = node(c, id)?;
            let attrs = attrs.map_or(n.attrs, |a| (a & !0x90) | (n.attrs & 16));
            let mut fields = n.times;
            fields[3] = t as u64;
            for (field, new) in fields.iter_mut().zip(times) {
                if new != 0 && new != u64::MAX {
                    if new > i64::MAX as u64 {
                        return Err(Invalid);
                    }
                    *field = new
                }
            }

            n.attrs = attrs;
            n.times = fields;
            n.generation = n.generation.checked_add(1).ok_or(Full)?;
            b.set(n);
            Ok(())
        })
    }
    pub fn rename(&mut self, id: NodeId, dst: &str, replace: bool) -> Result<()> {
        self.policy.renamed()?;
        if id == ROOT {
            return Err(Denied);
        }
        let old = self.change(|c, b, _, hooks, t| {
            let (src, _) = entry(c, id)?;
            let (p, name) = parent(c, dst)?;
            let mut a = p;
            while a != ROOT {
                if a == id {
                    return Err(Denied);
                }
                a = entry(c, a)?.0
            }
            hooks.hit(Point::BeforeRename)?;
            let old = match child(c, p, name) {
                Ok(target) if target != id => {
                    if !replace {
                        return Err(Exists);
                    }
                    if node(c, target)?.dir || node(c, id)?.dir {
                        return Err(Denied);
                    }
                    orphan(c, b, target)?;
                    Some(target)
                }
                Ok(_) | Err(Missing) => None,
                Err(e) => return Err(e),
            };

            let mut n = node(c, id)?;
            n.link = Some((p, name.to_owned()));
            n.times[3] = t as u64;
            n.generation = n.generation.checked_add(1).ok_or(Full)?;
            b.set(n);
            touch(c, b, src, t)?;
            if p != src {
                touch(c, b, p, t)?
            }
            hooks.hit(Point::AfterRename)?;
            Ok(old)
        })?;
        if let Some(old) = old {
            self.defer_collect(old)
        }
        Ok(())
    }
    pub fn unlink(&mut self, id: NodeId) -> Result<()> {
        self.change(|c, b, _, _, t| {
            let (p, _) = entry(c, id)?;
            orphan(c, b, id)?;
            touch(c, b, p, t)
        })?;
        self.defer_collect(id);
        Ok(())
    }
    fn defer_collect(&mut self, id: NodeId) {
        if let Err(e) = self.collect(id) {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "orphan {} requires inspection: {e}",
                id.0
            );
            self.latch()
        }
    }
    fn collect(&mut self, id: NodeId) -> Result<()> {
        if self.handles.values().any(|i| *i == id) {
            return Ok(());
        }
        let n = node(self.db(), id)?;
        if !n.orphan || id == ROOT {
            return Err(Denied);
        }

        self.change(|_, b, _, _, _| {
            b.cut(id, 0);
            b.remove(id);
            Ok(())
        })?;
        self.used -= n.eof;
        Ok(())
    }
    pub fn flush(&self) -> Result<()> {
        self.healthy()?;
        self.hooks.hit(Point::BeforeCheckpoint)?;
        self.store.flush()?;
        self.hooks.hit(Point::AfterCheckpoint)
    }
    pub fn shutdown(mut self) -> Result<()> {
        if !self.handles.is_empty() {
            return Err(Busy);
        }
        self.flush()?;
        self.store.commit(Batch::default(), true, &self.hooks)?;
        self.hooks.hit(Point::BeforeClose)?;
        self.store.close()?;
        self.hooks.hit(Point::AfterClose)
    }
}
