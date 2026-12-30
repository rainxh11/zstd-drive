//! Caller-serialized, allocation-free file state. Kernel adapters own synchronization,
//! context-table storage, cache-manager operations and filesystem notifications.
use crate::status::{INSUFFICIENT_RESOURCES, INVALID_PARAMETER, Status};

pub const SHARING_VIOLATION: Status = Status(0xc0000043);
pub const DELETE_PENDING: Status = Status(0xc0000056);
pub const FILE_LOCK_CONFLICT: Status = Status(0xc0000054);
pub const RANGE_NOT_LOCKED: Status = Status(0xc000007e);

/// Access and share bits are READ=1, WRITE=2, DELETE=4, after Windows access mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    pub access: u8,
    pub share: u8,
    pub delete_on_close: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleState {
    Open,
    Cleaned,
    Closed,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Handle {
    open: Open,
    node_id: u64,
    state: HandleState,
}
impl Handle {
    pub fn state(&self) -> HandleState {
        self.state
    }
    pub fn open_options(&self) -> Open {
        self.open
    }
}

/// Main-file and named-stream sharing totals, serialized with node state.
#[derive(Default, Debug)]
pub struct CrossShare {
    main_delete: u32,
    stream_deny_delete: u32,
}
impl CrossShare {
    pub fn check(&self, stream: bool, open: Open) -> Result<(), Status> {
        if (stream && self.main_delete != 0 && open.access != 0 && open.share & 4 == 0)
            || (!stream && self.stream_deny_delete != 0 && open.access & 4 != 0)
        {
            return Err(SHARING_VIOLATION);
        }
        let counter = if stream {
            self.stream_deny_delete
        } else {
            self.main_delete
        };
        if Self::counted(stream, open) && counter == u32::MAX {
            return Err(INSUFFICIENT_RESOURCES);
        }
        Ok(())
    }
    fn counted(stream: bool, open: Open) -> bool {
        if stream {
            open.access != 0 && open.share & 4 == 0
        } else {
            open.access & 4 != 0
        }
    }
    /// Call only after the matching node open succeeds under the same lock.
    pub fn opened(&mut self, stream: bool, open: Open) {
        if Self::counted(stream, open) {
            if stream {
                self.stream_deny_delete += 1;
            } else {
                self.main_delete += 1;
            }
        }
    }
    /// Call only after the matching handle cleanup succeeds under the same lock.
    pub fn cleaned(&mut self, stream: bool, open: Open) {
        if Self::counted(stream, open) {
            if stream {
                self.stream_deny_delete -= 1;
            } else {
                self.main_delete -= 1;
            }
        }
    }
    pub fn streams_share_delete(&self) -> bool {
        self.stream_deny_delete == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileInfo {
    pub allocation_size: u64,
    pub file_size: u64,
    pub attributes: u32,
    pub reparse_tag: u32,
    pub creation_time: u64,
    pub last_access_time: u64,
    pub last_write_time: u64,
    pub change_time: u64,
    pub ea_size: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cleanup {
    pub delete: bool,
    pub truncate: Option<u64>,
    pub last_handle: bool,
}

/// Node stays indexed until close, except successful deletion detaches it earlier.
/// The caller must use a unique ID for each simultaneously live node and
/// serialize all state transitions for that node.
#[derive(Debug)]
pub struct Node {
    id: u64,
    pub info: FileInfo,
    pub info_change: u32,
    pub info_expires: u64,
    pub basic_expires: u64,
    pub delete_pending: bool,
    pub truncate_on_close: bool,
    pub indexed: bool,
    pub active: u32,
    pub opens: u32,
    pub handles: u32,
    share_opens: u32,
    access: [u32; 3],
    shared: [u32; 3],
}
impl Node {
    /// Whether all counted data/delete opens permit sharing deletion.
    pub fn all_share_delete(&self) -> bool {
        self.share_opens == self.shared[2]
    }
    pub const fn new(id: u64) -> Self {
        Self {
            id,
            info: FileInfo {
                allocation_size: 0,
                file_size: 0,
                attributes: 0,
                reparse_tag: 0,
                creation_time: 0,
                last_access_time: 0,
                last_write_time: 0,
                change_time: 0,
                ea_size: 0,
            },
            info_change: 0,
            info_expires: 0,
            basic_expires: 0,
            delete_pending: false,
            truncate_on_close: false,
            indexed: true,
            active: 0,
            opens: 0,
            handles: 0,
            share_opens: 0,
            access: [0; 3],
            shared: [0; 3],
        }
    }
    pub fn open(
        &mut self,
        open: Open,
        additional_access: u8,
        writable_section: bool,
    ) -> Result<Handle, Status> {
        if (open.access | open.share | additional_access) & !7 != 0 {
            return Err(INVALID_PARAMETER);
        }
        if self.delete_pending || !self.indexed {
            return Err(DELETE_PENDING);
        }
        if self.active == u32::MAX || self.opens == u32::MAX || self.handles == u32::MAX {
            return Err(INSUFFICIENT_RESOURCES);
        }
        if self.active > 0
            && (writable_section && open.share & 2 == 0 && open.access != 0
                || (open.access | additional_access != 0
                    && (0..3).any(|i| {
                        let bit = 1 << i;
                        (open.access | additional_access) & bit != 0
                            && self.shared[i] != self.share_opens
                            || open.share & bit == 0 && self.access[i] != 0
                    })))
        {
            return Err(SHARING_VIOLATION);
        }
        if open.access != 0 {
            self.share_opens += 1;
            for i in 0..3 {
                let bit = 1 << i;
                self.access[i] += u32::from(open.access & bit != 0);
                self.shared[i] += u32::from(open.share & bit != 0);
            }
        }
        self.active += 1;
        self.opens += 1;
        self.handles += 1;
        Ok(Handle {
            open,
            node_id: self.id,
            state: HandleState::Open,
        })
    }
    /// Prepare the filesystem cleanup request before applying its completion.
    /// POSIX deletion and its one-time state are coordinated by the caller.
    pub fn prepare_cleanup(
        &mut self,
        handle: &Handle,
        posix_delete: bool,
        already_posix_deleted: bool,
    ) -> Result<Cleanup, Status> {
        if handle.node_id != self.id || handle.state != HandleState::Open || self.handles == 0 {
            return Err(INVALID_PARAMETER);
        }
        self.delete_pending |= handle.open.delete_on_close;
        let last = self.handles == 1;
        let delete = !already_posix_deleted && (posix_delete || (last && self.delete_pending));
        Ok(Cleanup {
            delete,
            truncate: (last && !self.delete_pending && self.truncate_on_close)
                .then_some(self.info.file_size),
            last_handle: last,
        })
    }
    /// Called after filesystem cleanup completes. `deleted` must reflect actual deletion.
    pub fn cleanup(
        &mut self,
        handle: &mut Handle,
        deleted: bool,
        unit: u64,
    ) -> Result<Cleanup, Status> {
        if handle.node_id != self.id
            || handle.state != HandleState::Open
            || self.handles == 0
            || unit == 0
        {
            return Err(INVALID_PARAMETER);
        }
        let pending = self.delete_pending || handle.open.delete_on_close;
        let last = self.handles == 1;
        let size = if last && pending {
            0
        } else {
            self.info.file_size
        };
        let alloc = if last && (pending || self.truncate_on_close) {
            Some(round(size, unit)?)
        } else {
            None
        };
        self.delete_pending = pending;
        if handle.open.access != 0 {
            self.share_opens -= 1;
            for i in 0..3 {
                let bit = 1 << i;
                self.access[i] -= u32::from(handle.open.access & bit != 0);
                self.shared[i] -= u32::from(handle.open.share & bit != 0);
            }
        }
        self.handles -= 1;
        if deleted {
            self.indexed = false;
            self.opens = 0;
        }
        if let Some(alloc) = alloc {
            self.info.file_size = size;
            self.info.allocation_size = alloc;
        }
        if last {
            self.truncate_on_close = false;
        }
        handle.state = HandleState::Cleaned;
        Ok(Cleanup {
            delete: pending && last,
            truncate: alloc.map(|_| size),
            last_handle: last,
        })
    }
    pub fn close(&mut self, handle: &mut Handle, unit: u64) -> Result<bool, Status> {
        if handle.node_id != self.id || handle.state == HandleState::Closed || self.active == 0 {
            return Err(INVALID_PARAMETER);
        }
        if handle.state == HandleState::Open {
            self.cleanup(handle, false, unit)?;
        }
        if self.opens > 0 {
            self.opens -= 1;
            if self.opens == 0 {
                self.indexed = false;
            }
        }
        self.active -= 1;
        handle.state = HandleState::Closed;
        Ok(!self.indexed)
    }
    pub fn set_info(
        &mut self,
        mut info: FileInfo,
        unit: u64,
        expires: u64,
        truncate: bool,
    ) -> Result<(), Status> {
        info.allocation_size = round(info.allocation_size.max(info.file_size), unit)?;
        if truncate
            && (info.file_size != self.info.file_size
                || info.allocation_size != self.info.allocation_size)
        {
            self.truncate_on_close = true;
        }
        self.info = info;
        self.info_expires = expires;
        self.basic_expires = expires;
        self.info_change = self.info_change.wrapping_add(1);
        Ok(())
    }
    pub fn try_set_info(
        &mut self,
        version: u32,
        info: FileInfo,
        unit: u64,
        expires: u64,
    ) -> Result<bool, Status> {
        if version != self.info_change {
            return Ok(false);
        }
        self.set_info(info, unit, expires, false)?;
        Ok(true)
    }
    pub fn valid_info(&self, now: u64) -> Option<FileInfo> {
        (self.info_expires != 0 && now < self.info_expires).then_some(self.info)
    }
    pub fn invalidate_info(&mut self) {
        self.info_expires = 0;
        self.basic_expires = 0;
    }
}
fn round(size: u64, unit: u64) -> Result<u64, Status> {
    if unit == 0 {
        return Err(INVALID_PARAMETER);
    }
    let rem = size % unit;
    if rem == 0 {
        Ok(size)
    } else {
        size.checked_add(unit - rem).ok_or(INVALID_PARAMETER)
    }
}

/// The caller must maintain these slots under the same lock as the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteLock {
    pub owner: u64,
    pub key: u32,
    pub start: u64,
    pub end: u64,
    pub exclusive: bool,
}
pub struct ByteLocks<'a> {
    slots: &'a mut [Option<ByteLock>],
}
impl<'a> ByteLocks<'a> {
    pub fn new(slots: &'a mut [Option<ByteLock>]) -> Self {
        Self { slots }
    }
    pub fn lock(
        &mut self,
        owner: u64,
        key: u32,
        start: u64,
        length: u64,
        exclusive: bool,
    ) -> Result<(), Status> {
        let end = start
            .checked_add(length)
            .filter(|_| length != 0)
            .ok_or(INVALID_PARAMETER)?;
        if self
            .slots
            .iter()
            .flatten()
            .any(|l| start < l.end && l.start < end && (exclusive || l.exclusive))
        {
            return Err(FILE_LOCK_CONFLICT);
        }
        let slot = self
            .slots
            .iter_mut()
            .find(|s| s.is_none())
            .ok_or(INSUFFICIENT_RESOURCES)?;
        *slot = Some(ByteLock {
            owner,
            key,
            start,
            end,
            exclusive,
        });
        Ok(())
    }
    pub fn permits(&self, owner: u64, key: u32, start: u64, length: u64, write: bool) -> bool {
        let Some(end) = start.checked_add(length) else {
            return false;
        };
        length == 0
            || !self.slots.iter().flatten().any(|l| {
                start < l.end
                    && l.start < end
                    && (l.owner != owner || l.key != key)
                    && (write || l.exclusive)
            })
    }
    pub fn unlock(&mut self, owner: u64, key: u32, start: u64, length: u64) -> Result<(), Status> {
        let end = start
            .checked_add(length)
            .filter(|_| length != 0)
            .ok_or(INVALID_PARAMETER)?;
        let slot = self
            .slots
            .iter_mut()
            .find(|s| {
                s.is_some_and(|l| {
                    l.owner == owner && l.key == key && l.start == start && l.end == end
                })
            })
            .ok_or(RANGE_NOT_LOCKED)?;
        *slot = None;
        Ok(())
    }
    pub fn unlock_all(&mut self, owner: u64, key: Option<u32>) {
        for s in self.slots.iter_mut() {
            if s.is_some_and(|l| l.owner == owner && key.is_none_or(|k| k == l.key)) {
                *s = None;
            }
        }
    }
}

/// Indexed metadata records own their payload until all references are released.
/// Invalidation removes lookup visibility immediately; retired slots are retained.
pub struct CacheSlot<T> {
    item: Option<CacheItem<T>>,
}
impl<T> CacheSlot<T> {
    pub const EMPTY: Self = Self { item: None };
}
struct CacheItem<T> {
    id: u64,
    expires: u64,
    refs: u32,
    indexed: bool,
    value: T,
}
pub struct MetaCache<'a, T> {
    slots: &'a mut [CacheSlot<T>],
    capacity: usize,
    next: u64,
}
impl<'a, T> MetaCache<'a, T> {
    pub fn new(slots: &'a mut [CacheSlot<T>], capacity: usize) -> Result<Self, Status> {
        if capacity > slots.len() || slots.iter().any(|s| s.item.is_some()) {
            return Err(INVALID_PARAMETER);
        }
        Ok(Self {
            slots,
            capacity,
            next: 0,
        })
    }
    pub fn insert(&mut self, value: T, expires: u64) -> Result<u64, (Status, T)> {
        if self.capacity == 0 {
            return Err((INSUFFICIENT_RESOURCES, value));
        }
        let count = self
            .slots
            .iter()
            .filter(|s| s.item.as_ref().is_some_and(|i| i.indexed))
            .count();
        // Do not discard a live entry until a usable slot and ID are known.
        let free = self.slots.iter().position(|s| s.item.is_none());
        let victim = (count >= self.capacity)
            .then(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .filter_map(|(n, s)| s.item.as_ref().filter(|i| i.indexed).map(|i| (n, i.id)))
                    .min_by_key(|x| x.1)
                    .map(|x| x.0)
            })
            .flatten();
        let dest =
            free.or_else(|| victim.filter(|&i| self.slots[i].item.as_ref().unwrap().refs == 0));
        let Some(dest) = dest else {
            return Err((INSUFFICIENT_RESOURCES, value));
        };
        let mut id = self.next;
        loop {
            id = if id == u64::MAX { 1 } else { id + 1 };
            if !self
                .slots
                .iter()
                .any(|s| s.item.as_ref().is_some_and(|i| i.id == id))
            {
                break;
            }
            if id == self.next {
                return Err((INSUFFICIENT_RESOURCES, value));
            }
        }
        if let Some(v) = victim {
            self.retire(v);
        }
        self.next = id;
        self.slots[dest].item = Some(CacheItem {
            id,
            expires,
            refs: 0,
            indexed: true,
            value,
        });
        Ok(id)
    }
    fn retire(&mut self, slot: usize) {
        let i = self.slots[slot].item.as_mut().unwrap();
        i.indexed = false;
        if i.refs == 0 {
            self.slots[slot].item = None;
        }
    }
    pub fn reference(&mut self, id: u64) -> Option<&T> {
        let i = self
            .slots
            .iter_mut()
            .filter_map(|s| s.item.as_mut())
            .find(|i| i.indexed && i.id == id)?;
        i.refs = i.refs.checked_add(1)?;
        Some(&i.value)
    }
    pub fn release(&mut self, id: u64) -> bool {
        let Some(slot) = self
            .slots
            .iter_mut()
            .find(|s| s.item.as_ref().is_some_and(|i| i.id == id && i.refs > 0))
        else {
            return false;
        };
        let item = slot.item.as_mut().unwrap();
        item.refs -= 1;
        if item.refs == 0 && !item.indexed {
            slot.item = None;
        }
        true
    }
    pub fn invalidate(&mut self, id: u64) -> bool {
        let Some(n) = self
            .slots
            .iter()
            .position(|s| s.item.as_ref().is_some_and(|i| i.indexed && i.id == id))
        else {
            return false;
        };
        self.retire(n);
        true
    }
    pub fn expire(&mut self, now: u64) {
        for n in 0..self.slots.len() {
            if self.slots[n]
                .item
                .as_ref()
                .is_some_and(|i| i.indexed && i.expires <= now)
            {
                self.retire(n);
            }
        }
    }
}

/// A name-indexed table; values remain caller-owned when removed.
pub struct ContextSlot<N, T>(Option<(N, T)>);
impl<N, T> ContextSlot<N, T> {
    pub const EMPTY: Self = Self(None);
}
pub struct ContextTable<'a, N, T> {
    slots: &'a mut [ContextSlot<N, T>],
}
impl<'a, N: Eq, T> ContextTable<'a, N, T> {
    pub fn new(slots: &'a mut [ContextSlot<N, T>]) -> Self {
        Self { slots }
    }
    pub fn get(&self, name: &N) -> Option<&T> {
        self.slots
            .iter()
            .filter_map(|s| s.0.as_ref())
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }
    pub fn get_mut(&mut self, name: &N) -> Option<&mut T> {
        self.slots
            .iter_mut()
            .filter_map(|s| s.0.as_mut())
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }
    pub fn insert(&mut self, name: N, value: T) -> Result<(), (N, T)> {
        if self.get(&name).is_some() {
            return Err((name, value));
        }
        let Some(slot) = self.slots.iter_mut().find(|s| s.0.is_none()) else {
            return Err((name, value));
        };
        slot.0 = Some((name, value));
        Ok(())
    }
    pub fn remove(&mut self, name: &N) -> Option<(N, T)> {
        self.slots
            .iter_mut()
            .find(|s| s.0.as_ref().is_some_and(|(n, _)| n == name))?
            .0
            .take()
    }
    /// Name comparison and any subtree/stream rename checks are the caller's responsibility.
    pub fn rename(&mut self, old: &N, new: N) -> Result<N, N> {
        if self.get(&new).is_some() {
            return Err(new);
        }
        let Some((name, _)) = self
            .slots
            .iter_mut()
            .filter_map(|s| s.0.as_mut())
            .find(|(n, _)| n == old)
        else {
            return Err(new);
        };
        Ok(core::mem::replace(name, new))
    }
}

/// Logical resource accounting, serialized by the caller. Actual waiting and
/// thread ownership must be implemented by the kernel resource adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Shared,
    Exclusive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceGrant {
    pub owner: u64,
    pub mode: Mode,
    pub depth: u32,
}
pub struct Resource<'a> {
    grants: &'a mut [Option<ResourceGrant>],
}
impl<'a> Resource<'a> {
    pub fn new(grants: &'a mut [Option<ResourceGrant>]) -> Self {
        Self { grants }
    }
    pub fn acquire(&mut self, owner: u64, mode: Mode) -> Result<(), Status> {
        if self
            .grants
            .iter()
            .flatten()
            .any(|g| g.owner != owner && (mode == Mode::Exclusive || g.mode == Mode::Exclusive))
        {
            return Err(FILE_LOCK_CONFLICT);
        }
        if let Some(g) = self.grants.iter_mut().flatten().find(|g| g.owner == owner) {
            // Shared to exclusive conversion requires explicit release/reacquire.
            if g.mode != mode {
                return Err(INVALID_PARAMETER);
            }
            g.depth = g.depth.checked_add(1).ok_or(INSUFFICIENT_RESOURCES)?;
            return Ok(());
        }
        let slot = self
            .grants
            .iter_mut()
            .find(|g| g.is_none())
            .ok_or(INSUFFICIENT_RESOURCES)?;
        *slot = Some(ResourceGrant {
            owner,
            mode,
            depth: 1,
        });
        Ok(())
    }
    pub fn downgrade(&mut self, owner: u64) -> Result<(), Status> {
        let grant = self
            .grants
            .iter_mut()
            .flatten()
            .find(|g| g.owner == owner && g.mode == Mode::Exclusive)
            .ok_or(INVALID_PARAMETER)?;
        grant.mode = Mode::Shared;
        Ok(())
    }
    pub fn release(&mut self, owner: u64) -> Result<(), Status> {
        let slot = self
            .grants
            .iter_mut()
            .find(|s| s.is_some_and(|g| g.owner == owner))
            .ok_or(INVALID_PARAMETER)?;
        let grant = slot.as_mut().unwrap();
        grant.depth -= 1;
        if grant.depth == 0 {
            *slot = None;
        }
        Ok(())
    }
}
