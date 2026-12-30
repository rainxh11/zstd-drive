//! Native file-node resources and cache callbacks. Objects must be nonpaged and
//! remain at stable addresses from initialization until teardown.
use crate::{dispatch, wdk::*};
use core::{
    ffi::c_void,
    mem, ptr,
    sync::atomic::{AtomicPtr, AtomicU32, Ordering},
};

pub const MAIN: u8 = 1;
pub const PAGING: u8 = 2;
pub const FULL: u8 = MAIN | PAGING;
const CACHE_TOP: usize = 2;
const MOD_WRITE_TOP: usize = 3;
const STATUS_CANT_WAIT: i32 = 0xc00000d8u32 as i32;

/// This storage and its resources must be allocated from nonpaged pool.
#[repr(C)]
pub struct NativeResources {
    pub main: ERESOURCE,
    pub paging: ERESOURCE,
    pub mutex: FAST_MUTEX,
}
/// The header is the first member because FILE_OBJECT.FsContext is an FCB.
#[repr(C)]
pub struct NativeFileNode {
    pub header: FSRTL_ADVANCED_FCB_HEADER,
    pub nonpaged: *mut NativeResources,
    /// Named streams reference their main node's resources; keep that node alive.
    pub main_file: *mut NativeFileNode,
    context_table: *mut NativeContextTable,
    references: AtomicU32,
    /// Mutable only with the context-table lock held; size/cache fields also
    /// require the node's main resource as dictated by the operation.
    pub state: winfsp_driver::nodes::Node,
    /// Cross-stream share counts on the main node; protected by the table lock.
    cross_share: winfsp_driver::nodes::CrossShare,
    pub file_lock: FILE_LOCK,
    /// Successful EA modifications invalidate pending enumerations under the main resource.
    pub ea_generation: u32,
    pub is_directory: bool,
    /// Set only under the main resource after native lock/oplock, metadata,
    /// and cache-map integration has established the fast-I/O invariants.
    pub fast_cache_ready: bool,
    fast_info: winfsp_driver::nodes::FileInfo,
    fast_info_expiration: u64,
    cc_flush_top: PIRP,
    cc_flush_flags: u8,
    pub create_section: bool,
}
fn fast_snapshot_expiration(stream: bool, expiration: u64) -> u64 {
    if stream { 0 } else { expiration }
}
/// Publish a coherent metadata snapshot for fast queries. It must be refreshed
/// or invalidated on metadata or directory changes. Delete-pending is read
/// separately under the context-table lock; the final argument is retained
/// for callers that publish a full state snapshot.
/// # Safety
/// The node is live and held exclusively through its main resource; all
/// snapshot readers and writers use that resource. Expiration is interrupt time
/// in 100ns units and the caller keeps the snapshot coherent until expiration.
pub unsafe fn publish_fast_info(
    node: *mut NativeFileNode,
    info: winfsp_driver::nodes::FileInfo,
    expiration: u64,
    directory: bool,
    _delete_pending: bool,
) {
    // SAFETY: caller holds the node main resource exclusively.
    unsafe {
        (*node).fast_info = info;
        // A stream's basic attributes and times belong to its main file.
        // Until a snapshot covers both nodes atomically, force fast queries
        // to use the regular path, which merges the current main metadata.
        (*node).fast_info_expiration =
            fast_snapshot_expiration(!(*node).main_file.is_null(), expiration);
        (*node).is_directory = directory;
    }
}
/// Invalidate fast metadata before modifying information it represents.
/// # Safety
/// Caller holds the live node main resource exclusively.
pub unsafe fn invalidate_fast_info(node: *mut NativeFileNode) {
    // SAFETY: caller exclusively owns the main resource.
    unsafe {
        (*node).fast_info_expiration = 0;
    }
}
const _: () = {
    assert!(mem::offset_of!(NativeFileNode, header) == 0);
    assert!(mem::size_of::<FSRTL_COMMON_FCB_HEADER>() == 48);
    assert!(mem::size_of::<FSRTL_ADVANCED_FCB_HEADER>() == 120);
    assert!(mem::offset_of!(FSRTL_ADVANCED_FCB_HEADER, FastMutex) == 48);
};

/// Initialize zeroable, pinned storage. On failure no initialized resources remain.
///
/// # Safety
/// The caller owns storage, keeps it nonpaged and serializes publication.
pub unsafe fn initialize(node: *mut NativeFileNode, resources: *mut NativeResources) -> NTSTATUS {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        ptr::write_bytes(node, 0, 1);
        ptr::write_bytes(resources, 0, 1);
        let st = ExInitializeResourceLite(ptr::addr_of_mut!((*resources).main));
        if st < 0 {
            return st;
        }
        let st = ExInitializeResourceLite(ptr::addr_of_mut!((*resources).paging));
        if st < 0 {
            ExDeleteResourceLite(ptr::addr_of_mut!((*resources).main));
            return st;
        }
        (*resources).mutex.Count = 1;
        KeInitializeEvent(
            ptr::addr_of_mut!((*resources).mutex.Event),
            _EVENT_TYPE_SynchronizationEvent,
            0,
        );
        (*node).nonpaged = resources;
        (*node).references.store(1, Ordering::Relaxed);
        ptr::write(
            ptr::addr_of_mut!((*node).state),
            winfsp_driver::nodes::Node::new(node.addr() as u64),
        );
        let h = ptr::addr_of_mut!((*node).header);
        let common = h.cast::<FSRTL_COMMON_FCB_HEADER>();
        (*common).NodeTypeCode = 0x425a;
        (*common).NodeByteSize = mem::size_of::<NativeFileNode>() as i16;
        (*common).IsFastIoPossible = 2; // FastIoIsQuestionable
        (*common).Resource = ptr::addr_of_mut!((*resources).main);
        (*common).PagingIoResource = ptr::addr_of_mut!((*resources).paging);
        (*common).ValidDataLength.QuadPart = i64::MAX;
        (*common).Flags |= 0x40;
        (*common).Flags2 |= 0x02;
        (*common).set_Version(5);
        (*h).FastMutex = ptr::addr_of_mut!((*resources).mutex);
        let list = ptr::addr_of_mut!((*h).FilterContexts);
        (*list).Flink = list;
        (*list).Blink = list;
        FsRtlInitializeFileLock(ptr::addr_of_mut!((*node).file_lock), None, None);
        FsRtlInitializeOplock(ptr::addr_of_mut!((*h).__bindgen_anon_1.Oplock));
        0
    }
}
/// Reference a node while an existing reference or table lock protects it.
/// # Safety
/// `node` points to a live initialized node protected from concurrent freeing.
pub unsafe fn reference(node: *mut NativeFileNode) -> bool {
    // SAFETY: the caller protects the allocation during the atomic operation.
    unsafe {
        (*node)
            .references
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n != 0 && n != u32::MAX).then(|| n + 1)
            })
            .is_ok()
    }
}
/// Release one reference, returning true to its sole final owner, who must
/// tear down the FCB and free storage after all callbacks have quiesced.
/// # Safety
/// `node` is live and the caller owns a reference that has not been released.
pub unsafe fn dereference(node: *mut NativeFileNode) -> bool {
    // SAFETY: caller's reference protects this allocation until decrement.
    unsafe {
        (*node).references.fetch_sub(1, Ordering::Release) == 1 && {
            core::sync::atomic::fence(Ordering::Acquire);
            true
        }
    }
}
/// An open descriptor holds one node reference, released exactly once on close.
/// It must remain nonpaged and pinned while a FILE_OBJECT can access it.
#[repr(C)]
pub struct NativeDescriptor {
    node: AtomicPtr<NativeFileNode>,
    pub user_context: u64,
    pub user_context2: u64,
}
impl NativeDescriptor {
    /// Test identity while the descriptor and a node reference are held.
    /// This does not acquire an additional reference.
    pub fn references_node(&self, node: *mut NativeFileNode) -> bool {
        !node.is_null() && self.node.load(Ordering::Acquire) == node
    }
    /// Construct a descriptor referencing an already-published live node.
    /// # Safety
    /// `node` is protected by an existing reference or context-table lock.
    pub unsafe fn new(
        node: *mut NativeFileNode,
        user_context: u64,
        user_context2: u64,
    ) -> Option<Self> {
        // SAFETY: caller protects node while acquiring the new reference.
        if node.is_null() || !unsafe { reference(node) } {
            return None;
        }
        Some(Self {
            node: AtomicPtr::new(node),
            user_context,
            user_context2,
        })
    }
    /// Close once and return the node only if this releases the final reference.
    /// # Safety
    /// Descriptor remains alive, no operation still uses the FILE_OBJECT, and
    /// caller performs final teardown if a nonnull node is returned.
    pub unsafe fn close(&self) -> *mut NativeFileNode {
        let node = self.node.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: nonnull pointer is the descriptor's unique owned reference.
        if !node.is_null() && unsafe { dereference(node) } {
            node
        } else {
            ptr::null_mut()
        }
    }
}
/// Construct test-only inert state without calling kernel DDIs. It must never
/// be passed to resource, lock, cache or teardown functions.
#[cfg(test)]
pub fn fixture_node() -> NativeFileNode {
    // SAFETY: WDK FCB and FILE_LOCK fields contain integer/nullable pointer
    // representations for which zero is valid; this object is never registered.
    let mut node: NativeFileNode = unsafe { mem::zeroed() };
    node.references.store(1, Ordering::Relaxed);
    node.state = winfsp_driver::nodes::Node::new(1);
    let common = ptr::addr_of_mut!(node.header).cast::<FSRTL_COMMON_FCB_HEADER>();
    // SAFETY: common is the WDK common-header prefix of this local FCB.
    unsafe {
        (*common).NodeTypeCode = 0x425a;
    }
    node
}
/// # Safety
/// Caller has detached the node, stopped callbacks and drained all resource owners.
pub unsafe fn destroy(node: *mut NativeFileNode) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        FsRtlUninitializeOplock(ptr::addr_of_mut!((*node).header.__bindgen_anon_1.Oplock));
        FsRtlUninitializeFileLock(ptr::addr_of_mut!((*node).file_lock));
        FsRtlTeardownPerStreamContexts(ptr::addr_of_mut!((*node).header));
        let r = (*node).nonpaged;
        ExDeleteResourceLite(ptr::addr_of_mut!((*r).paging));
        ExDeleteResourceLite(ptr::addr_of_mut!((*r).main));
        (*node).nonpaged = ptr::null_mut();
    }
}
/// Install the driver's lock IRP completion routine before publishing the node.
/// # Safety
/// Node is initialized, exclusively owned, not yet published, and no file-lock
/// request has started. The routine remains valid until node teardown.
pub unsafe fn set_lock_completion(
    node: *mut NativeFileNode,
    completion: PCOMPLETE_LOCK_IRP_ROUTINE,
) {
    // SAFETY: caller has exclusive ownership before any file-lock use.
    unsafe {
        (*node).file_lock.CompleteLockIrpRoutine = completion;
    }
}

/// Submit an IRP to FsRtl after the caller has performed the oplock check.
/// FsRtl and the configured completion callback own completion on success or
/// pending. A raised exception is reported for the caller to complete.
/// # Safety
/// Node and IRP are live; a completion routine is installed; the caller holds
/// the main resource shared and obeys the FsRtlProcessFileLock IRQL contract.
#[cfg(not(test))]
pub unsafe fn process_file_lock(
    node: *mut NativeFileNode,
    irp: PIRP,
) -> Result<NTSTATUS, winfsp_driver::status::Status> {
    // SAFETY: caller supplies the synchronized live node and valid IRP.
    unsafe {
        crate::seh::guarded::FsRtlProcessFileLock(
            ptr::addr_of_mut!((*node).file_lock),
            irp,
            node.cast(),
        )
    }
}
unsafe fn root(node: *mut NativeFileNode) -> *mut NativeFileNode {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        if (*node).main_file.is_null() {
            node
        } else {
            (*node).main_file
        }
    }
}
/// # Safety
/// The caller is in a file-system critical region and must match acquisitions
/// to releases on the correct thread (or explicitly transfer ownership).
pub unsafe fn acquire(
    node: *mut NativeFileNode,
    mut flags: u8,
    exclusive: bool,
    wait: bool,
) -> bool {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        let node = root(node);
        let r = (*node).nonpaged;
        let irp = dispatch::owned_top();
        let valid = !irp.is_null();
        if valid {
            flags &= !dispatch::top_flags(irp);
        }
        let take = |res: *mut ERESOURCE| {
            if exclusive {
                ExAcquireResourceExclusiveLite(res, wait as u8)
            } else {
                ExAcquireResourceSharedLite(res, wait as u8)
            }
        };
        if flags & MAIN != 0 && take(ptr::addr_of_mut!((*r).main)) == 0 {
            return false;
        }
        if flags & PAGING != 0 && take(ptr::addr_of_mut!((*r).paging)) == 0 {
            if flags & MAIN != 0 {
                ExReleaseResourceLite(ptr::addr_of_mut!((*r).main));
            }
            return false;
        }
        if valid {
            dispatch::set_local_flags(irp, dispatch::local_flags(irp) | flags);
        }
        true
    }
}
/// # Safety
/// The node is live and the current owner holds the selected resources.
pub unsafe fn release(node: *mut NativeFileNode, mut flags: u8) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        let node = root(node);
        let r = (*node).nonpaged;
        let irp = dispatch::owned_top();
        let valid = !irp.is_null();
        if valid {
            flags &= !dispatch::top_flags(irp);
        }
        if flags & PAGING != 0 {
            ExReleaseResourceLite(ptr::addr_of_mut!((*r).paging));
        }
        if flags & MAIN != 0 {
            ExReleaseResourceLite(ptr::addr_of_mut!((*r).main));
        }
        if valid {
            dispatch::set_local_flags(irp, dispatch::local_flags(irp) & !flags & FULL);
        }
    }
}
/// # Safety
/// The node is live and the current thread holds the selected resources exclusively.
pub unsafe fn downgrade(node: *mut NativeFileNode, mut flags: u8) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        let irp = dispatch::owned_top();
        if !irp.is_null() {
            flags &= !dispatch::top_flags(irp);
        }
        let r = (*root(node)).nonpaged;
        if flags & PAGING != 0 {
            ExConvertExclusiveToSharedLite(ptr::addr_of_mut!((*r).paging));
        }
        if flags & MAIN != 0 {
            ExConvertExclusiveToSharedLite(ptr::addr_of_mut!((*r).main));
        }
    }
}
unsafe fn node(file: PFILE_OBJECT) -> *mut NativeFileNode {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe { (*file).FsContext.cast() }
}
unsafe extern "C" fn check(
    _: PFILE_OBJECT,
    _: PLARGE_INTEGER,
    _: ULONG,
    _: BOOLEAN,
    _: ULONG,
    _: BOOLEAN,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
// These callbacks delegate to the IRP path until their native implementations
// and metadata/context-table lifetime integration are available.
#[cfg(test)]
unsafe extern "C" fn transfer_fallback(
    _: PFILE_OBJECT,
    _: PLARGE_INTEGER,
    _: ULONG,
    _: BOOLEAN,
    _: ULONG,
    _: PVOID,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
// A cache miss can synchronously dispatch a paging read while Fast I/O holds
// MAIN. The child may transfer PAGING to a completion token, never MAIN.
// A nested Fast I/O callback must leave its parent's top-level packet alone.
struct FastIoScope<F: Fn(PIRP)>(F);
impl<F: Fn(PIRP)> FastIoScope<F> {
    fn enter(previous: PIRP, set: F) -> Option<Self> {
        if !previous.is_null() {
            return None;
        }
        set(winfsp_driver::irp::FAST_IO as PIRP);
        Some(Self(set))
    }
}
impl<F: Fn(PIRP)> Drop for FastIoScope<F> {
    fn drop(&mut self) {
        (self.0)(ptr::null_mut());
    }
}

#[test]
fn fast_io_paging_grant_excludes_the_outer_main_lock() {
    use core::cell::Cell;
    let top = Cell::new(ptr::null_mut());
    for major in [3, 4] {
        let scope = FastIoScope::enter(top.get(), |v| top.set(v)).unwrap();
        assert!(FastIoScope::enter(top.get(), |v| top.set(v)).is_none());
        // SAFETY: local zeroed WDK records with a live stack. Marker
        // propagation does not invoke the OS or access a file object.
        unsafe {
            let mut packet: IRP = mem::zeroed();
            let mut stack: IO_STACK_LOCATION = mem::zeroed();
            stack.MajorFunction = major;
            packet
                .Tail
                .Overlay
                .__bindgen_anon_2
                .__bindgen_anon_1
                .CurrentStackLocation = &mut stack;
            packet.Flags = IRP_PAGING_IO;
            dispatch::slot(&mut packet).write(15usize as PVOID);
            dispatch::enter_packet(&mut packet, top.get(), 0x10000);
            assert_eq!(FULL & !dispatch::top_flags(&mut packet), PAGING);
            assert_eq!(dispatch::local_flags(&mut packet), 0);
        }
        drop(scope);
        assert!(top.get().is_null());
    }
    top.set(0x10000usize as PIRP);
    assert!(FastIoScope::enter(top.get(), |v| top.set(v)).is_none());
    assert_eq!(top.get().addr(), 0x10000);
}

#[cfg(not(test))]
unsafe fn fast_transfer(
    file: PFILE_OBJECT,
    offset: PLARGE_INTEGER,
    length: ULONG,
    wait: BOOLEAN,
    buffer: PVOID,
    iosb: PIO_STATUS_BLOCK,
    write: bool,
) -> BOOLEAN {
    // SAFETY: WDK owns the callback arguments; resources and Cc calls are
    // protected by the file-system critical region and live FILE_OBJECT.
    unsafe {
        if file.is_null() || offset.is_null() || iosb.is_null() {
            return 0;
        }
        let n = node(file);
        if n.is_null() {
            return 0;
        }
        let common = ptr::addr_of_mut!((*n).header).cast::<FSRTL_COMMON_FCB_HEADER>();
        if (*common).NodeTypeCode != 0x425a
            || (*common).NodeByteSize != mem::size_of::<crate::file::OwnedFileNode>() as i16
        {
            return 0;
        }
        let off = (*offset).QuadPart;
        if off < 0
            || (*file).Flags & FO_CACHE_SUPPORTED == 0
            || (write && (*file).Flags & FO_WRITE_THROUGH != 0)
        {
            return 0;
        }
        if !IoGetTopLevelIrp().is_null() {
            return 0;
        }
        KeEnterCriticalRegion();
        if write && length != 0 {
            // Validate type and cache readiness before invoking Cc; release the
            // grant before Cc can wait, then recheck after exclusive acquire.
            if !acquire(n, MAIN, false, wait != 0) {
                KeLeaveCriticalRegion();
                return 0;
            }
            let eligible =
                !(*n).is_directory && (*n).fast_cache_ready && !(*file).PrivateCacheMap.is_null();
            release(n, MAIN);
            if !eligible
                || CcCanIWrite(file, length, wait, 0) == 0
                || CcCopyWriteWontFlush(file, offset, length) == 0
            {
                KeLeaveCriticalRegion();
                return 0;
            }
        }
        if !acquire(n, MAIN, write, wait != 0) {
            KeLeaveCriticalRegion();
            return 0;
        }
        if (*n).is_directory {
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 0;
        }
        if length == 0 {
            (*iosb).__bindgen_anon_1.Status = 0;
            (*iosb).Information = 0;
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 1;
        }
        if !(*n).fast_cache_ready
            || (*file).PrivateCacheMap.is_null()
            || (*n).file_lock.FastIoIsQuestionable != 0
            || FsRtlOplockIsFastIoPossible(ptr::addr_of_mut!((*n).header.__bindgen_anon_1.Oplock))
                == 0
        {
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 0;
        }
        let size = (*common).FileSize.QuadPart;
        if size < 0 {
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 0;
        }
        let end = off.checked_add(length as i64);
        if end.is_none() || (write && end.unwrap() > size) {
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 0;
        }
        (*iosb).__bindgen_anon_1.Status = 0;
        (*iosb).Information = 0;
        if !write && off >= size && length != 0 {
            (*iosb).__bindgen_anon_1.Status = 0xc0000011u32 as i32;
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 1;
        }
        let count = if write {
            length
        } else {
            (size - off).max(0).min(length as i64) as u32
        };
        let result = {
            // Only advertise MAIN while we actually hold it. Both the normal
            // and guarded exception paths restore the marker before release.
            let Some(_scope) = FastIoScope::enter(IoGetTopLevelIrp(), |v| IoSetTopLevelIrp(v))
            else {
                release(n, MAIN);
                KeLeaveCriticalRegion();
                return 0;
            };
            if write {
                crate::seh::guarded::CcCopyWrite(file, offset, count, wait, buffer)
            } else {
                crate::seh::guarded::CcCopyRead(file, offset, count, wait, buffer, iosb)
            }
        };
        let done = match result {
            Ok(0) => false,
            Ok(_) => {
                if write {
                    (*file).Flags |= FO_FILE_MODIFIED;
                    (*iosb).Information = count as u64;
                } else {
                    (*file).Flags |= FO_FILE_FAST_IO_READ;
                }
                (*file).CurrentByteOffset.QuadPart = off + count as i64;
                true
            }
            Err(status) => {
                (*iosb).__bindgen_anon_1.Status = status.0 as i32;
                (*iosb).Information = 0;
                !write
            }
        };
        release(n, MAIN);
        KeLeaveCriticalRegion();
        done as u8
    }
}
#[cfg(not(test))]
unsafe extern "C" fn fast_read(
    file: PFILE_OBJECT,
    offset: PLARGE_INTEGER,
    length: ULONG,
    wait: BOOLEAN,
    _: ULONG,
    buffer: PVOID,
    iosb: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies a live FILE_OBJECT and callback arguments.
    unsafe { fast_transfer(file, offset, length, wait, buffer, iosb, false) }
}
#[cfg(not(test))]
unsafe extern "C" fn fast_write(
    file: PFILE_OBJECT,
    offset: PLARGE_INTEGER,
    length: ULONG,
    wait: BOOLEAN,
    _: ULONG,
    buffer: PVOID,
    iosb: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies a live FILE_OBJECT and callback arguments.
    unsafe { fast_transfer(file, offset, length, wait, buffer, iosb, true) }
}
#[cfg(test)]
unsafe extern "C" fn basic_fallback(
    _: PFILE_OBJECT,
    _: BOOLEAN,
    _: PFILE_BASIC_INFORMATION,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
fn encode_fast_query(
    class: u32,
    info: winfsp_driver::nodes::FileInfo,
    directory: bool,
    delete_pending: bool,
    out: &mut [u8],
) -> Result<usize, winfsp_driver::status::Status> {
    let wire = winfsp_driver::ops::FileInfo {
        attributes: info.attributes,
        reparse_tag: info.reparse_tag,
        allocation_size: info.allocation_size,
        file_size: info.file_size,
        creation_time: info.creation_time,
        last_access_time: info.last_access_time,
        last_write_time: info.last_write_time,
        change_time: info.change_time,
        index_number: 0,
        hard_links: 1,
        ea_size: info.ea_size,
    };
    let state = winfsp_driver::ops::FileState {
        index_number: 0,
        delete_pending,
        directory,
        position: 0,
        extended_attributes: false,
    };
    winfsp_driver::ops::copy_file_information(class, &wire, state, out)
}
#[cfg(not(test))]
unsafe fn fast_query(
    file: PFILE_OBJECT,
    wait: BOOLEAN,
    buffer: PVOID,
    iosb: PIO_STATUS_BLOCK,
    class: u32,
) -> BOOLEAN {
    // SAFETY: WDK provides live callback objects; node resource serializes the
    // snapshot and seh::copy guards a faulting destination buffer.
    unsafe {
        if file.is_null() || buffer.is_null() || iosb.is_null() {
            return 0;
        }
        let n = node(file);
        if n.is_null() {
            return 0;
        }
        let header = ptr::addr_of!((*n).header).cast::<FSRTL_COMMON_FCB_HEADER>();
        if (*header).NodeTypeCode != 0x425a
            || (*header).NodeByteSize != mem::size_of::<crate::file::OwnedFileNode>() as i16
        {
            return 0;
        }
        if !IoGetTopLevelIrp().is_null() {
            return 0;
        }
        KeEnterCriticalRegion();
        if !acquire(n, MAIN, false, wait != 0) {
            KeLeaveCriticalRegion();
            return 0;
        }
        let mut counter = 0u64;
        let now = KeQueryInterruptTimePrecise(&mut counter);
        let expiration = (*n).fast_info_expiration;
        if expiration == 0 || expiration <= now {
            release(n, MAIN);
            KeLeaveCriticalRegion();
            return 0;
        }
        let mut data = [0u8; 56];
        let delete_pending = if class == 5 {
            let table = (*n).context_table;
            if table.is_null()
                || ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), wait) == 0
            {
                release(n, MAIN);
                KeLeaveCriticalRegion();
                return 0;
            }
            let value = (*n).state.delete_pending;
            ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
            value || (*file).DeletePending != 0
        } else {
            false
        };
        let result = encode_fast_query(
            class,
            (*n).fast_info,
            (*n).is_directory,
            delete_pending,
            &mut data,
        );
        release(n, MAIN);
        KeLeaveCriticalRegion();
        let Ok(length) = result else {
            return 0;
        };
        if crate::seh::copy(buffer, data.as_ptr().cast(), length).is_err() {
            return 0;
        }
        (*iosb).__bindgen_anon_1.Status = 0;
        (*iosb).Information = length as u64;
        1
    }
}
#[cfg(not(test))]
unsafe extern "C" fn fast_basic(
    file: PFILE_OBJECT,
    wait: BOOLEAN,
    buffer: PFILE_BASIC_INFORMATION,
    iosb: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies live callback objects.
    unsafe { fast_query(file, wait, buffer.cast(), iosb, 4) }
}
#[cfg(not(test))]
unsafe extern "C" fn fast_standard(
    file: PFILE_OBJECT,
    wait: BOOLEAN,
    buffer: PFILE_STANDARD_INFORMATION,
    iosb: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies live callback objects.
    unsafe { fast_query(file, wait, buffer.cast(), iosb, 5) }
}
#[cfg(not(test))]
unsafe extern "C" fn fast_network(
    file: PFILE_OBJECT,
    wait: BOOLEAN,
    buffer: PFILE_NETWORK_OPEN_INFORMATION,
    iosb: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies live callback objects.
    unsafe { fast_query(file, wait, buffer.cast(), iosb, 34) }
}
#[cfg(test)]
unsafe extern "C" fn standard_fallback(
    _: PFILE_OBJECT,
    _: BOOLEAN,
    _: PFILE_STANDARD_INFORMATION,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
#[cfg(test)]
unsafe extern "C" fn network_fallback(
    _: PFILE_OBJECT,
    _: BOOLEAN,
    _: PFILE_NETWORK_OPEN_INFORMATION,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
#[cfg(test)]
unsafe extern "C" fn open_query(
    _: PIRP,
    _: PFILE_NETWORK_OPEN_INFORMATION,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
#[cfg(not(test))]
unsafe extern "C" fn open_query(
    irp: PIRP,
    info: PFILE_NETWORK_OPEN_INFORMATION,
    device: PDEVICE_OBJECT,
) -> BOOLEAN {
    // SAFETY: WDK supplies a live, current query-open packet and output.
    unsafe { crate::fastopen::query_open(irp, info, device) }
}
#[cfg(test)]
unsafe extern "C" fn control_fallback(
    _: PFILE_OBJECT,
    _: BOOLEAN,
    _: PVOID,
    _: ULONG,
    _: PVOID,
    _: ULONG,
    _: ULONG,
    _: PIO_STATUS_BLOCK,
    _: PDEVICE_OBJECT,
) -> BOOLEAN {
    0
}
unsafe extern "C" fn section_acquire(file: PFILE_OBJECT) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let n = node(file);
        acquire(n, FULL, true, true);
        (*n).create_section = true;
        KeLeaveCriticalRegion();
    }
}
unsafe extern "C" fn section_release(file: PFILE_OBJECT) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let n = node(file);
        (*n).create_section = false;
        release(n, FULL);
        KeLeaveCriticalRegion();
    }
}
unsafe extern "C" fn mod_acquire(
    file: PFILE_OBJECT,
    _: PLARGE_INTEGER,
    out: *mut PERESOURCE,
    _: PDEVICE_OBJECT,
) -> NTSTATUS {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let n = node(file);
        let ok = IoGetTopLevelIrp().addr() == MOD_WRITE_TOP && acquire(n, FULL, true, false);
        *out = if ok {
            ptr::addr_of_mut!((*(*root(n)).nonpaged).paging)
        } else {
            ptr::null_mut()
        };
        KeLeaveCriticalRegion();
        if ok { 0 } else { STATUS_CANT_WAIT }
    }
}
unsafe extern "C" fn mod_release(file: PFILE_OBJECT, _: PERESOURCE, _: PDEVICE_OBJECT) -> NTSTATUS {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let old = IoGetTopLevelIrp();
        IoSetTopLevelIrp(MOD_WRITE_TOP as PIRP);
        release(node(file), FULL);
        IoSetTopLevelIrp(old);
        KeLeaveCriticalRegion();
        0
    }
}
unsafe extern "C" fn cc_acquire(file: PFILE_OBJECT, _: PDEVICE_OBJECT) -> NTSTATUS {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let n = node(file);
        let top = IoGetTopLevelIrp();
        let owned = dispatch::owned_top();
        if owned.is_null() {
            acquire(n, FULL, true, true);
            (*n).cc_flush_top = top;
            IoSetTopLevelIrp(CACHE_TOP as PIRP);
        } else {
            let flags = dispatch::top_flags(owned);
            dispatch::set_top_flags(owned, dispatch::local_flags(owned));
            acquire(n, FULL, true, true);
            (*n).cc_flush_flags = flags;
        }
        KeLeaveCriticalRegion();
        0
    }
}
unsafe extern "C" fn cc_release(file: PFILE_OBJECT, _: PDEVICE_OBJECT) -> NTSTATUS {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let n = node(file);
        let top = IoGetTopLevelIrp();
        let owned = dispatch::owned_top();
        if owned.is_null() {
            if top as usize == CACHE_TOP {
                IoSetTopLevelIrp((*n).cc_flush_top);
            }
            (*n).cc_flush_top = ptr::null_mut();
            release(n, FULL);
        } else {
            let flags = (*n).cc_flush_flags;
            (*n).cc_flush_flags = 0;
            release(n, FULL);
            dispatch::set_top_flags(owned, flags);
        }
        KeLeaveCriticalRegion();
        0
    }
}
unsafe extern "C" fn lazy_acquire(ctx: *mut c_void, wait: BOOLEAN) -> BOOLEAN {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let ok = IoGetTopLevelIrp().is_null() && acquire(ctx.cast(), FULL, true, wait != 0);
        if ok {
            IoSetTopLevelIrp(CACHE_TOP as PIRP);
        }
        KeLeaveCriticalRegion();
        ok as u8
    }
}
unsafe extern "C" fn lazy_release(ctx: *mut c_void) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        IoSetTopLevelIrp(ptr::null_mut());
        release(ctx.cast(), FULL);
        KeLeaveCriticalRegion();
    }
}
unsafe extern "C" fn ahead_acquire(ctx: *mut c_void, wait: BOOLEAN) -> BOOLEAN {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        let ok = IoGetTopLevelIrp().is_null() && acquire(ctx.cast(), FULL, false, wait != 0);
        if ok {
            IoSetTopLevelIrp(CACHE_TOP as PIRP);
        }
        KeLeaveCriticalRegion();
        ok as u8
    }
}
unsafe extern "C" fn ahead_release(ctx: *mut c_void) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        KeEnterCriticalRegion();
        IoSetTopLevelIrp(ptr::null_mut());
        release(ctx.cast(), FULL);
        KeLeaveCriticalRegion();
    }
}
/// The returned table must live for as long as the driver object references it.
pub fn fast_io_dispatch() -> FAST_IO_DISPATCH {
    // SAFETY: all-zero is a valid table of optional callback pointers.
    let mut t: FAST_IO_DISPATCH = unsafe { mem::zeroed() };
    t.SizeOfFastIoDispatch = mem::size_of::<FAST_IO_DISPATCH>() as u32;
    t.FastIoCheckIfPossible = Some(check);
    #[cfg(test)]
    {
        t.FastIoRead = Some(transfer_fallback);
        t.FastIoWrite = Some(transfer_fallback);
    }
    #[cfg(not(test))]
    {
        t.FastIoRead = Some(fast_read);
        t.FastIoWrite = Some(fast_write);
    }
    #[cfg(test)]
    {
        t.FastIoQueryBasicInfo = Some(basic_fallback);
        t.FastIoQueryStandardInfo = Some(standard_fallback);
        t.FastIoQueryNetworkOpenInfo = Some(network_fallback);
    }
    #[cfg(not(test))]
    {
        t.FastIoQueryBasicInfo = Some(fast_basic);
        t.FastIoQueryStandardInfo = Some(fast_standard);
        t.FastIoQueryNetworkOpenInfo = Some(fast_network);
    }
    t.FastIoQueryOpen = Some(open_query);
    #[cfg(test)]
    {
        t.FastIoDeviceControl = Some(control_fallback);
    }
    #[cfg(not(test))]
    {
        t.FastIoDeviceControl = Some(crate::volume::fast_control);
    }
    t.AcquireFileForNtCreateSection = Some(section_acquire);
    t.ReleaseFileForNtCreateSection = Some(section_release);
    t.AcquireForModWrite = Some(mod_acquire);
    t.ReleaseForModWrite = Some(mod_release);
    t.AcquireForCcFlush = Some(cc_acquire);
    t.ReleaseForCcFlush = Some(cc_release);
    t
}
pub const CACHE_CALLBACKS: CACHE_MANAGER_CALLBACKS = CACHE_MANAGER_CALLBACKS {
    AcquireForLazyWrite: Some(lazy_acquire),
    ReleaseFromLazyWrite: Some(lazy_release),
    AcquireForReadAhead: Some(ahead_acquire),
    ReleaseFromReadAhead: Some(ahead_release),
};

/// Transfer the selected resource ownership to an aligned opaque owner token.
///
/// # Safety
/// The node is live and the caller owns the selected shared or exclusive grants.
/// The token must remain valid until `release_owner` and cannot alias a thread ID.
pub unsafe fn set_owner(node: *mut NativeFileNode, mut flags: u8, owner: *mut c_void) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        let irp = dispatch::owned_top();
        if !irp.is_null() {
            flags &= !dispatch::top_flags(irp);
        }
        let r = (*root(node)).nonpaged;
        let token = ((owner as usize) | 3) as *mut c_void;
        if flags & MAIN != 0 {
            ExSetResourceOwnerPointer(ptr::addr_of_mut!((*r).main), token);
        }
        if flags & PAGING != 0 {
            ExSetResourceOwnerPointer(ptr::addr_of_mut!((*r).paging), token);
        }
    }
}
/// Release resources on the original thread or by their transferred owner token.
///
/// # Safety
/// The node and token are live and the caller owns the selected resource grants.
pub unsafe fn release_owner(node: *mut NativeFileNode, mut flags: u8, owner: *mut c_void) {
    // SAFETY: The caller or WDK callback contract supplies live, pinned objects and matching resource ownership.
    unsafe {
        let irp = dispatch::owned_top();
        let valid = !irp.is_null();
        if valid {
            flags &= !dispatch::top_flags(irp);
        }
        let r = (*root(node)).nonpaged;
        let token = (owner as usize) | 3;
        // set_owner transferred these grants to this token. A nested request
        // may independently own the same resource on this thread; checking
        // current-thread ownership would release that unrelated grant instead.
        let drop_resource = |resource: *mut ERESOURCE| {
            ExReleaseResourceForThreadLite(resource, token as ERESOURCE_THREAD);
        };
        if flags & PAGING != 0 {
            drop_resource(ptr::addr_of_mut!((*r).paging));
        }
        if flags & MAIN != 0 {
            drop_resource(ptr::addr_of_mut!((*r).main));
        }
        if valid {
            dispatch::set_local_flags(irp, dispatch::local_flags(irp) & !flags & FULL);
        }
    }
}

/// Caller-owned name storage must remain valid while an entry is in the table.
#[repr(C)]
pub struct ContextEntry {
    pub name: UNICODE_STRING,
    pub node: *mut NativeFileNode,
}
/// A context table owns one node reference per occupied slot. Initial slots and
/// each growth block stay at stable addresses until destruction.
#[repr(C)]
pub struct NativeContextTable {
    lock: ERESOURCE,
    slots: *mut ContextEntry,
    capacity: usize,
    case_insensitive: bool,
    growth: *mut ContextGrowth,
}
#[repr(C)]
struct ContextGrowth {
    next: *mut ContextGrowth,
    start: usize,
    len: usize,
}
const _: () =
    assert!(mem::size_of::<ContextGrowth>().is_multiple_of(mem::align_of::<ContextEntry>()));
const CONTEXT_GROWTH_TAG: u32 = u32::from_le_bytes(*b"cFsW");
fn next_context_growth(capacity: usize) -> Option<(usize, usize)> {
    let count = capacity.max(64);
    let total = capacity.checked_add(count)?;
    let bytes = count
        .checked_mul(mem::size_of::<ContextEntry>())?
        .checked_add(mem::size_of::<ContextGrowth>())?;
    (bytes <= isize::MAX as usize).then_some((total, bytes))
}
/// Access an index only while the table lock is held, or before publication.
unsafe fn context_slot(table: *mut NativeContextTable, index: usize) -> *mut ContextEntry {
    // SAFETY: the caller bounds index by capacity and growth is lock-protected.
    unsafe {
        let mut block = (*table).growth;
        while !block.is_null() {
            if index >= (*block).start && index - (*block).start < (*block).len {
                return block
                    .add(1)
                    .cast::<ContextEntry>()
                    .add(index - (*block).start);
            }
            block = (*block).next;
        }
        (*table).slots.add(index)
    }
}
impl NativeContextTable {
    /// Upper bound on distinct batch and handle checks in one table snapshot.
    /// # Safety
    /// Table remains live throughout this PASSIVE_LEVEL call.
    pub unsafe fn rename_retry_limit(table: *mut Self) -> usize {
        // SAFETY: the caller has a live table, and the resource protects capacity.
        unsafe {
            KeEnterCriticalRegion();
            let lock = ptr::addr_of_mut!((*table).lock);
            ExAcquireResourceSharedLite(lock, 1);
            let limit = (*table).capacity.saturating_mul(2);
            ExReleaseResourceLite(lock);
            KeLeaveCriticalRegion();
            limit
        }
    }
}
unsafe fn valid_name(name: *const UNICODE_STRING) -> bool {
    // SAFETY: caller passes a readable UNICODE_STRING descriptor.
    unsafe {
        !name.is_null()
            && (*name).Length <= (*name).MaximumLength
            && (*name).Length.is_multiple_of(2)
            && ((*name).Length == 0 || !(*name).Buffer.is_null())
    }
}
/// Initialize a table over empty caller-owned storage.
/// # Safety
/// Table and slots are writable pinned nonpaged memory, exclusive until return;
/// all calls run at PASSIVE_LEVEL. `slots` addresses `capacity` entries.
pub unsafe fn initialize_table(
    table: *mut NativeContextTable,
    slots: *mut ContextEntry,
    capacity: usize,
    case_insensitive: bool,
) -> NTSTATUS {
    // SAFETY: caller guarantees writable storage and no concurrent publication.
    unsafe {
        if table.is_null()
            || (capacity != 0 && slots.is_null())
            || capacity > (isize::MAX as usize) / mem::size_of::<ContextEntry>()
        {
            return 0xc000000du32 as i32;
        }
        ptr::write_bytes(table, 0, 1);
        if capacity != 0 {
            ptr::write_bytes(slots, 0, capacity);
        }
        (*table).slots = slots;
        (*table).capacity = capacity;
        (*table).case_insensitive = case_insensitive;
        ExInitializeResourceLite(ptr::addr_of_mut!((*table).lock))
    }
}
/// Reference a node by counted name, or return null when absent.
/// # Safety
/// Table and name descriptor/buffer are live; caller runs at PASSIVE_LEVEL.
/// A nonnull result carries a reference that the caller must release.
pub unsafe fn lookup_context(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
) -> *mut NativeFileNode {
    // SAFETY: caller supplies valid storage and IRQL; resource guards all slots.
    unsafe {
        if table.is_null() || !valid_name(name) {
            return ptr::null_mut();
        }
        KeEnterCriticalRegion();
        ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut found = ptr::null_mut();
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            if !(*slot).node.is_null()
                && RtlEqualUnicodeString(
                    ptr::addr_of!((*slot).name),
                    name,
                    (*table).case_insensitive as u8,
                ) != 0
                && reference((*slot).node)
            {
                found = (*slot).node;
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        found
    }
}
/// Insert a unique name, acquiring a reference for the table on success.
/// # Safety
/// Name buffer stays pinned until removal/rename; node is live and protected by
/// an existing reference; table is live and caller runs at PASSIVE_LEVEL.
pub unsafe fn insert_context(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
    node: *mut NativeFileNode,
) -> NTSTATUS {
    // SAFETY: caller protects all inputs; resource serializes table mutation.
    unsafe {
        if table.is_null() || node.is_null() || !valid_name(name) {
            return 0xc000000du32 as i32;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut free: *mut ContextEntry = ptr::null_mut();
        let mut duplicate = false;
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            if (*slot).node.is_null() {
                if free.is_null() {
                    free = slot;
                }
            } else if RtlEqualUnicodeString(
                ptr::addr_of!((*slot).name),
                name,
                (*table).case_insensitive as u8,
            ) != 0
            {
                duplicate = true;
                break;
            }
        }
        let status = if duplicate {
            0xc0000035u32 as i32
        } else if !(*node).context_table.is_null() && (*node).context_table != table {
            0xc000000du32 as i32
        } else if !reference(node) {
            0xc000009au32 as i32
        } else {
            if free.is_null()
                && let Some((total, bytes)) = next_context_growth((*table).capacity)
            {
                let block =
                    ExAllocatePool2(0x40, bytes as u64, CONTEXT_GROWTH_TAG).cast::<ContextGrowth>();
                if !block.is_null() {
                    let old = (*table).capacity;
                    block.write(ContextGrowth {
                        next: (*table).growth,
                        start: old,
                        len: total - old,
                    });
                    free = block.add(1).cast();
                    ptr::write_bytes(free, 0, total - old);
                    (*table).growth = block;
                    (*table).capacity = total;
                }
            }
            if free.is_null() {
                // The caller still owns a reference, so this cannot be final.
                dereference(node);
                0xc000009au32 as i32
            } else {
                (*node).context_table = table;
                (*free).name = ptr::read(name);
                (*free).node = node;
                0
            }
        };
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        status
    }
}
/// Detach the entry and transfer its node reference and name descriptor to caller.
/// # Safety
/// Table/name are live and caller runs at PASSIVE_LEVEL; caller releases the
/// returned node reference and reclaims its name buffer only after removal.
pub unsafe fn remove_context(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
) -> Option<ContextEntry> {
    // SAFETY: caller protects table and name; resource serializes removal.
    unsafe {
        if table.is_null() || !valid_name(name) {
            return None;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut result = None;
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            if !(*slot).node.is_null()
                && RtlEqualUnicodeString(
                    ptr::addr_of!((*slot).name),
                    name,
                    (*table).case_insensitive as u8,
                ) != 0
            {
                result = Some(ptr::read(slot));
                ptr::write_bytes(slot, 0, 1);
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}
/// Delete an empty context table after its users have joined.
/// # Safety
/// No calls can race with this operation and all entries have been removed.
pub unsafe fn destroy_table(table: *mut NativeContextTable) {
    // SAFETY: the caller drained all table users and references.
    unsafe {
        let mut block = (*table).growth;
        while !block.is_null() {
            let next = (*block).next;
            ExFreePoolWithTag(block.cast(), CONTEXT_GROWTH_TAG);
            block = next;
        }
        (*table).growth = ptr::null_mut();
        ExDeleteResourceLite(ptr::addr_of_mut!((*table).lock));
    }
}

/// Atomically rename one context entry. The caller performs subtree, stream,
/// sharing and oplock checks and coordinates all descendant names separately.
/// On success the old descriptor is returned for the owner to reclaim.
/// # Safety
/// Table and both counted names/buffers are live at PASSIVE_LEVEL. The new
/// buffer remains pinned until a later rename or removal.
pub unsafe fn rename_context(
    table: *mut NativeContextTable,
    old: *const UNICODE_STRING,
    new: *const UNICODE_STRING,
) -> Result<UNICODE_STRING, NTSTATUS> {
    // SAFETY: caller protects inputs and table resource serializes mutation.
    unsafe {
        if table.is_null() || !valid_name(old) || !valid_name(new) {
            return Err(0xc000000du32 as i32);
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut source: *mut ContextEntry = ptr::null_mut();
        let mut target: *mut ContextEntry = ptr::null_mut();
        for i in 0..(*table).capacity {
            let s = context_slot(table, i);
            if (*s).node.is_null() {
                continue;
            }
            if RtlEqualUnicodeString(
                ptr::addr_of!((*s).name),
                old,
                (*table).case_insensitive as u8,
            ) != 0
            {
                source = s;
            }
            if RtlEqualUnicodeString(
                ptr::addr_of!((*s).name),
                new,
                (*table).case_insensitive as u8,
            ) != 0
            {
                target = s;
            }
        }
        let result = if source.is_null() {
            Err(0xc0000034u32 as i32)
        } else if !target.is_null() && target != source {
            Err(0xc0000035u32 as i32)
        } else {
            let old_name = ptr::read(ptr::addr_of!((*source).name));
            (*source).name = ptr::read(new);
            Ok(old_name)
        };
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}

/// Detach only the named entry that still points to `expected`; this avoids
/// removing a replacement inserted after a delete/recreate.
/// # Safety
/// Table/name/expected are live at PASSIVE_LEVEL. Returned entry transfers the
/// table reference and external name-buffer ownership to the caller.
pub unsafe fn remove_context_if_node(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
    expected: *mut NativeFileNode,
) -> Option<ContextEntry> {
    // SAFETY: caller protects all inputs; the resource serializes comparison/removal.
    unsafe {
        if table.is_null() || expected.is_null() || !valid_name(name) {
            return None;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut result = None;
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            if (*slot).node == expected
                && RtlEqualUnicodeString(
                    ptr::addr_of!((*slot).name),
                    name,
                    (*table).case_insensitive as u8,
                ) != 0
            {
                result = Some(ptr::read(slot));
                ptr::write_bytes(slot, 0, 1);
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}

/// Mark open streams of one named main file delete-pending under the table lock.
/// The caller must also hold the volume rename resource shared, as in WinFsp.
/// # Safety
/// Table and counted name/buffer are live, caller runs at PASSIVE_LEVEL, and
/// all node state mutations are serialized with this context-table resource.
pub unsafe fn overwrite_open_streams(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
) -> usize {
    // SAFETY: caller protects table/name and serializes renames; the resource
    // guards each indexed node and its handle count and delete-pending flag.
    unsafe {
        if table.is_null() || !valid_name(name) {
            return 0;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut count = 0;
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            if (*slot).node.is_null() || (*slot).name.Length <= (*name).Length {
                continue;
            }
            let prefix = UNICODE_STRING {
                Length: (*name).Length,
                MaximumLength: (*name).Length,
                Buffer: (*slot).name.Buffer,
            };
            if RtlEqualUnicodeString(ptr::addr_of!(prefix), name, (*table).case_insensitive as u8)
                == 0
            {
                continue;
            }
            let next = *(*slot).name.Buffer.add((*name).Length as usize / 2);
            if next != b':' as u16 {
                continue;
            }
            let state = ptr::addr_of_mut!((*(*slot).node).state);
            if (*state).handles > 0 {
                (*state).delete_pending = true;
                count += 1;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        count
    }
}

/// Mutate state only if this exact node is still present in the table.
/// # Safety
/// Table and expected node are live at PASSIVE_LEVEL. All node-state users must
/// use this lock; callback must not unwind, reenter the table or retain its reference.
/// Operations that change sizes/cache must also hold the node's main resource.
pub unsafe fn with_context_state<R>(
    table: *mut NativeContextTable,
    expected: *mut NativeFileNode,
    f: impl FnOnce(&mut winfsp_driver::nodes::Node) -> R,
) -> Option<R> {
    // SAFETY: caller guarantees node lifetime and synchronizes every state user
    // through this resource; the mutable reference cannot escape the callback.
    unsafe {
        if table.is_null() || expected.is_null() {
            return None;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut found = false;
        for i in 0..(*table).capacity {
            if (*context_slot(table, i)).node == expected {
                found = true;
                break;
            }
        }
        let result = if found {
            Some(f(&mut *ptr::addr_of_mut!((*expected).state)))
        } else {
            None
        };
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}

/// Mutate an already-referenced node under the volume context-table lock,
/// including after POSIX deletion has detached it from the name table.
/// # Safety
/// Table is live, caller owns a node reference, all state users use this lock,
/// and callback must not unwind, reenter the table or retain the reference.
/// Size/cache updates also require the node's main resource.
pub unsafe fn with_referenced_state<R>(
    table: *mut NativeContextTable,
    node: *mut NativeFileNode,
    f: impl FnOnce(&mut winfsp_driver::nodes::Node) -> R,
) -> Option<R> {
    // SAFETY: caller's reference protects node and the table resource serializes
    // all state access, including detached-but-still-open files.
    unsafe {
        if table.is_null() || node.is_null() {
            return None;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let result = f(&mut *ptr::addr_of_mut!((*node).state));
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        Some(result)
    }
}

/// Atomically check cross-stream sharing and publish an open's share counts.
/// # Safety
/// The node and table are live and referenced; the caller holds the relevant
/// node resource. All opens and cleanups must use the paired helpers.
pub unsafe fn open_with_stream_sharing(
    table: *mut NativeContextTable,
    node: *mut NativeFileNode,
    open: winfsp_driver::nodes::Open,
    additional: u8,
    writable: bool,
) -> Result<winfsp_driver::nodes::Handle, winfsp_driver::status::Status> {
    use winfsp_driver::{nodes::*, status::*};
    // SAFETY: the caller protects the node and table; the table serializes
    // node, main-node and cross-stream state as one transaction.
    unsafe {
        if table.is_null() || node.is_null() {
            return Err(INVALID_PARAMETER);
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let main = if (*node).main_file.is_null() {
            node
        } else {
            (*node).main_file
        };
        let stream = main != node;
        let found = (0..(*table).capacity).any(|i| (*context_slot(table, i)).node == node);
        let result = if !found {
            Err(INVALID_PARAMETER)
        } else if stream && (*main).state.delete_pending {
            Err(DELETE_PENDING)
        } else {
            (*main).cross_share.check(stream, open).and_then(|()| {
                let handle = (*node).state.open(open, additional, writable)?;
                (*main).cross_share.opened(stream, open);
                Ok(handle)
            })
        };
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}

/// Apply cleanup and remove its cross-stream count in one table transaction.
/// # Safety
/// Same lifetime and locking requirements as `open_with_stream_sharing`;
/// handle is exclusively owned and was opened using that helper.
pub unsafe fn cleanup_with_stream_sharing(
    table: *mut NativeContextTable,
    node: *mut NativeFileNode,
    handle: &mut winfsp_driver::nodes::Handle,
    deleted: bool,
    unit: u64,
) -> Result<winfsp_driver::nodes::Cleanup, winfsp_driver::status::Status> {
    use winfsp_driver::status::*;
    // SAFETY: node and main node remain referenced through the locked update.
    unsafe {
        if table.is_null() || node.is_null() {
            return Err(INVALID_PARAMETER);
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let main = if (*node).main_file.is_null() {
            node
        } else {
            (*node).main_file
        };
        let open = handle.open_options();
        let result = (*node).state.cleanup(handle, deleted, unit).inspect(|_| {
            (*main).cross_share.cleaned(main != node, open);
        });
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}

/// Per-volume FsRtl directory notification state. Allocate at a pinned
/// address and drain its users and notification IRPs before teardown.
#[repr(C)]
pub struct NativeNotify {
    sync: PNOTIFY_SYNC,
    list: LIST_ENTRY,
}
/// Map WinFsp's file notifications to stream notifications.
pub fn stream_notification(mut filter: u32, action: u32) -> (u32, u32) {
    if filter & (FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_FILE_NAME) != 0 {
        filter |= FILE_NOTIFY_CHANGE_STREAM_NAME;
    }
    if filter & FILE_NOTIFY_CHANGE_SIZE != 0 {
        filter |= FILE_NOTIFY_CHANGE_STREAM_SIZE;
    }
    if filter & FILE_NOTIFY_CHANGE_LAST_WRITE != 0 {
        filter |= FILE_NOTIFY_CHANGE_STREAM_WRITE;
    }
    filter &= FILE_NOTIFY_CHANGE_STREAM_NAME
        | FILE_NOTIFY_CHANGE_STREAM_SIZE
        | FILE_NOTIFY_CHANGE_STREAM_WRITE;
    let action = match action {
        FILE_ACTION_ADDED => FILE_ACTION_ADDED_STREAM,
        FILE_ACTION_REMOVED => FILE_ACTION_REMOVED_STREAM,
        FILE_ACTION_MODIFIED => FILE_ACTION_MODIFIED_STREAM,
        other => other,
    };
    (filter, action)
}
/// Initialize an FsRtl notification list, translating Windows exceptions.
/// # Safety
/// Storage is writable, pinned and unshared. Caller runs at PASSIVE_LEVEL.
#[cfg(not(test))]
pub unsafe fn initialize_notify(
    notify: *mut NativeNotify,
) -> Result<(), winfsp_driver::status::Status> {
    // SAFETY: caller owns storage; WDK sync allocation is exception guarded.
    unsafe {
        if notify.is_null() {
            return Err(winfsp_driver::status::INVALID_PARAMETER);
        }
        ptr::write_bytes(notify, 0, 1);
        let list = ptr::addr_of_mut!((*notify).list);
        (*list).Flink = list;
        (*list).Blink = list;
        crate::seh::guarded::FsRtlNotifyInitializeSync(ptr::addr_of_mut!((*notify).sync))
    }
}
/// Register a directory notification. Successful return transfers the IRP to
/// FsRtl and it may already have completed by the time this function returns.
/// # Safety
/// Call at PASSIVE_LEVEL with live initialized notify state, counted name and
/// directory context. The caller must have checked directory/delete/traverse
/// state, installed completion-lifetime handling, and marked the IRP pending.
#[cfg(not(test))]
pub unsafe fn watch_directory(
    notify: *mut NativeNotify,
    context: PVOID,
    name: *mut UNICODE_STRING,
    watch_tree: bool,
    filter: u32,
    irp: PIRP,
) -> Result<(), winfsp_driver::status::Status> {
    // SAFETY: caller guarantees notification and IRP ownership requirements.
    unsafe {
        crate::seh::guarded::FsRtlNotifyFullChangeDirectory(
            (*notify).sync,
            ptr::addr_of_mut!((*notify).list),
            context,
            name.cast(),
            watch_tree as u8,
            0,
            filter,
            irp,
            None,
            ptr::null_mut(),
        )
    }
}
/// Report a change to matching watches. Name and byte offset remain valid for
/// the duration of this guarded call; the caller handles cache invalidation.
/// # Safety
/// Call at PASSIVE_LEVEL with live notify state, counted name and valid offset.
#[cfg(not(test))]
pub unsafe fn report_change(
    notify: *mut NativeNotify,
    name: *mut UNICODE_STRING,
    offset: u16,
    filter: u32,
    action: u32,
) -> Result<(), winfsp_driver::status::Status> {
    // SAFETY: caller supplies resident, valid arguments; WDK call is guarded.
    unsafe {
        if name.is_null() || offset > (*name).Length || !offset.is_multiple_of(2) {
            return Err(winfsp_driver::status::INVALID_PARAMETER);
        }
        crate::seh::guarded::FsRtlNotifyFullReportChange(
            (*notify).sync,
            ptr::addr_of_mut!((*notify).list),
            name.cast(),
            offset,
            ptr::null_mut(),
            ptr::null_mut(),
            filter,
            action,
            ptr::null_mut(),
        )
    }
}
/// Cancel watches owned by one descriptor.
/// # Safety
/// State and context stay live while FsRtl completes associated IRPs; caller
/// runs at PASSIVE_LEVEL and obeys the IRP completion-lifetime contract.
pub unsafe fn cleanup_notify(notify: *mut NativeNotify, context: PVOID) {
    // SAFETY: caller guarantees valid notification sync and descriptor context.
    unsafe {
        FsRtlNotifyCleanup((*notify).sync, ptr::addr_of_mut!((*notify).list), context);
    }
}
/// Complete all remaining watches and release FsRtl notification storage.
/// # Safety
/// No other notify operations may race; all IRP completion work must be joined
/// by its owner before its context is freed. Caller runs at PASSIVE_LEVEL.
pub unsafe fn destroy_notify(notify: *mut NativeNotify) {
    // SAFETY: caller excludes concurrent users and retains completion contexts.
    unsafe {
        FsRtlNotifyCleanupAll((*notify).sync, ptr::addr_of_mut!((*notify).list));
        FsRtlNotifyUninitializeSync(ptr::addr_of_mut!((*notify).sync));
    }
}
/// Check an oplock, allowing FsRtl to pend the IRP and invoke caller-provided
/// prepost/completion routines. The caller implements lock handoff and retry.
/// # Safety
/// Node and IRP are live; caller has the necessary node resource, passes valid
/// callbacks/context with appropriate lifetime, and obeys FsRtl IRQL rules.
/// On STATUS_PENDING the IRP belongs to the callback path and may complete
/// before return; callers must not touch it after transferring ownership.
#[cfg(not(test))]
pub unsafe fn check_oplock(
    node: *mut NativeFileNode,
    irp: PIRP,
    flags: ULONG,
    context: PVOID,
    completion: POPLOCK_WAIT_COMPLETE_ROUTINE,
    prepost: POPLOCK_FS_PREPOST_IRP,
) -> Result<NTSTATUS, winfsp_driver::status::Status> {
    // SAFETY: caller supplies FsRtl ownership, locking and callback contracts.
    unsafe {
        crate::seh::guarded::FsRtlCheckOplockEx(
            ptr::addr_of_mut!((*node).header.__bindgen_anon_1.Oplock),
            irp,
            flags,
            context,
            completion,
            prepost,
        )
    }
}
/// Submit an oplock FSCTL against the node's initialized FsRtl oplock.
/// # Safety
/// Caller holds the node's required resource, provides a live IRP, has checked
/// directory/share state and follows FsRtl ownership rules for pending IRPs.
#[cfg(not(test))]
pub unsafe fn oplock_control(
    node: *mut NativeFileNode,
    irp: PIRP,
    open_count: u32,
) -> Result<NTSTATUS, winfsp_driver::status::Status> {
    // SAFETY: caller supplies synchronized live FsRtl oplock and IRP objects.
    unsafe {
        crate::seh::guarded::FsRtlOplockFsctrl(
            ptr::addr_of_mut!((*node).header.__bindgen_anon_1.Oplock),
            irp,
            open_count,
        )
    }
}

/// Determine whether a live context table has any indexed nodes.
/// # Safety
/// Table is pinned and caller runs at PASSIVE_LEVEL. The result is only a
/// snapshot; teardown must separately prevent concurrent insertion.
pub unsafe fn context_table_is_empty(table: *mut NativeContextTable) -> bool {
    // SAFETY: caller protects table lifetime; shared resource protects slots.
    unsafe {
        if table.is_null() {
            return false;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut empty = true;
        for i in 0..(*table).capacity {
            if !(*context_slot(table, i)).node.is_null() {
                empty = false;
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        empty
    }
}

/// The caller continues synchronously only for `Ready`; `Pending` means FsRtl
/// owns the IRP and the resume callback will receive it on a system worker.
#[cfg(not(test))]
pub enum AsyncOplockResult {
    Ready(NTSTATUS),
    Pending,
}
#[cfg(not(test))]
pub type OplockResume = unsafe extern "C" fn(PDEVICE_OBJECT, PIRP, PVOID, NTSTATUS);
#[cfg(not(test))]
#[repr(C)]
struct AsyncOplock {
    volume: crate::volume::Reference,
    node: *mut NativeFileNode,
    device: PDEVICE_OBJECT,
    irp: PIRP,
    work: PIO_WORKITEM,
    context: PVOID,
    resume: OplockResume,
    flags: u8,
    owner: PVOID,
    preposted: AtomicU32,
    refs: AtomicU32,
    status: NTSTATUS,
}
#[cfg(not(test))]
const OPLOCK_TAG: u32 = u32::from_le_bytes(*b"oFsW");
#[cfg(not(test))]
unsafe fn release_async_oplock(p: *mut AsyncOplock) {
    // SAFETY: each caller owns one reference; the last owner is at PASSIVE_LEVEL.
    unsafe {
        if (*p).refs.fetch_sub(1, Ordering::AcqRel) == 1 {
            let value = p.read();
            ExFreePoolWithTag(p.cast(), OPLOCK_TAG);
            if dereference(value.node) {
                crate::file::free_file_node(core::ptr::NonNull::new_unchecked(value.node.cast()));
            }
            drop(value.volume);
        }
    }
}
#[cfg(not(test))]
unsafe extern "C" fn async_oplock_worker(_: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: the work item owns one reference and the detached IRP.
    unsafe {
        let p = context.cast::<AsyncOplock>();
        let item = (*p).work;
        let callback = (*p).resume;
        let device = (*p).device;
        let irp = (*p).irp;
        let user = (*p).context;
        let status = (*p).status;
        IoFreeWorkItem(item);
        callback(device, irp, user, status);
        release_async_oplock(p);
    }
}
#[cfg(not(test))]
unsafe extern "C" fn async_oplock_prepost(context: PVOID, _: PIRP) {
    // SAFETY: FsRtl invokes prepost while the initiating thread still owns the
    // specified grant. No allocation or blocking work is performed here.
    unsafe {
        let p = context.cast::<AsyncOplock>();
        if (*p).preposted.swap(1, Ordering::AcqRel) == 0 && (*p).flags != 0 {
            if (*p).owner.is_null() {
                release((*p).node, (*p).flags);
            } else {
                release_owner((*p).node, (*p).flags, (*p).owner);
            }
        }
    }
}
#[cfg(not(test))]
unsafe extern "C" fn async_oplock_complete(context: PVOID, irp: PIRP) {
    // SAFETY: FsRtl transfers this IRP once and the work item was reserved
    // before submission. A reference prevents synchronous-completion races.
    unsafe {
        let p = context.cast::<AsyncOplock>();
        (*p).status = (*irp).IoStatus.__bindgen_anon_1.Status;
        IoQueueWorkItem(
            (*p).work,
            Some(async_oplock_worker),
            _WORK_QUEUE_TYPE_DelayedWorkQueue,
            p.cast(),
        );
    }
}
/// Check the node oplock without blocking a filesystem dispatcher. On a
/// pending break, FsRtl's prepost callback releases the caller's node grant;
/// its completion queues `resume` on a worker. On Ready/error the caller still
/// owns the original grant. User context is owned by caller until Pending,
/// then by the resume callback; no callback runs on the Ready path.
/// # Safety
/// Caller is at PASSIVE_LEVEL, holds a node grant selected by `held_flags`,
/// owns the IRP, and keeps callback context alive through resume. Set `owner`
/// to null for a thread-owned grant, or its exact token after set_owner.
/// The node, device and volume are valid for reference acquisition. After
/// Pending, caller must not touch or complete the IRP, even if resume runs inline.
#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
pub unsafe fn check_oplock_async(
    v: *mut crate::volume::Volume,
    device: PDEVICE_OBJECT,
    node: *mut NativeFileNode,
    irp: PIRP,
    held_flags: u8,
    owner: PVOID,
    check_flags: u32,
    context: PVOID,
    resume: OplockResume,
) -> Result<AsyncOplockResult, winfsp_driver::status::Status> {
    // SAFETY: forwards the same caller contract to the common implementation.
    unsafe {
        break_oplock_async_impl(
            v,
            device,
            node,
            irp,
            held_flags,
            owner,
            check_flags,
            context,
            resume,
            false,
        )
    }
}

/// Break a handle oplock without holding a node or rename resource. The result
/// and callback ownership rules match `check_oplock_async`.
/// # Safety
/// Caller owns the IRP at PASSIVE_LEVEL, all objects are live, and context
/// remains valid until the callback on the pending path.
#[cfg(not(test))]
pub unsafe fn break_handle_oplock_async(
    v: *mut crate::volume::Volume,
    device: PDEVICE_OBJECT,
    node: *mut NativeFileNode,
    irp: PIRP,
    context: PVOID,
    resume: OplockResume,
) -> Result<AsyncOplockResult, winfsp_driver::status::Status> {
    // SAFETY: no grant is held and the caller provides live objects.
    unsafe {
        break_oplock_async_impl(
            v,
            device,
            node,
            irp,
            0,
            ptr::null_mut(),
            0,
            context,
            resume,
            true,
        )
    }
}

#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
unsafe fn break_oplock_async_impl(
    v: *mut crate::volume::Volume,
    device: PDEVICE_OBJECT,
    node: *mut NativeFileNode,
    irp: PIRP,
    held_flags: u8,
    owner: PVOID,
    check_flags: u32,
    context: PVOID,
    resume: OplockResume,
    handle: bool,
) -> Result<AsyncOplockResult, winfsp_driver::status::Status> {
    // SAFETY: caller supplies live objects and a thread-owned resource grant.
    unsafe {
        if v.is_null()
            || device.is_null()
            || node.is_null()
            || irp.is_null()
            || held_flags & !FULL != 0
        {
            return Err(winfsp_driver::status::INVALID_PARAMETER);
        }
        let volume = crate::volume::reference(v).ok_or(winfsp_driver::status::CANCELLED)?;
        if !reference(node) {
            return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
        }
        let p = ExAllocatePool2(0x40, mem::size_of::<AsyncOplock>() as u64, OPLOCK_TAG)
            .cast::<AsyncOplock>();
        if p.is_null() {
            dereference(node);
            return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
        }
        let work = IoAllocateWorkItem(device);
        if work.is_null() {
            ExFreePoolWithTag(p.cast(), OPLOCK_TAG);
            dereference(node);
            return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
        }
        p.write(AsyncOplock {
            volume,
            node,
            device,
            irp,
            work,
            context,
            resume,
            flags: held_flags,
            owner,
            preposted: AtomicU32::new(0),
            refs: AtomicU32::new(2),
            status: 0,
        });
        let result = if handle {
            crate::seh::guarded::FsRtlOplockBreakH(
                ptr::addr_of_mut!((*node).header.__bindgen_anon_1.Oplock),
                irp,
                check_flags,
                p.cast(),
                Some(async_oplock_complete),
                Some(async_oplock_prepost),
            )
        } else {
            check_oplock(
                node,
                irp,
                check_flags,
                p.cast(),
                Some(async_oplock_complete),
                Some(async_oplock_prepost),
            )
        };
        let pending =
            matches!(result,Ok(s) if s==0x103) || (*p).preposted.load(Ordering::Acquire) != 0;
        if pending {
            release_async_oplock(p);
            return Ok(AsyncOplockResult::Pending);
        }
        IoFreeWorkItem(work);
        release_async_oplock(p);
        release_async_oplock(p);
        result.map(AsyncOplockResult::Ready)
    }
}

/// Atomically detach `main` and, when requested, all its named streams. Each
/// removed table reference is transferred to `take`; the callback must only
/// link/store the pointer, must not release it or reenter the table, and must
/// not unwind. The caller releases every transferred reference after return.
///
/// # Safety
/// Table, main and its counted name are live and pinned. The caller holds the
/// main file's exclusive resource, which also protects its name against rename,
/// and runs at PASSIVE_LEVEL. The table lock serializes publication, rename
/// commits and detachment. All entries must contain live referenced nodes.
pub unsafe fn detach_node_and_streams(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
    main: *mut NativeFileNode,
    include_streams: bool,
    mut take: impl FnMut(*mut NativeFileNode),
) -> usize {
    // SAFETY: caller protects inputs; exclusive table lock protects slots and state.
    unsafe {
        if table.is_null() || main.is_null() || !valid_name(name) {
            return 0;
        }
        KeEnterCriticalRegion();
        ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut present = false;
        for i in 0..(*table).capacity {
            let entry = context_slot(table, i);
            if (*entry).node == main
                && RtlEqualUnicodeString(
                    ptr::addr_of!((*entry).name),
                    name,
                    (*table).case_insensitive as u8,
                ) != 0
            {
                present = true;
                break;
            }
        }
        let mut count = 0usize;
        if present {
            for i in 0..(*table).capacity {
                let entry = context_slot(table, i);
                let node = (*entry).node;
                if node.is_null() {
                    continue;
                }
                let matches = if node == main {
                    RtlEqualUnicodeString(
                        ptr::addr_of!((*entry).name),
                        name,
                        (*table).case_insensitive as u8,
                    ) != 0
                } else if include_streams && (*entry).name.Length > (*name).Length {
                    let prefix = UNICODE_STRING {
                        Length: (*name).Length,
                        MaximumLength: (*name).Length,
                        Buffer: (*entry).name.Buffer,
                    };
                    RtlEqualUnicodeString(
                        ptr::addr_of!(prefix),
                        name,
                        (*table).case_insensitive as u8,
                    ) != 0
                        && *(*entry).name.Buffer.add((*name).Length as usize / 2) == b':' as u16
                } else {
                    false
                };
                if matches {
                    (*node).state.opens = 0;
                    (*node).state.indexed = false;
                    ptr::write_bytes(entry, 0, 1);
                    take(node);
                    count += 1;
                }
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        count
    }
}

/// Notify FsRtl that a directory node is delete-pending. Individual watches
/// are still cleaned using their descriptor context during handle cleanup.
/// # Safety
/// Notify state and node are live; caller owns the node main resource and runs
/// at PASSIVE_LEVEL. The operation does not transfer ownership of an IRP.
#[cfg(not(test))]
pub unsafe fn notify_delete_pending(
    notify: *mut NativeNotify,
    node: *mut NativeFileNode,
) -> Result<(), winfsp_driver::status::Status> {
    if notify.is_null() || node.is_null() {
        return Err(winfsp_driver::status::INVALID_PARAMETER);
    }
    // SAFETY: caller guarantees live notify state and a locked directory node.
    unsafe {
        crate::seh::guarded::FsRtlNotifyFullChangeDirectory(
            (*notify).sync,
            ptr::addr_of_mut!((*notify).list),
            node.cast(),
            ptr::null_mut(),
            0,
            0,
            0,
            ptr::null_mut(),
            None,
            ptr::null_mut(),
        )
    }
}

#[cfg(not(test))]
const RENAME_TAG: u32 = u32::from_le_bytes(*b"FspN");
#[derive(Debug, PartialEq, Eq)]
enum RenameSlotState {
    Present,
    Detached,
    Conflict,
}
fn rename_slot_state(
    same_node: bool,
    same_name: bool,
    owner: bool,
    found_elsewhere: bool,
) -> RenameSlotState {
    if same_node {
        if same_name {
            RenameSlotState::Present
        } else {
            RenameSlotState::Conflict
        }
    } else if owner || found_elsewhere {
        RenameSlotState::Conflict
    } else {
        RenameSlotState::Detached
    }
}
#[cfg(not(test))]
#[repr(C)]
struct RenameItem {
    index: usize,
    node: *mut NativeFileNode,
    old: UNICODE_STRING,
    new: UNICODE_STRING,
    source: bool,
    had_handles: bool,
    present: bool,
    held: PERESOURCE,
    removed: bool,
}
/// Preallocated, referenced snapshot. The caller retains the volume rename
/// resource exclusively from preparation through commit or drop.
#[cfg(not(test))]
pub struct RenamePlan {
    table: *mut NativeContextTable,
    owner: *mut NativeFileNode,
    items: *mut RenameItem,
    len: usize,
    old_root: UNICODE_STRING,
    new_root: UNICODE_STRING,
}
#[cfg(not(test))]
unsafe fn rename_prefix(
    table: *mut NativeContextTable,
    name: *const UNICODE_STRING,
    root: *const UNICODE_STRING,
) -> bool {
    // SAFETY: caller holds the table resource and both names are live.
    unsafe {
        if (*name).Length < (*root).Length {
            return false;
        }
        let prefix = UNICODE_STRING {
            Length: (*root).Length,
            MaximumLength: (*root).Length,
            Buffer: (*name).Buffer,
        };
        if RtlEqualUnicodeString(&prefix, root, (*table).case_insensitive as u8) == 0 {
            return false;
        }
        let units = core::slice::from_raw_parts((*name).Buffer, (*name).Length as usize / 2);
        crate::rename::descendant_boundary(units, (*root).Length as usize / 2)
    }
}
#[cfg(not(test))]
unsafe fn release_plan_node(node: *mut NativeFileNode) {
    // SAFETY: caller transfers exactly one plan/table reference at PASSIVE_LEVEL.
    unsafe {
        if dereference(node) {
            crate::file::free_file_node(core::ptr::NonNull::new_unchecked(node.cast()));
        }
    }
}

/// A referenced rename participant whose batch or handle oplock must be broken.
#[cfg(not(test))]
pub struct RenameOplock {
    node: *mut NativeFileNode,
    handle: bool,
}
#[cfg(not(test))]
impl Drop for RenameOplock {
    fn drop(&mut self) {
        // SAFETY: this object owns one node reference, released at PASSIVE_LEVEL.
        unsafe { release_plan_node(self.node) }
    }
}
#[cfg(not(test))]
impl RenameOplock {
    /// Whether two references designate the same node and oplock class.
    pub fn same_node(&self, other: &Self) -> bool {
        self.node == other.node && self.handle == other.handle
    }
    /// Retain a second reference while a rename retry is in progress.
    /// # Safety
    /// This reference is live and released at PASSIVE_LEVEL.
    pub unsafe fn duplicate(&self) -> Result<Self, winfsp_driver::status::Status> {
        // SAFETY: self keeps the node alive while acquiring the new reference.
        if unsafe { reference(self.node) } {
            Ok(Self {
                node: self.node,
                handle: self.handle,
            })
        } else {
            Err(winfsp_driver::status::INSUFFICIENT_RESOURCES)
        }
    }
    /// Start a break after dropping the source and volume rename grants. On a
    /// pending result the callback owns the IRP; retry the complete rename
    /// from the beginning after the callback reports success.
    /// # Safety
    /// The caller owns the live IRP and callback context at PASSIVE_LEVEL and
    /// holds no node, table or rename resource while the break can wait.
    pub unsafe fn begin(
        &self,
        v: *mut crate::volume::Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
        context: PVOID,
        resume: OplockResume,
    ) -> Result<AsyncOplockResult, winfsp_driver::status::Status> {
        // SAFETY: caller supplies the IRP and object lifetime contract.
        unsafe {
            if self.handle {
                break_handle_oplock_async(v, device, self.node, irp, context, resume)
            } else {
                check_oplock_async(
                    v,
                    device,
                    self.node,
                    irp,
                    0,
                    ptr::null_mut(),
                    0,
                    context,
                    resume,
                )
            }
        }
    }

    /// Begin a create share-conflict break after releasing the node grant.
    /// Create retains the shared rename grant to keep its path stable; cleanup
    /// and close do not acquire that grant and can complete the break.
    ///
    /// # Safety
    /// The caller owns the live IRP and callback context at PASSIVE_LEVEL and
    /// holds no node or table grant. Any held rename grant must be shared.
    pub unsafe fn begin_create(
        &self,
        v: *mut crate::volume::Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
        context: PVOID,
        resume: OplockResume,
    ) -> Result<AsyncOplockResult, winfsp_driver::status::Status> {
        // SAFETY: create releases its node grant before beginning the break.
        unsafe {
            if self.handle {
                break_handle_oplock_async(v, device, self.node, irp, context, resume)
            } else {
                check_oplock_async(
                    v,
                    device,
                    self.node,
                    irp,
                    0,
                    ptr::null_mut(),
                    0,
                    context,
                    resume,
                )
            }
        }
    }
}

fn create_oplock_relevant(
    cross: bool,
    stream: bool,
    is_main: bool,
    is_target: bool,
    is_sibling_stream: bool,
) -> bool {
    if !cross {
        is_target
    } else if stream {
        is_main || is_target
    } else {
        is_main || is_sibling_stream
    }
}

fn create_oplock_kind(
    batch: bool,
    handle: bool,
    cross: bool,
    complete_if_oplocked: bool,
) -> Option<bool> {
    if batch {
        Some(false)
    } else if handle && (cross || !complete_if_oplocked) {
        Some(true)
    } else {
        None
    }
}

#[test]
fn create_sharing_break_selects_only_relevant_oplocks() {
    assert!(create_oplock_relevant(false, false, false, true, false));
    assert!(!create_oplock_relevant(false, false, true, false, false));
    assert!(create_oplock_relevant(true, true, true, false, false));
    assert!(create_oplock_relevant(true, true, false, true, true));
    assert!(!create_oplock_relevant(true, true, false, false, true));
    assert!(create_oplock_relevant(true, false, false, false, true));
    assert_eq!(create_oplock_kind(true, true, false, true), Some(false));
    assert_eq!(create_oplock_kind(false, true, false, true), None);
    assert_eq!(create_oplock_kind(false, true, true, true), Some(true));
}

/// Find a batch or handle oplock that can explain a failed create share check.
/// A cross-stream conflict searches the main file and affected streams; a
/// regular conflict searches only the node being opened. The returned object
/// owns a reference and may be used after dropping the caller's node grant.
///
/// # Safety
/// The caller holds the node's exclusive main resource and the volume rename
/// grant. Table and node are live and `open` is the attempted share state.
#[cfg(not(test))]
pub unsafe fn find_create_oplock(
    table: *mut NativeContextTable,
    node: *mut NativeFileNode,
    open: winfsp_driver::nodes::Open,
    complete_if_oplocked: bool,
) -> Result<Option<RenameOplock>, winfsp_driver::status::Status> {
    use winfsp_driver::status::*;
    // SAFETY: caller holds the node grant; the table lock protects the scan,
    // and any selected node receives an independent reference before unlock.
    unsafe {
        if table.is_null() || node.is_null() {
            return Err(INVALID_PARAMETER);
        }
        KeEnterCriticalRegion();
        ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
        let main = if (*node).main_file.is_null() {
            node
        } else {
            (*node).main_file
        };
        let stream = main != node;
        let cross = (*main).cross_share.check(stream, open).is_err();
        let mut selected = Ok(None);
        for i in 0..(*table).capacity {
            let candidate = (*context_slot(table, i)).node;
            if candidate.is_null() || (*candidate).state.handles == 0 {
                continue;
            }
            let relevant = create_oplock_relevant(
                cross,
                stream,
                candidate == main,
                candidate == node,
                (*candidate).main_file == main,
            );
            if !relevant {
                continue;
            }
            let oplock = ptr::addr_of_mut!((*candidate).header.__bindgen_anon_1.Oplock);
            let batch = FsRtlCurrentBatchOplock(oplock) != 0;
            let handle = !batch && FsRtlCurrentOplockH(oplock) != 0;
            if let Some(handle) = create_oplock_kind(batch, handle, cross, complete_if_oplocked) {
                selected = if reference(candidate) {
                    Ok(Some(RenameOplock {
                        node: candidate,
                        handle,
                    }))
                } else {
                    Err(INSUFFICIENT_RESOURCES)
                };
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        selected
    }
}

/// Find and reference one live batch or handle oplock on either rename subtree.
/// Repeat after each completed break and reacquire the rename grant before
/// searching again, as opens and renames may occur while the grant is dropped.
/// # Safety
/// Caller holds the exclusive volume rename grant and source node grant;
/// table, owner and the counted target name remain live at PASSIVE_LEVEL.
#[cfg(not(test))]
pub unsafe fn find_rename_oplock(
    table: *mut NativeContextTable,
    owner: *mut NativeFileNode,
    new_name: *const UNICODE_STRING,
    requester: PFILE_OBJECT,
) -> Result<Option<RenameOplock>, winfsp_driver::status::Status> {
    use winfsp_driver::status::*;
    // SAFETY: the table resource protects slots and each selected node receives
    // a reference before the lock is released.
    unsafe {
        if table.is_null() || owner.is_null() || requester.is_null() || !valid_name(new_name) {
            return Err(INVALID_PARAMETER);
        }
        let old = ptr::addr_of!((*owner.cast::<crate::file::OwnedFileNode>()).name);
        KeEnterCriticalRegion();
        ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
        let mut result = Ok(None);
        for i in 0..(*table).capacity {
            let slot = context_slot(table, i);
            let node = (*slot).node;
            if node.is_null()
                || (*node).state.handles == 0
                || (node == owner
                    && (*node).state.handles == 1
                    && (*requester).FsContext == owner.cast()
                    && (*requester).Flags & FO_CLEANUP_COMPLETE == 0)
                || !(rename_prefix(table, ptr::addr_of!((*slot).name), old)
                    || rename_prefix(table, ptr::addr_of!((*slot).name), new_name))
            {
                continue;
            }
            let oplock = ptr::addr_of_mut!((*node).header.__bindgen_anon_1.Oplock);
            let batch = FsRtlCurrentBatchOplock(oplock) != 0;
            let handle = !batch && FsRtlCurrentOplockH(oplock) != 0;
            if batch || handle {
                result = if reference(node) {
                    Ok(Some(RenameOplock { node, handle }))
                } else {
                    Err(INSUFFICIENT_RESOURCES)
                };
                break;
            }
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        result
    }
}
#[cfg(not(test))]
impl Drop for RenamePlan {
    fn drop(&mut self) {
        // SAFETY: plan owns each reference and uncommitted replacement name;
        // the caller retains the volume and rename grant during this drop.
        unsafe {
            for i in 0..self.len {
                let item = &mut *self.items.add(i);
                if !item.held.is_null() {
                    ExReleaseResourceLite(item.held);
                    item.held = ptr::null_mut();
                }
                if !item.new.Buffer.is_null() {
                    ExFreePoolWithTag(item.new.Buffer.cast(), RENAME_TAG);
                }
                if item.removed {
                    release_plan_node(item.node);
                }
                release_plan_node(item.node);
            }
            if !self.items.is_null() {
                ExFreePoolWithTag(self.items.cast(), RENAME_TAG);
            }
        }
    }
}
/// Snapshot rename participants and preallocate every replacement name before
/// issuing the user-mode rename. This takes references under the table lock;
/// allocation, image flush and oplock inspection happen after releasing it.
/// # Safety
/// PASSIVE_LEVEL; caller owns source node and the volume rename resource
/// exclusively from entry through plan commit/drop. Table and `new_name` live.
#[cfg(not(test))]
pub unsafe fn prepare_subtree_rename(
    table: *mut NativeContextTable,
    owner: *mut NativeFileNode,
    new_name: *const UNICODE_STRING,
    replace: bool,
    posix: bool,
) -> Result<RenamePlan, winfsp_driver::status::Status> {
    use winfsp_driver::status::*;
    // SAFETY: caller serializes renames/publication and protects input objects.
    unsafe {
        if table.is_null() || owner.is_null() || !valid_name(new_name) || (*new_name).Length == 0 {
            return Err(INVALID_PARAMETER);
        }
        let old = ptr::addr_of!((*owner.cast::<crate::file::OwnedFileNode>()).name);
        if !valid_name(old) || (*old).Length == 0 {
            return Err(INVALID_PARAMETER);
        }
        let (capacity, items) = loop {
            KeEnterCriticalRegion();
            ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
            let capacity = (*table).capacity;
            ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
            KeLeaveCriticalRegion();
            let bytes = capacity
                .checked_mul(mem::size_of::<RenameItem>())
                .ok_or(INSUFFICIENT_RESOURCES)?;
            let items = ExAllocatePool2(0x40, bytes.max(1) as u64, RENAME_TAG).cast::<RenameItem>();
            if items.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            KeEnterCriticalRegion();
            ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*table).lock), 1);
            if (*table).capacity == capacity {
                break (capacity, items);
            }
            ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
            KeLeaveCriticalRegion();
            ExFreePoolWithTag(items.cast(), RENAME_TAG);
        };
        let mut plan = RenamePlan {
            table,
            owner,
            items,
            len: 0,
            old_root: ptr::read(old),
            new_root: ptr::read(new_name),
        };
        let equal = RtlEqualUnicodeString(old, new_name, (*table).case_insensitive as u8) != 0;
        let overlap =
            !equal && (rename_prefix(table, new_name, old) || rename_prefix(table, old, new_name));
        let mut failure = if overlap {
            Some(INVALID_PARAMETER)
        } else {
            None
        };
        let mut found = false;
        if failure.is_none() {
            for i in 0..capacity {
                let slot = context_slot(table, i);
                let node = (*slot).node;
                if node.is_null() {
                    continue;
                }
                let source = rename_prefix(table, ptr::addr_of!((*slot).name), old);
                let target = !source && rename_prefix(table, ptr::addr_of!((*slot).name), new_name);
                if !source && !target {
                    continue;
                }
                if node == owner {
                    found = true;
                }
                if target && !replace {
                    failure = Some(Status(0xc0000035));
                    break;
                }
                if target
                    && (*slot).name.Length > (*new_name).Length
                    && *(*slot).name.Buffer.add((*new_name).Length as usize / 2) == b'\\' as u16
                {
                    failure = Some(Status(0xc0000022));
                    break;
                }
                if node != owner
                    && crate::rename::open_child_conflicts(
                        (*node).state.handles,
                        posix,
                        (*node).state.all_share_delete()
                            && (*node).cross_share.streams_share_delete(),
                    )
                {
                    failure = Some(if posix {
                        winfsp_driver::nodes::SHARING_VIOLATION
                    } else {
                        Status(0xc0000022)
                    });
                    break;
                }
                if !reference(node) {
                    failure = Some(INSUFFICIENT_RESOURCES);
                    break;
                }
                plan.items.add(plan.len).write(RenameItem {
                    index: i,
                    node,
                    old: ptr::read(ptr::addr_of!((*slot).name)),
                    new: mem::zeroed(),
                    source,
                    had_handles: (*node).state.handles != 0,
                    present: true,
                    held: ptr::null_mut(),
                    removed: false,
                });
                plan.len += 1;
            }
        }
        if !found && failure.is_none() {
            failure = Some(Status(0xc0000034));
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        if let Some(status) = failure {
            return Err(status);
        }
        let old_len = (*old).Length as usize;
        let new_len = (*new_name).Length as usize;
        // Flush cleaned descendants before name mutation, without the table
        // lock or a top-level IRP that could inherit unrelated node grants.
        let top = IoGetTopLevelIrp();
        IoSetTopLevelIrp(ptr::null_mut());
        for i in (0..plan.len).rev() {
            let item = &*plan.items.add(i);
            let nested = item.source
                && item.old.Length as usize > old_len
                && *item.old.Buffer.add(old_len / 2) == b'\\' as u16;
            if item.had_handles || (item.source && !nested) {
                continue;
            }
            let owner = item.node.cast::<crate::file::OwnedFileNode>();
            let sections = ptr::addr_of_mut!((*owner).sections);
            if MmDoesFileHaveUserWritableReferences(sections) != 0 {
                continue;
            }
            let mut io: IO_STATUS_BLOCK = mem::zeroed();
            let _ = crate::seh::guarded::CcFlushCache(sections, ptr::null_mut(), 0, &mut io);
            MmForceSectionClosed(sections, 0);
        }
        IoSetTopLevelIrp(top);
        for i in 0..plan.len {
            let item = &mut *plan.items.add(i);
            let owned = item.node.cast::<crate::file::OwnedFileNode>();
            if item.node != owner
                && (FsRtlCurrentBatchOplock(ptr::addr_of_mut!(
                    (*item.node).header.__bindgen_anon_1.Oplock
                )) != 0
                    || FsRtlCurrentOplockH(ptr::addr_of_mut!(
                        (*item.node).header.__bindgen_anon_1.Oplock
                    )) != 0)
            {
                return Err(Status(0xc00000d8));
            }
            if !item.source {
                if !(*owned).sections.ImageSectionObject.is_null()
                    && MmFlushImageSection(
                        ptr::addr_of_mut!((*owned).sections),
                        _MMFLUSH_TYPE_MmFlushForDelete,
                    ) == 0
                {
                    return Err(Status(0xc0000022));
                }
                continue;
            }
            let suffix = item.old.Length as usize - old_len;
            let n = new_len
                .checked_add(suffix)
                .filter(|&v| v + 2 <= u16::MAX as usize)
                .ok_or(INVALID_PARAMETER)?;
            let buffer = ExAllocatePool2(0x40, (n + 2) as u64, RENAME_TAG).cast::<u16>();
            if buffer.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            item.new = UNICODE_STRING {
                Buffer: buffer,
                Length: n as u16,
                MaximumLength: (n + 2) as u16,
            };
            ptr::copy_nonoverlapping(
                (*new_name).Buffer.cast::<u8>(),
                buffer.cast::<u8>(),
                new_len,
            );
            ptr::copy_nonoverlapping(
                item.old.Buffer.cast::<u8>().add(old_len),
                buffer.cast::<u8>().add(new_len),
                suffix,
            );
            buffer.add(n / 2).write(0);
        }
        Ok(plan)
    }
}

#[cfg(not(test))]
impl RenamePlan {
    /// Commit all preallocated names in one table critical section. Foreign
    /// resources are acquired outside the table lock in deterministic order.
    /// # Safety
    /// Same exclusive rename grant and source-node grant as preparation; all
    /// plan nodes are referenced and no external user of a name may retain a raw
    /// name pointer without its node resource. Caller runs at PASSIVE_LEVEL.
    pub unsafe fn commit(&mut self) -> Result<(), winfsp_driver::status::Status> {
        use winfsp_driver::status::*;
        // SAFETY: caller retains the rename grant; plan owns referenced nodes.
        unsafe {
            let owner_root = root(self.owner);
            let mut previous = 0usize;
            loop {
                let mut best: PERESOURCE = ptr::null_mut();
                let mut item_index = 0;
                for i in 0..self.len {
                    let item = &*self.items.add(i);
                    let root_node = root(item.node);
                    if root_node == owner_root {
                        continue;
                    }
                    let resource = ptr::addr_of_mut!((*(*root_node).nonpaged).main);
                    let address = resource.addr();
                    if address > previous && (best.is_null() || address < best.addr()) {
                        best = resource;
                        item_index = i;
                    }
                }
                if best.is_null() {
                    break;
                }
                if ExAcquireResourceExclusiveLite(best, 1) == 0 {
                    for i in (0..self.len).rev() {
                        let item = &mut *self.items.add(i);
                        if !item.held.is_null() {
                            ExReleaseResourceLite(item.held);
                            item.held = ptr::null_mut();
                        }
                    }
                    return Err(INSUFFICIENT_RESOURCES);
                }
                (*self.items.add(item_index)).held = best;
                previous = best.addr();
            }
            KeEnterCriticalRegion();
            ExAcquireResourceExclusiveLite(ptr::addr_of_mut!((*self.table).lock), 1);
            let mut valid = true;
            for i in 0..self.len {
                let item = &mut *self.items.add(i);
                let slot = context_slot(self.table, item.index);
                let same_node = (*slot).node == item.node;
                let same_name = same_node
                    && (*slot).name.Buffer == item.old.Buffer
                    && (*slot).name.Length == item.old.Length;
                let found_elsewhere = !same_node
                    && (0..(*self.table).capacity)
                        .any(|j| (*context_slot(self.table, j)).node == item.node);
                match rename_slot_state(
                    same_node,
                    same_name,
                    item.node == self.owner,
                    found_elsewhere,
                ) {
                    RenameSlotState::Present => {}
                    RenameSlotState::Detached => item.present = false,
                    RenameSlotState::Conflict => {
                        valid = false;
                        break;
                    }
                }
            }
            if valid {
                for i in 0..(*self.table).capacity {
                    let slot = context_slot(self.table, i);
                    if (*slot).node.is_null() {
                        continue;
                    }
                    if (rename_prefix(
                        self.table,
                        ptr::addr_of!((*slot).name),
                        ptr::addr_of!(self.old_root),
                    ) || rename_prefix(
                        self.table,
                        ptr::addr_of!((*slot).name),
                        ptr::addr_of!(self.new_root),
                    )) && !(0..self.len).any(|j| {
                        let item = &*self.items.add(j);
                        item.present && item.index == i && item.node == (*slot).node
                    }) {
                        valid = false;
                        break;
                    }
                }
            }
            if valid {
                for i in 0..self.len {
                    let item = &mut *self.items.add(i);
                    if !item.present {
                        continue;
                    }
                    let slot = context_slot(self.table, item.index);
                    if item.source {
                        (*slot).name = ptr::read(ptr::addr_of!(item.new));
                        (*item.node.cast::<crate::file::OwnedFileNode>()).name =
                            ptr::read(ptr::addr_of!(item.new));
                        item.new.Buffer = ptr::null_mut();
                    } else {
                        (*item.node).state.opens = 0;
                        (*item.node).state.indexed = false;
                        ptr::write_bytes(slot, 0, 1);
                        item.removed = true;
                    }
                }
            }
            ExReleaseResourceLite(ptr::addr_of_mut!((*self.table).lock));
            KeLeaveCriticalRegion();
            for i in (0..self.len).rev() {
                let item = &mut *self.items.add(i);
                if !item.held.is_null() {
                    ExReleaseResourceLite(item.held);
                    item.held = ptr::null_mut();
                }
            }
            if !valid {
                return Err(INTERNAL_ERROR);
            }
            for i in 0..self.len {
                let item = &mut *self.items.add(i);
                if item.source && item.present {
                    let inline = item
                        .node
                        .cast::<crate::file::OwnedFileNode>()
                        .add(1)
                        .cast::<u16>();
                    if item.old.Buffer != inline {
                        ExFreePoolWithTag(item.old.Buffer.cast(), RENAME_TAG);
                    }
                    item.old.Buffer = ptr::null_mut();
                }
            }
            Ok(())
        }
    }
}

/// Referenced snapshot of indexed nodes with nonzero open count. Holds one
/// reference per returned node and releases all references on drop.
#[cfg(not(test))]
pub struct OpenNodeSnapshot {
    nodes: *mut *mut NativeFileNode,
    len: usize,
}
#[cfg(not(test))]
impl OpenNodeSnapshot {
    pub fn as_slice(&self) -> &[*mut NativeFileNode] {
        // SAFETY: snapshot owns an initialized array for its entire lifetime.
        unsafe { core::slice::from_raw_parts(self.nodes, self.len) }
    }
}
#[cfg(not(test))]
impl Drop for OpenNodeSnapshot {
    fn drop(&mut self) {
        // SAFETY: snapshot exclusively owns these references and array; its
        // owner must drop it at PASSIVE_LEVEL after releasing node resources.
        unsafe {
            for &node in self.as_slice() {
                release_plan_node(node);
            }
            ExFreePoolWithTag(self.nodes.cast(), RENAME_TAG);
        }
    }
}
/// Snapshot every open indexed node without truncation or allocation under the
/// context-table lock. Allocation/reference failure releases all prior refs.
/// # Safety
/// Table is live at PASSIVE_LEVEL; caller drops the result at PASSIVE_LEVEL.
#[cfg(not(test))]
pub unsafe fn snapshot_open_nodes(
    table: *mut NativeContextTable,
) -> Result<OpenNodeSnapshot, winfsp_driver::status::Status> {
    use winfsp_driver::status::*;
    // SAFETY: caller protects the table; growth blocks stay pinned.
    unsafe {
        if table.is_null() {
            return Err(INVALID_PARAMETER);
        }
        let (capacity, nodes) = loop {
            KeEnterCriticalRegion();
            ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
            let capacity = (*table).capacity;
            ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
            KeLeaveCriticalRegion();
            let bytes = capacity
                .checked_mul(mem::size_of::<*mut NativeFileNode>())
                .ok_or(INSUFFICIENT_RESOURCES)?;
            let nodes = ExAllocatePool2(0x40, bytes.max(1) as u64, RENAME_TAG)
                .cast::<*mut NativeFileNode>();
            if nodes.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            KeEnterCriticalRegion();
            ExAcquireResourceSharedLite(ptr::addr_of_mut!((*table).lock), 1);
            if (*table).capacity == capacity {
                break (capacity, nodes);
            }
            ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
            KeLeaveCriticalRegion();
            ExFreePoolWithTag(nodes.cast(), RENAME_TAG);
        };
        let mut snapshot = OpenNodeSnapshot { nodes, len: 0 };
        let mut failed = false;
        for i in 0..capacity {
            let n = (*context_slot(table, i)).node;
            if n.is_null() || (*n).state.opens == 0 {
                continue;
            }
            if !reference(n) {
                failed = true;
                break;
            }
            nodes.add(snapshot.len).write(n);
            snapshot.len += 1;
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*table).lock));
        KeLeaveCriticalRegion();
        if failed {
            Err(INSUFFICIENT_RESOURCES)
        } else {
            Ok(snapshot)
        }
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    #[test]
    fn rename_snapshot_allows_only_detached_children() {
        assert_eq!(
            rename_slot_state(true, true, false, false),
            RenameSlotState::Present
        );
        assert_eq!(
            rename_slot_state(false, false, false, false),
            RenameSlotState::Detached
        );
        assert_eq!(
            rename_slot_state(false, false, true, false),
            RenameSlotState::Conflict
        );
        assert_eq!(
            rename_slot_state(false, false, false, true),
            RenameSlotState::Conflict
        );
        assert_eq!(
            rename_slot_state(true, false, false, false),
            RenameSlotState::Conflict
        );
    }
    #[test]
    fn stream_fast_info_never_outlives_main_basic_metadata() {
        assert_eq!(fast_snapshot_expiration(false, 123), 123);
        assert_eq!(fast_snapshot_expiration(true, 123), 0);
        assert_eq!(fast_snapshot_expiration(true, u64::MAX), 0);
    }
    #[test]
    fn context_growth_keeps_initial_and_existing_slots_stable() {
        #[repr(C)]
        struct Block {
            header: ContextGrowth,
            slots: [ContextEntry; 2],
        }
        // SAFETY: zero is valid for the WDK lock and pointer-only test records;
        // this test does not invoke kernel resource operations.
        unsafe {
            let mut table: NativeContextTable = mem::zeroed();
            let mut initial: [ContextEntry; 2] = mem::zeroed();
            let mut first: Block = mem::zeroed();
            let mut second: Block = mem::zeroed();
            table.slots = initial.as_mut_ptr();
            table.capacity = 2;
            let saved = context_slot(&mut table, 1);
            first.header.start = 2;
            first.header.len = 2;
            table.growth = &mut first.header;
            table.capacity = 4;
            assert_eq!(context_slot(&mut table, 1), saved);
            assert_eq!(context_slot(&mut table, 2), first.slots.as_mut_ptr());
            let grown = context_slot(&mut table, 3);
            second.header.start = 4;
            second.header.len = 2;
            second.header.next = &mut first.header;
            table.growth = &mut second.header;
            table.capacity = 6;
            assert_eq!(context_slot(&mut table, 1), saved);
            assert_eq!(context_slot(&mut table, 3), grown);
            assert_eq!(context_slot(&mut table, 4), second.slots.as_mut_ptr());
        }
        assert_eq!(next_context_growth(0).unwrap().0, 64);
        assert_eq!(next_context_growth(256).unwrap().0, 512);
        let mut capacity = 256;
        while capacity <= 4096 {
            capacity = next_context_growth(capacity).unwrap().0;
        }
        assert_eq!(capacity, 8192);
        assert!(next_context_growth(usize::MAX).is_none());
    }
    #[test]
    fn stream_change_mapping() {
        assert_eq!(
            stream_notification(
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE,
                FILE_ACTION_REMOVED
            ),
            (
                FILE_NOTIFY_CHANGE_STREAM_NAME | FILE_NOTIFY_CHANGE_STREAM_SIZE,
                FILE_ACTION_REMOVED_STREAM
            )
        );
        assert_eq!(
            stream_notification(FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_ACTION_MODIFIED),
            (FILE_NOTIFY_CHANGE_STREAM_WRITE, FILE_ACTION_MODIFIED_STREAM)
        );
        assert_eq!(
            stream_notification(0, FILE_ACTION_ADDED),
            (0, FILE_ACTION_ADDED_STREAM)
        );
    }
    #[test]
    fn fast_information_uses_windows_layouts() {
        let info = winfsp_driver::nodes::FileInfo {
            allocation_size: 8192,
            file_size: 5000,
            attributes: 0,
            creation_time: 11,
            ..Default::default()
        };
        let mut out = [0u8; 56];
        assert_eq!(
            encode_fast_query(4, info, false, false, &mut out).unwrap(),
            40
        );
        assert_eq!(u64::from_le_bytes(out[..8].try_into().unwrap()), 11);
        assert_eq!(u32::from_le_bytes(out[32..36].try_into().unwrap()), 0x80);
        assert_eq!(
            encode_fast_query(5, info, true, true, &mut out).unwrap(),
            24
        );
        assert_eq!(u64::from_le_bytes(out[..8].try_into().unwrap()), 8192);
        assert_eq!(u64::from_le_bytes(out[8..16].try_into().unwrap()), 5000);
        assert_eq!(&out[20..22], &[1, 1]);
        assert_eq!(
            encode_fast_query(34, info, false, false, &mut out).unwrap(),
            56
        );
        assert_eq!(u64::from_le_bytes(out[40..48].try_into().unwrap()), 5000);
    }
}
