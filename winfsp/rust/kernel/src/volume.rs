//! Control channel and per-volume kernel state.
use crate::{devices, dispatch, queue, transport, wdk::*};
use core::{
    fmt::Write,
    mem::{self, MaybeUninit},
    ptr,
};
use winfsp_driver::{control, status::*, volume::Params};

const TAG: u32 = u32::from_le_bytes(*b"vpsF");
const NONPAGED: u64 = 0x40;
const MJ_FS_CONTROL: u8 = IRP_MJ_FILE_SYSTEM_CONTROL as u8;
const MJ_DEVICE_CONTROL: u8 = IRP_MJ_DEVICE_CONTROL as u8;

#[repr(C)]
pub struct Volume {
    pub queue: MaybeUninit<queue::Queue>,
    pub readiness: Readiness,
    timer: MaybeUninit<crate::timer::QueueTimer>,
    timer_started: bool,
    pub params: Params,
    pub stats: crate::fsctl::Statistics,
    pub metadata: crate::metacache::Cache,
    mountdev: control::MountDevice,
    mount_id: [u8; 16],
    mount_ready: core::sync::atomic::AtomicBool,
    mountpoint: [u8; 2048],
    mountpoint_len: usize,
    pub files: MaybeUninit<crate::resources::NativeContextTable>,
    pub notify: MaybeUninit<crate::resources::NativeNotify>,
    pub notify_session: MaybeUninit<crate::fsctl::NotificationSession>,
    slots: *mut crate::resources::ContextEntry,
    pub rundown: MaybeUninit<_EX_RUNDOWN_REF>,
    references: core::sync::atomic::AtomicUsize,
    gate_closed: bool,
    reap_next: *mut Volume,
    reap_queued: bool,
    live_next: *mut Volume,
    live_linked: bool,
    lifecycle: _KMUTANT,
    stopping: core::sync::atomic::AtomicBool,
    provider_rundown: MaybeUninit<_EX_RUNDOWN_REF>,
    provider_closing: core::sync::atomic::AtomicBool,
    provider_calls: core::sync::atomic::AtomicUsize,
    provider_initialized: bool,
    provider_closed: bool,
    canceled: bool,
    cleaned: bool,
    pub link: devices::VolumeLink,
    pub mup: devices::MupEntry,
    pub pair: MaybeUninit<devices::VolumePair>,
    pub network: bool,
    pub name: [u16; 64],
    pub name_len: usize,
    leases: *mut VpbNode,
    swap_vpb: PVPB,
    detached_vpb: PVPB,
}

/// Gate ordinary file and volume-info requests until the first empty
/// transaction announces that the user-mode filesystem is ready.
pub struct Readiness(core::sync::atomic::AtomicBool);
impl Default for Readiness {
    fn default() -> Self {
        Self::new()
    }
}
impl Readiness {
    pub const fn new() -> Self {
        Self(core::sync::atomic::AtomicBool::new(false))
    }
    pub fn is_ready(&self) -> bool {
        self.0.load(core::sync::atomic::Ordering::Acquire)
    }
    fn observe(&self, input: u32, output: u32) {
        if input == 0 && output == 0 {
            self.0.store(true, core::sync::atomic::Ordering::Release);
        }
    }
}
/// # Safety
/// `volume` must be a live volume protected by a Reference.
pub unsafe fn ready(volume: *mut Volume) -> bool {
    if volume.is_null() {
        return false;
    }
    // SAFETY: caller holds the volume lifetime through this atomic read.
    unsafe { (*volume).readiness.is_ready() }
}
#[repr(C)]
struct VpbNode {
    next: *mut VpbNode,
    lease: devices::VpbLease,
}
struct Name {
    text: [u16; 64],
    len: usize,
}
impl Write for Name {
    fn write_str(&mut self, value: &str) -> core::fmt::Result {
        for c in value.encode_utf16() {
            if self.len == self.text.len() {
                return Err(core::fmt::Error);
            }
            self.text[self.len] = c;
            self.len += 1;
        }
        Ok(())
    }
}
unsafe fn volume_name() -> Result<Name, Status> {
    // SAFETY: GUID is plain old data and the WDK writes it on successful return.
    let mut guid: GUID = unsafe { mem::zeroed() };
    let mut status = 0;
    for _ in 0..3 {
        // SAFETY: the UUID output pointer is writable and valid for the call.
        status = unsafe { ExUuidCreate(&mut guid) };
        if status >= 0 {
            break;
        }
    }
    if status < 0 {
        return Err(Status(status as u32));
    }
    let mut name = Name {
        text: [0; 64],
        len: 0,
    };
    write!(&mut name, "\\Device\\Volume{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}", guid.Data1, guid.Data2, guid.Data3, guid.Data4[0], guid.Data4[1], guid.Data4[2], guid.Data4[3], guid.Data4[4], guid.Data4[5], guid.Data4[6], guid.Data4[7]).map_err(|_| INTERNAL_ERROR)?;
    Ok(name)
}

unsafe fn noop_register(_: PDEVICE_OBJECT, _: PDEVICE_OBJECT) -> NTSTATUS {
    INVALID_DEVICE_REQUEST.0 as i32
}
unsafe fn noop_unregister(_: PDEVICE_OBJECT, _: PDEVICE_OBJECT) {}

unsafe fn create_volume(
    globals: *mut crate::driver::Globals,
    device: PDEVICE_OBJECT,
    file: PFILE_OBJECT,
) -> Result<(), Status> {
    // SAFETY: caller owns live control device and file object; the I/O manager
    // supplies the counted file name in resident kernel storage.
    unsafe {
        let filename = (*file).FileName;
        if filename.Length > filename.MaximumLength
            || filename.Length & 1 != 0
            || (filename.Length != 0
                && (filename.Buffer.is_null() || !filename.Buffer.is_aligned()))
        {
            return Err(INVALID_PARAMETER);
        }
        let encoded: &[u16] = if filename.Length == 0 {
            &[]
        } else {
            core::slice::from_raw_parts(filename.Buffer, filename.Length as usize / 2)
        };
        let network = (*device).DeviceType == 0x14;
        let Some(params) =
            control::create_channel(encoded, !(*file).RelatedFileObject.is_null(), network)?
        else {
            return Ok(());
        };
        let mut reservation = reserve_reaper(ptr::addr_of_mut!((*globals).reapers))?;
        let extra = crate::fsext::extra_size(&params)?;
        let name = volume_name()?;
        let p = ExAllocatePool2(NONPAGED, mem::size_of::<Volume>() as u64, TAG).cast::<Volume>();
        if p.is_null() {
            return Err(INSUFFICIENT_RESOURCES);
        }
        p.write(Volume {
            queue: MaybeUninit::uninit(),
            readiness: Readiness::new(),
            timer: MaybeUninit::uninit(),
            timer_started: false,
            params,
            stats: crate::fsctl::Statistics::new(),
            metadata: crate::metacache::Cache::new(),
            mountdev: control::MountDevice::default(),
            mount_id: [0; 16],
            mount_ready: core::sync::atomic::AtomicBool::new(false),
            mountpoint: [0; 2048],
            mountpoint_len: 0,
            files: MaybeUninit::uninit(),
            notify: MaybeUninit::uninit(),
            notify_session: MaybeUninit::uninit(),
            slots: ptr::null_mut(),
            rundown: MaybeUninit::uninit(),
            references: core::sync::atomic::AtomicUsize::new(0),
            gate_closed: false,
            reap_next: ptr::null_mut(),
            reap_queued: false,
            live_next: ptr::null_mut(),
            live_linked: false,
            lifecycle: mem::zeroed(),
            stopping: core::sync::atomic::AtomicBool::new(false),
            provider_rundown: MaybeUninit::uninit(),
            provider_closing: core::sync::atomic::AtomicBool::new(false),
            provider_calls: core::sync::atomic::AtomicUsize::new(0),
            provider_initialized: false,
            provider_closed: false,
            canceled: false,
            cleaned: false,
            link: devices::VolumeLink::new(),
            mup: devices::MupEntry::new(),
            pair: MaybeUninit::uninit(),
            network,
            name: name.text,
            name_len: name.len,
            leases: ptr::null_mut(),
            swap_vpb: ptr::null_mut(),
            detached_vpb: ptr::null_mut(),
        });
        let status = queue::initialize(
            (*p).queue.as_mut_ptr(),
            (*p).params.capacity(),
            transport::cancel,
            p.cast(),
        );
        if status < 0 {
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(Status(status as u32));
        }
        ExInitializeRundownProtection((*p).rundown.as_mut_ptr());
        KeInitializeMutex(ptr::addr_of_mut!((*p).lifecycle), 0);
        ExInitializeRundownProtection((*p).provider_rundown.as_mut_ptr());
        // Further blocks are allocated by the table on demand.
        const INITIAL_FILE_CAPACITY: usize = 256;
        (*p).slots = ExAllocatePool2(
            NONPAGED,
            (mem::size_of::<crate::resources::ContextEntry>() * INITIAL_FILE_CAPACITY) as u64,
            TAG,
        )
        .cast();
        if (*p).slots.is_null() {
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(INSUFFICIENT_RESOURCES);
        }
        let case_insensitive =
            u32::from_le_bytes((*p).params.bytes()[36..40].try_into().unwrap()) & 1 == 0;
        let status = crate::resources::initialize_table(
            (*p).files.as_mut_ptr(),
            (*p).slots,
            INITIAL_FILE_CAPACITY,
            case_insensitive,
        );
        if status < 0 {
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(Status(status as u32));
        }
        #[cfg(not(test))]
        if let Err(error) = crate::resources::initialize_notify((*p).notify.as_mut_ptr()) {
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        if let Err(error) = crate::fsctl::initialize_session((*p).notify_session.as_mut_ptr()) {
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        if let Err(error) = (*p).stats.initialize() {
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        let params = (*p).params.bytes();
        let sector = u16::from_le_bytes([params[2], params[3]]);
        let serial = u32::from_le_bytes(params[16..20].try_into().unwrap());
        let mut prefix = [0u16; 192];
        let mut prefix_len = 0;
        if network {
            for item in params[40..424].as_chunks::<2>().0.iter() {
                let c = u16::from_le_bytes([item[0], item[1]]);
                if c == 0 {
                    break;
                }
                prefix[prefix_len] = c;
                prefix_len += 1;
            }
        }
        if let Err(error) = (*p).link.set_prefix(&prefix[..prefix_len]) {
            (*p).stats.destroy();
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        let nameslice = &(&(*p).name)[..(*p).name_len];
        let pair = if network {
            devices::create_network_unpublished(
                (*device).DriverObject,
                nameslice,
                sector,
                p.cast(),
                extra,
            )
        } else {
            devices::create_volume_pair(
                (*device).DriverObject,
                &(*globals).devices,
                nameslice,
                false,
                sector,
                p.cast(),
                extra,
                devices::MupCallbacks {
                    register: noop_register,
                    unregister: noop_unregister,
                },
            )
        };
        let pair = match pair {
            Ok(pair) => pair,
            Err(status) => {
                (*p).stats.destroy();
                crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
                #[cfg(not(test))]
                crate::resources::destroy_notify((*p).notify.as_mut_ptr());
                crate::resources::destroy_table((*p).files.as_mut_ptr());
                ExFreePoolWithTag((*p).slots.cast(), TAG);
                ptr::drop_in_place(p);
                ExFreePoolWithTag(p.cast(), TAG);
                return Err(status);
            }
        };
        (*p).pair.write(pair);
        if let Err(error) = crate::fsext::init((*(*p).pair.as_ptr()).volume, &(*p).params) {
            if network {
                devices::delete_network_volume(
                    (*p).pair.assume_init_mut(),
                    ptr::addr_of_mut!((*globals).mup),
                    ptr::addr_of_mut!((*p).mup),
                );
            } else {
                devices::delete_volume_pair(
                    &(*globals).devices,
                    (*p).pair.assume_init_mut(),
                    noop_unregister,
                );
            }
            (*p).stats.destroy();
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        (*p).provider_initialized = crate::fsext::enabled(&(*p).params);
        if !network {
            (*p).swap_vpb = ExAllocatePool2(NONPAGED, mem::size_of::<VPB>() as u64, TAG).cast();
            if (*p).swap_vpb.is_null() {
                finish_provider(p);
                devices::delete_volume_pair(
                    &(*globals).devices,
                    (*p).pair.assume_init_mut(),
                    noop_unregister,
                );
                (*p).stats.destroy();
                crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
                #[cfg(not(test))]
                crate::resources::destroy_notify((*p).notify.as_mut_ptr());
                crate::resources::destroy_table((*p).files.as_mut_ptr());
                ExFreePoolWithTag((*p).slots.cast(), TAG);
                ptr::drop_in_place(p);
                ExFreePoolWithTag(p.cast(), TAG);
                return Err(INSUFFICIENT_RESOURCES);
            }
        }
        let status = crate::timer::start(
            (*p).timer.as_mut_ptr(),
            (*p).queue.as_mut_ptr(),
            1000,
            transport::cancel,
            p.cast(),
        );
        if status < 0 {
            finish_provider(p);
            if network {
                devices::delete_network_volume(
                    (*p).pair.assume_init_mut(),
                    ptr::addr_of_mut!((*globals).mup),
                    ptr::addr_of_mut!((*p).mup),
                );
            } else {
                devices::delete_volume_pair(
                    &(*globals).devices,
                    (*p).pair.assume_init_mut(),
                    noop_unregister,
                );
            }
            (*p).stats.destroy();
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            if !(*p).swap_vpb.is_null() {
                ExFreePoolWithTag((*p).swap_vpb.cast(), TAG);
            }
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(Status(status as u32));
        }
        (*p).timer_started = true;
        if let Err(status) = devices::VolumeList::register(
            ptr::addr_of_mut!((*globals).volumes),
            ptr::addr_of_mut!((*p).link),
            (*p).pair.as_mut_ptr(),
            serial,
        ) {
            crate::timer::stop((*p).timer.as_mut_ptr());
            finish_provider(p);
            if network {
                devices::delete_network_volume(
                    (*p).pair.assume_init_mut(),
                    ptr::addr_of_mut!((*globals).mup),
                    ptr::addr_of_mut!((*p).mup),
                );
            } else {
                devices::delete_volume_pair(
                    &(*globals).devices,
                    (*p).pair.assume_init_mut(),
                    noop_unregister,
                );
            }
            (*p).stats.destroy();
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            if !(*p).swap_vpb.is_null() {
                ExFreePoolWithTag((*p).swap_vpb.cast(), TAG);
            }
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(status);
        }
        devices::activate_volume_pair((*p).pair.assume_init_ref());
        if network
            && let Err(error) = devices::publish_network(
                (*p).pair.assume_init_mut(),
                &(*globals).devices,
                ptr::addr_of_mut!((*globals).mup),
                ptr::addr_of_mut!((*p).mup),
                &prefix[..prefix_len],
            )
        {
            crate::timer::stop((*p).timer.as_mut_ptr());
            let _ = devices::VolumeList::stop(
                ptr::addr_of_mut!((*globals).volumes),
                ptr::addr_of_mut!((*p).link),
            );
            let _ = devices::VolumeList::unregister(
                ptr::addr_of_mut!((*globals).volumes),
                ptr::addr_of_mut!((*p).link),
            );
            finish_provider(p);
            devices::delete_network_volume(
                (*p).pair.assume_init_mut(),
                ptr::addr_of_mut!((*globals).mup),
                ptr::addr_of_mut!((*p).mup),
            );
            (*p).stats.destroy();
            crate::fsctl::destroy_session((*p).notify_session.as_mut_ptr());
            #[cfg(not(test))]
            crate::resources::destroy_notify((*p).notify.as_mut_ptr());
            crate::resources::destroy_table((*p).files.as_mut_ptr());
            ExFreePoolWithTag((*p).slots.cast(), TAG);
            if !(*p).swap_vpb.is_null() {
                ExFreePoolWithTag((*p).swap_vpb.cast(), TAG);
            }
            ptr::drop_in_place(p);
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(error);
        }
        ObfReferenceObject((*(*p).pair.as_ptr()).volume.cast());
        (*file).FsContext2 = (*(*p).pair.as_ptr()).volume.cast();
        crate::timer::activate_provider((*p).timer.as_mut_ptr());
        reservation.commit(p);
        Ok(())
    }
}

unsafe fn context(file: PFILE_OBJECT) -> Result<*mut Volume, Status> {
    if file.is_null() {
        return Err(INVALID_DEVICE_REQUEST);
    }
    // SAFETY: caller supplies a live control file object and its device binding.
    unsafe {
        let dev = (*file).FsContext2.cast::<DEVICE_OBJECT>();
        if dev.is_null() || (*dev).DeviceExtension.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let ext = (*dev).DeviceExtension.cast::<devices::Extension>();
        if (*ext).kind != devices::Kind::Volume || (*ext).context.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        Ok((*ext).context.cast())
    }
}

/// Protect volume-owned state across queued work and asynchronous finalizers.
/// Each posted operation must hold its own reference until its finalizer returns.
pub struct Reference(*mut Volume);
impl Reference {
    pub fn as_ptr(&self) -> *mut Volume {
        self.0
    }
}
impl Drop for Reference {
    fn drop(&mut self) {
        // SAFETY: a successful acquisition keeps rundown storage live.
        unsafe {
            #[cfg(not(test))]
            ExReleaseRundownProtection((*self.0).rundown.as_mut_ptr());
            (*self.0)
                .references
                .fetch_sub(1, core::sync::atomic::Ordering::AcqRel);
        }
    }
}
/// Release the volume lease transferred to an empty-name file object.
/// # Safety
/// The matching open must have transferred exactly one live Reference for
/// this volume. Clear FsContext2 before calling so a close cannot consume it twice.
pub(crate) unsafe fn release_open_reference(volume: *mut Volume) {
    drop(Reference(volume));
}
/// # Safety
/// Caller must already hold a reference or otherwise pin this volume across
/// acquisition. Initial device dispatch must use `reference_device` instead.
pub unsafe fn reference(volume: *mut Volume) -> Option<Reference> {
    if volume.is_null() {
        return None;
    }
    // SAFETY: caller pins allocation for the acquire and counter update.
    unsafe {
        if ExAcquireRundownProtection((*volume).rundown.as_mut_ptr()) == 0 {
            return None;
        }
        if (*volume)
            .references
            .try_update(
                core::sync::atomic::Ordering::AcqRel,
                core::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .is_err()
        {
            ExReleaseRundownProtection((*volume).rundown.as_mut_ptr());
            return None;
        }
        Some(Reference(volume))
    }
}
struct DeviceGate(core::cell::UnsafeCell<KSPIN_LOCK>);
// SAFETY: every access to this lock word uses WDK spin-lock routines.
unsafe impl Sync for DeviceGate {}
static DEVICE_GATE: DeviceGate = DeviceGate(core::cell::UnsafeCell::new(0));
/// Atomically acquire a volume reference from a live device extension. Dispatch
/// must use this rather than loading `Extension.context` then calling reference.
/// # Safety
/// The I/O manager or caller keeps `device` live through the call.
pub unsafe fn reference_device(device: PDEVICE_OBJECT) -> Option<Reference> {
    if device.is_null() {
        return None;
    }
    // SAFETY: gate synchronizes context reads against final unpublication.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(DEVICE_GATE.0.get());
        let ext = (*device).DeviceExtension.cast::<devices::Extension>();
        let result = if !ext.is_null()
            && matches!(
                (*ext).kind,
                devices::Kind::Volume | devices::Kind::VirtualDisk
            ) {
            reference((*ext).context.cast())
        } else {
            None
        };
        KeReleaseSpinLock(DEVICE_GATE.0.get(), old);
        result
    }
}
/// Stop new device-context acquisitions when all references have drained.
/// # Safety
/// The caller exclusively owns a cleaned volume and both device objects remain
/// live. Every initial device dispatch must use `reference_device`.
unsafe fn close_device_gate(volume: *mut Volume) -> bool {
    // SAFETY: caller pins volume and both devices; the gate protects pointers.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(DEVICE_GATE.0.get());
        if (*volume)
            .references
            .load(core::sync::atomic::Ordering::Acquire)
            != 0
        {
            KeReleaseSpinLock(DEVICE_GATE.0.get(), old);
            return false;
        }
        let pair = (*volume).pair.assume_init_ref();
        for device in [pair.volume, pair.virtual_disk] {
            if !device.is_null() {
                let ext = (*device).DeviceExtension.cast::<devices::Extension>();
                if !ext.is_null() && (*ext).context == volume.cast() {
                    (*ext).context = ptr::null_mut();
                }
            }
        }
        (*volume).gate_closed = true;
        KeReleaseSpinLock(DEVICE_GATE.0.get(), old);
        true
    }
}
struct Pool {
    ptr: *mut u8,
    len: usize,
}
impl Pool {
    unsafe fn new(len: usize) -> Result<Self, Status> {
        if len == 0 {
            return Ok(Self {
                ptr: ptr::null_mut(),
                len,
            });
        }
        // SAFETY: pool allocation is owned by this object until drop.
        let p = unsafe { ExAllocatePool2(NONPAGED, len as u64, TAG) }.cast::<u8>();
        if p.is_null() {
            Err(INSUFFICIENT_RESOURCES)
        } else {
            Ok(Self { ptr: p, len })
        }
    }
    unsafe fn bytes(&self) -> &[u8] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: pool allocation remains live for the returned borrow.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
    unsafe fn bytes_mut(&mut self) -> &mut [u8] {
        if self.len == 0 {
            return &mut [];
        }
        // SAFETY: this mutable borrow is exclusive over the pool allocation.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: the allocation is uniquely owned and has this tag.
            unsafe {
                ExFreePoolWithTag(self.ptr.cast(), TAG);
            }
        }
    }
}

unsafe fn transact(
    volume: *mut Volume,
    irp: PIRP,
    code: u32,
    input_len: u32,
    output_len: u32,
) -> Result<usize, Status> {
    let batch = matches!(code, control::TRANSACT_BATCH | control::IO_TRANSACT_BATCH);
    control::validate_transaction(code, false, input_len as usize, output_len as usize)?;
    // Internal transactions carry kernel request pointers, not public frames.
    if matches!(
        code,
        control::TRANSACT_INTERNAL | control::IO_TRANSACT_INTERNAL
    ) {
        return Err(INVALID_DEVICE_REQUEST);
    }
    // SAFETY: caller retains volume until the acquire has completed.
    let _reference = unsafe { reference(volume) }.ok_or(CANCELLED)?;
    // SAFETY: input/output pool buffers are private, independent allocations.
    unsafe {
        let input = Pool::new(input_len as usize)?;
        let mut output = Pool::new(output_len as usize)?;
        let system = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
        if input_len != 0 {
            if system.is_null() {
                return Err(INVALID_PARAMETER);
            }
            ptr::copy_nonoverlapping(system, input.ptr, input.len);
        }
        let destination = if output_len == 0 {
            ptr::null_mut()
        } else if code == control::TRANSACT_BATCH {
            let mdl = (*irp).MdlAddress;
            // The I/O manager locks the direct output MDL before dispatch.
            #[cfg(not(test))]
            {
                crate::memory::system(mdl, output_len)?.cast::<u8>()
            }
            // Host unit tests can only supply already mapped synthetic MDLs.
            #[cfg(test)]
            {
                if mdl.is_null() || (*mdl).ByteCount < output_len || (*mdl).MappedSystemVa.is_null()
                {
                    return Err(INVALID_PARAMETER);
                }
                (*mdl).MappedSystemVa.cast::<u8>()
            }
        } else {
            if system.is_null() {
                return Err(INVALID_PARAMETER);
            }
            system
        };
        let result = transact_wait(volume, irp, input.bytes(), output.bytes_mut(), batch)?;
        if result != 0 {
            ptr::copy_nonoverlapping(output.ptr, destination, result);
        }
        Ok(result)
    }
}

/// Fast I/O is only available for one synchronous public transaction. Decline
/// before consuming a response if buffer preparation cannot be completed.
/// # Safety
/// Called by the I/O manager with a pinned file and device and a live status block.
#[cfg(not(test))]
pub(crate) unsafe extern "C" fn fast_control(
    file: PFILE_OBJECT,
    wait: BOOLEAN,
    input: PVOID,
    in_len: ULONG,
    output: PVOID,
    out_len: ULONG,
    code: ULONG,
    io: PIO_STATUS_BLOCK,
    device: PDEVICE_OBJECT,
) -> BOOLEAN {
    use crate::seh::{self, guarded};
    use winfsp_driver::wire;
    if code != control::IO_TRANSACT
        || wait == 0
        || file.is_null()
        || device.is_null()
        || io.is_null()
        || in_len as usize > wire::RESPONSE_MAX
    {
        return 0;
    }
    // SAFETY: the control handle owns the device binding until cleanup and
    // the additional volume reference protects this dispatch through copying.
    unsafe {
        if KeGetCurrentIrql() != 0 || !IoGetTopLevelIrp().is_null() || ExGetPreviousMode() == 0 {
            return 0;
        }
        let ext = (*device).DeviceExtension.cast::<devices::Extension>();
        if ext.is_null()
            || !matches!(
                (*ext).kind,
                devices::Kind::ControlDisk | devices::Kind::ControlNetwork
            )
            || (*file).FsContext2.is_null()
        {
            return 0;
        }
        let Ok(v) = context(file) else {
            return 0;
        };
        let Some(_hold) = reference(v) else {
            return 0;
        };
        let out_cap = (out_len as usize).min(wire::REQUEST_MAX);
        if let Err(s) = wire::validate_buffers(in_len as usize, out_cap, false) {
            (*io).Information = 0;
            (*io).__bindgen_anon_1.Status = s.0 as i32;
            return 1;
        }
        let (Ok(src), Ok(mut dst)) = (Pool::new(in_len as usize), Pool::new(out_cap)) else {
            return 0;
        };
        if in_len != 0
            && (input.is_null()
                || guarded::ProbeForRead(input, in_len as u64, 1).is_err()
                || seh::copy(src.ptr.cast(), input, in_len as usize).is_err())
        {
            return 0;
        }
        if out_cap != 0
            && (output.is_null() || guarded::ProbeForWrite(output, out_cap as u64, 1).is_err())
        {
            return 0;
        }
        (*v).readiness.observe(in_len, out_len);
        KeEnterCriticalRegion();
        IoSetTopLevelIrp(4usize as PIRP);
        // There is no IRP to cancel in a fast callback. Never pass the
        // top-level marker to FsRtl as a packet.
        let result = transact_wait(v, ptr::null_mut(), src.bytes(), dst.bytes_mut(), false);
        IoSetTopLevelIrp(ptr::null_mut());
        KeLeaveCriticalRegion();
        // A reply may have been consumed. Falling back here would replay it.
        let (status, n) = match result.and_then(|n| seh::copy(output, dst.ptr.cast(), n).map(|_| n))
        {
            Ok(n) => (SUCCESS, n),
            Err(s) => (s, 0),
        };
        (*io).Information = n as u64;
        (*io).__bindgen_anon_1.Status = status.0 as i32;
        1
    }
}

/// Process replies once, then wait until a request arrives, shutdown occurs,
/// or the original transaction deadline expires. Another dispatcher can take
/// a request after the event wakes us, so an empty dequeue must wait again.
unsafe fn transact_wait(
    volume: *mut Volume,
    irp: PIRP,
    input: &[u8],
    output: &mut [u8],
    batch: bool,
) -> Result<usize, Status> {
    // SAFETY: caller owns a control IRP with no cancel routine or supplies
    // null for a synchronous Fast I/O callback. In either case the caller
    // holds a volume reference and exclusively owns the buffers at PASSIVE_LEVEL.
    unsafe {
        let q = (*volume).queue.as_mut_ptr();
        let mut written = transport::transact(q, input, output, batch)?;
        if written != 0 || output.is_empty() {
            return Ok(written);
        }
        let millis = u32::from_le_bytes((*volume).params.bytes()[20..24].try_into().unwrap());
        let mut stamp = 0;
        let deadline =
            KeQueryInterruptTimePrecise(&mut stamp).saturating_add(u64::from(millis) * 10_000);
        loop {
            let now = KeQueryInterruptTimePrecise(&mut stamp);
            let Some(ticks) = remaining_wait(deadline, now) else {
                return transport::transact(q, &[], output, batch);
            };
            let mut timeout = LARGE_INTEGER { QuadPart: -ticks };
            let wait = FsRtlCancellableWaitForSingleObject(
                ptr::addr_of_mut!((*q).event).cast(),
                &mut timeout,
                irp,
            );
            if wait == 0x102 {
                return transport::transact(q, &[], output, batch);
            }
            if wait != 0 {
                return Err(Status(wait as u32));
            }
            written = transport::transact(q, &[], output, batch)?;
            if written != 0 {
                return Ok(written);
            }
        }
    }
}

fn remaining_wait(deadline: u64, now: u64) -> Option<i64> {
    let remaining = deadline.saturating_sub(now);
    (remaining != 0).then_some(remaining.min(i64::MAX as u64) as i64)
}

struct StopGuard(*const core::sync::atomic::AtomicBool);
impl StopGuard {
    unsafe fn acquire(flag: *const core::sync::atomic::AtomicBool) -> Result<Self, Status> {
        // SAFETY: caller holds the live volume while acquiring the atomic gate.
        if unsafe {
            (*flag).compare_exchange(
                false,
                true,
                core::sync::atomic::Ordering::Acquire,
                core::sync::atomic::Ordering::Relaxed,
            )
        }
        .is_err()
        {
            return Err(Status(0xc00000d8));
        }
        Ok(Self(flag))
    }
}
impl Drop for StopGuard {
    fn drop(&mut self) {
        // SAFETY: this guard exclusively owns the gate on a live volume.
        unsafe {
            (*self.0).store(false, core::sync::atomic::Ordering::Release);
        }
    }
}
/// Finalize a provider exactly once after its own callbacks have joined.
unsafe fn finish_provider(volume: *mut Volume) {
    // SAFETY: caller serializes provider lifetime and holds the live pair.
    unsafe {
        if (*volume).provider_initialized {
            crate::fsext::fini((*(*volume).pair.as_ptr()).volume, &(*volume).params);
            (*volume).provider_initialized = false;
        }
    }
}
unsafe fn stop_volume(
    globals: *mut crate::driver::Globals,
    volume: *mut Volume,
    cancel: bool,
    cleanup: bool,
) -> Result<(), Status> {
    // SAFETY: caller guarantees live objects and runs at PASSIVE_LEVEL. The
    // stop gate rejects concurrent/reentrant stops without blocking provider callbacks.
    unsafe {
        let _stop = StopGuard::acquire(ptr::addr_of!((*volume).stopping))?;
        if cleanup && !(*volume).cleaned {
            crate::fsctl::abort_notify_session((*volume).notify_session.as_mut_ptr());
        }
        if cancel && (*volume).timer_started {
            (*volume).timer_started = false;
            // No lifecycle/provider mutex is held while the timer joins work.
            crate::timer::stop((*volume).timer.as_mut_ptr());
        }
        if cleanup && !(*volume).provider_closed {
            (*volume)
                .provider_closing
                .store(true, core::sync::atomic::Ordering::Release);
            // A provider may synchronously reenter cleanup. Retry instead of
            // waiting on the callback that invoked this very request.
            if (*volume)
                .provider_calls
                .load(core::sync::atomic::Ordering::Acquire)
                != 0
            {
                return Err(Status(0xc00000d8));
            }
            ExWaitForRundownProtectionRelease((*volume).provider_rundown.as_mut_ptr());
            (*volume).provider_closed = true;
        }
        let q = (*volume).queue.as_mut_ptr();
        queue::stop(q);
        if !(*volume).cleaned {
            devices::VolumeList::stop(
                ptr::addr_of_mut!((*globals).volumes),
                ptr::addr_of_mut!((*volume).link),
            )?;
        }
        if cancel && !(*volume).canceled {
            // Stopping rejects all further publication. Drain queued requests
            // before joining dispatchers: a dispatcher may be completing a
            // request while waiting for a resource held by one of these IRPs.
            loop {
                let pending = queue::drain_one(q);
                if pending.is_null() {
                    break;
                }
                transport::cancel(ptr::null_mut(), pending);
            }
            let status = queue::join_dispatchers(q);
            if status < 0 {
                return Err(Status(status as u32));
            }
            loop {
                let pending = queue::drain_one(q);
                if pending.is_null() {
                    break;
                }
                transport::cancel(ptr::null_mut(), pending);
            }
            let status = queue::join_cancellations(q);
            if status < 0 {
                return Err(Status(status as u32));
            }
            (*volume).canceled = true;
        }
        if cleanup && !(*volume).cleaned {
            finish_provider(volume);
            let _lifecycle = lock(ptr::addr_of_mut!((*volume).lifecycle))?;
            if let Some(id) = (*volume).mountdev.purge_on_delete().copied()
                && let Ok(_global) = global_mount_lock()
                && let Ok(mut output) = Pool::new(4096)
            {
                let _ = crate::mount::delete_id(&id, output.bytes_mut());
            }
            detach_vpb(volume)?;
            devices::VolumeList::unregister(
                ptr::addr_of_mut!((*globals).volumes),
                ptr::addr_of_mut!((*volume).link),
            )?;
            if (*volume).network {
                devices::unpublish_network_volume(
                    (*volume).pair.assume_init_mut(),
                    ptr::addr_of_mut!((*globals).mup),
                    ptr::addr_of_mut!((*volume).mup),
                );
            }
            (*volume).cleaned = true;
        }
        Ok(())
    }
}
unsafe fn name_request(volume: *mut Volume, irp: PIRP, size: u32) -> Result<usize, Status> {
    if size < 512 {
        return Err(BUFFER_TOO_SMALL);
    }
    // SAFETY: volume and buffered IRP are live and exclusively owned.
    unsafe {
        let dst = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
        if dst.is_null() {
            return Err(INVALID_PARAMETER);
        }
        let mut prefix = [0u16; 192];
        let mut n = 0;
        if (*volume).network {
            for part in (*volume).params.bytes()[40..424].as_chunks::<2>().0.iter() {
                let c = u16::from_le_bytes([part[0], part[1]]);
                if c == 0 {
                    break;
                }
                prefix[n] = c;
                n += 1;
            }
        }
        let mut out = [0u8; 512];
        let result = control::volume_name(
            &(&(*volume).name)[..(*volume).name_len],
            &prefix[..n],
            (*volume).network,
            &mut out,
        );
        if !result.status.success() {
            return Err(result.status);
        }
        ptr::copy_nonoverlapping(out.as_ptr(), dst, result.information);
        Ok(result.information)
    }
}
unsafe fn list_request(
    globals: *mut crate::driver::Globals,
    device: PDEVICE_OBJECT,
    irp: PIRP,
    size: u32,
) -> Result<usize, Status> {
    if size > u16::MAX as u32 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: buffered IRP and global list stay live throughout this operation.
    unsafe {
        let mut temp = Pool::new(size as usize)?;
        let n = devices::VolumeList::names(
            ptr::addr_of_mut!((*globals).volumes),
            (*device).DeviceType == 0x14,
            temp.bytes_mut(),
        )?;
        let dst = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
        if n != 0 {
            if dst.is_null() {
                return Err(INVALID_PARAMETER);
            }
            ptr::copy_nonoverlapping(temp.ptr, dst, n);
        }
        Ok(n)
    }
}

fn mount_target_matches(real: PDEVICE_OBJECT, target: PDEVICE_OBJECT) -> bool {
    !real.is_null() && !target.is_null() && real == target
}
/// Dispatch a control-device IRP and return its status and information. The
/// caller owns final IRP completion after restoring its dispatch scope.
/// # Safety
/// Arguments and current stack are live; caller owns the IRP exclusively,
/// dispatch runs at PASSIVE_LEVEL, and globals outlive this operation.
pub unsafe fn control_inner(
    globals: *mut crate::driver::Globals,
    device: PDEVICE_OBJECT,
    irp: PIRP,
) -> Result<usize, Status> {
    if globals.is_null() || device.is_null() || irp.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller guarantees these are live OS objects and stack union
    // members are accessed only for the matching major/minor request.
    unsafe {
        let stack = dispatch::stack(irp);
        if stack.is_null() {
            return Err(INVALID_PARAMETER);
        }
        let file = (*stack).FileObject;
        match (*stack).MajorFunction {
            0x00 => {
                if file.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                create_volume(globals, device, file)?;
                Ok(1)
            }
            0x12 => {
                if !file.is_null() && !(*file).FsContext2.is_null() {
                    stop_volume(globals, context(file)?, true, true)?;
                }
                Ok(0)
            }
            0x02 => {
                if !file.is_null() && !(*file).FsContext2.is_null() {
                    let v = context(file)?;
                    if !(*v).cleaned {
                        let _ = stop_volume(globals, v, true, true);
                    }
                    let d = (*file).FsContext2;
                    (*file).FsContext2 = ptr::null_mut();
                    ObfDereferenceObject(d);
                    enqueue_reaper(ptr::addr_of_mut!((*globals).reapers), v);
                }
                Ok(0)
            }
            MJ_FS_CONTROL | MJ_DEVICE_CONTROL => {
                let action = devices::route_control_irp(irp)?;
                if action == control::Action::MountVolume {
                    let request = (*stack).Parameters.MountVolume;
                    if request.Vpb.is_null() || request.DeviceObject.is_null() {
                        return Err(control::UNRECOGNIZED_VOLUME);
                    }
                    let mut irql = 0;
                    IoAcquireVpbSpinLock(&mut irql);
                    let real_device = (*request.Vpb).RealDevice;
                    IoReleaseVpbSpinLock(irql);
                    if !mount_target_matches(real_device, request.DeviceObject) {
                        return Err(control::UNRECOGNIZED_VOLUME);
                    }
                    let guard = devices::VolumeList::reference_virtual(
                        ptr::addr_of_mut!((*globals).volumes),
                        request.DeviceObject,
                        (*device).DriverObject,
                    )
                    .ok_or(control::UNRECOGNIZED_VOLUME)?;
                    let volume = guard.as_ptr();
                    // Keep cleanup from swapping the VPB until the lease is stored.
                    let _lifecycle = lock(ptr::addr_of_mut!((*volume).lifecycle))?;
                    if (*volume).cleaned {
                        return Err(control::UNRECOGNIZED_VOLUME);
                    }
                    retire_vpbs(volume, request.Vpb);
                    let mut existing = (*volume).leases;
                    while !existing.is_null() {
                        if (*existing).lease.vpb() == request.Vpb {
                            let mut irql = 0;
                            IoAcquireVpbSpinLock(&mut irql);
                            let valid = (*request.DeviceObject).Vpb == request.Vpb
                                && (*request.Vpb).DeviceObject == (*(*volume).pair.as_ptr()).volume;
                            IoReleaseVpbSpinLock(irql);
                            if !valid {
                                return Err(control::UNRECOGNIZED_VOLUME);
                            }
                            ObfDereferenceObject(request.DeviceObject.cast());
                            (*irp).IoStatus.Information = 0;
                            return Ok(0);
                        }
                        existing = (*existing).next;
                    }
                    let node = ExAllocatePool2(NONPAGED, mem::size_of::<VpbNode>() as u64, TAG)
                        .cast::<VpbNode>();
                    if node.is_null() {
                        return Err(INSUFFICIENT_RESOURCES);
                    }
                    let lease =
                        match devices::dispatch_mount(ptr::addr_of_mut!((*globals).volumes), irp) {
                            Ok(lease) => lease,
                            Err(status) => {
                                ExFreePoolWithTag(node.cast(), TAG);
                                return Err(status);
                            }
                        };
                    node.write(VpbNode {
                        next: (*volume).leases,
                        lease,
                    });
                    (*volume).leases = node;
                    return Ok(0);
                }
                let (code, input, output) = if (*stack).MajorFunction == MJ_FS_CONTROL {
                    let p = (*stack).Parameters.FileSystemControl;
                    (p.FsControlCode, p.InputBufferLength, p.OutputBufferLength)
                } else {
                    let p = (*stack).Parameters.DeviceIoControl;
                    (p.IoControlCode, p.InputBufferLength, p.OutputBufferLength)
                };
                match action {
                    control::Action::MakeMountdev => {
                        make_mountdev(context(file)?, irp, input, output)
                    }
                    control::Action::UseMountmgr => mount_manager(context(file)?, irp, input),
                    control::Action::Notify => {
                        #[cfg(not(test))]
                        {
                            let v = context(file)?;
                            let params = (*stack).Parameters.FileSystemControl;
                            let target = (*(*v).pair.as_ptr()).volume;
                            crate::fsctl::external_notify(
                                v,
                                target,
                                params.Type3InputBuffer,
                                input,
                                (*irp).RequestorMode,
                            )?;
                            Ok(0)
                        }
                        #[cfg(test)]
                        {
                            Err(INVALID_DEVICE_REQUEST)
                        }
                    }
                    control::Action::Unload => {
                        crate::driver::request_unload(globals)?;
                        Ok(0)
                    }
                    control::Action::Extension => extension_transact(context(file)?, irp, code),
                    control::Action::VolumeList => list_request(globals, device, irp, output),
                    control::Action::VolumeName => name_request(context(file)?, irp, output),
                    control::Action::Stop { cancel } => {
                        stop_volume(globals, context(file)?, cancel, false)?;
                        Ok(0)
                    }
                    control::Action::Transact => {
                        let volume = context(file)?;
                        (*volume).readiness.observe(input, output);
                        if matches!(
                            code,
                            control::TRANSACT_INTERNAL | control::IO_TRANSACT_INTERNAL
                        ) {
                            transact_internal(volume, irp, code, input, output)
                        } else {
                            transact(volume, irp, code, input, output)
                        }
                    }
                    _ => Err(INVALID_DEVICE_REQUEST),
                }
            }
            _ => Err(INVALID_DEVICE_REQUEST),
        }
    }
}

/// Finalize a previously cleaned, unmounted volume after all file objects and
/// callers have been detached. This consumes `volume` on success.
/// # Safety
/// Caller prevents all future accesses to the context, has closed the control
/// channel, drained every file object and node, detached/released any VPB and
/// runs at PASSIVE_LEVEL. Globals remain live. A false precondition must never
/// be represented as an empty context table.
unsafe fn reap_unmounted(
    globals: *mut crate::driver::Globals,
    volume: *mut Volume,
) -> Result<(), Status> {
    if globals.is_null() || volume.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller has excluded all new users and guarantees stable objects.
    unsafe {
        if !(*volume).cleaned {
            return Err(Status(0x80000011));
        }
        if !(*volume).gate_closed && !close_device_gate(volume) {
            return Err(Status(0x80000011));
        }
        retire_vpbs(volume, ptr::null_mut());
        if !(*volume).leases.is_null() {
            return Err(Status(0x80000011));
        }
        if !(*volume).detached_vpb.is_null() {
            let old = (*volume).detached_vpb;
            let mut irql = 0;
            IoAcquireVpbSpinLock(&mut irql);
            let zero = (*old).ReferenceCount == 0;
            IoReleaseVpbSpinLock(irql);
            if !zero {
                return Err(Status(0x80000011));
            }
            ExFreePool(old.cast());
            (*volume).detached_vpb = ptr::null_mut();
        }
        if !(*volume).swap_vpb.is_null() {
            ExFreePoolWithTag((*volume).swap_vpb.cast(), TAG);
            (*volume).swap_vpb = ptr::null_mut();
        }
        if !crate::resources::context_table_is_empty((*volume).files.as_mut_ptr()) {
            return Err(Status(0x80000011));
        }
        ExWaitForRundownProtectionRelease((*volume).rundown.as_mut_ptr());
        if (*volume).network {
            devices::delete_network_volume(
                (*volume).pair.assume_init_mut(),
                ptr::addr_of_mut!((*globals).mup),
                ptr::addr_of_mut!((*volume).mup),
            );
        } else {
            devices::delete_volume_pair(
                &(*globals).devices,
                (*volume).pair.assume_init_mut(),
                noop_unregister,
            );
        }
        (*volume).stats.destroy();
        (*volume).metadata.clear();
        crate::fsctl::destroy_session((*volume).notify_session.as_mut_ptr());
        #[cfg(not(test))]
        crate::resources::destroy_notify((*volume).notify.as_mut_ptr());
        crate::resources::destroy_table((*volume).files.as_mut_ptr());
        ExFreePoolWithTag((*volume).slots.cast(), TAG);
        ptr::drop_in_place(volume);
        ExFreePoolWithTag(volume.cast(), TAG);
        Ok(())
    }
}

/// Retire every detached VPB whose only remaining reference is our lease.
/// Caller serializes against mount and VPB detachment with the lifecycle mutex,
/// or exclusively owns the volume during final reaping.
unsafe fn retire_vpbs(volume: *mut Volume, preserve: PVPB) {
    // SAFETY: caller protects the list; each lease pins its VPB and volume.
    unsafe {
        let disk = (*(*volume).pair.as_ptr()).virtual_disk;
        if disk.is_null() {
            return;
        }
        let mut cursor = ptr::addr_of_mut!((*volume).leases);
        while !(*cursor).is_null() {
            let node = *cursor;
            let old = (*node).lease.vpb();
            if old != preserve && (*node).lease.release_if_detached(disk) {
                *cursor = (*node).next;
                if (*volume).detached_vpb == old {
                    (*volume).detached_vpb = ptr::null_mut();
                }
                ExFreePool(old.cast());
                ptr::drop_in_place(node);
                ExFreePoolWithTag(node.cast(), TAG);
            } else {
                cursor = ptr::addr_of_mut!((*node).next);
            }
        }
    }
}
/// Detach the disk VPB while retaining the old VPB until its references drain.
/// Caller holds the lifecycle mutex and the virtual disk remains alive.
unsafe fn detach_vpb(volume: *mut Volume) -> Result<(), Status> {
    // SAFETY: caller serializes cleanup and the VPB lock protects both device
    // pointers and all VPB fields used during the swap.
    unsafe {
        if (*volume).network || !(*volume).detached_vpb.is_null() {
            return Ok(());
        }
        let pair = (*volume).pair.assume_init_ref();
        if pair.virtual_disk.is_null() || (*volume).swap_vpb.is_null() {
            return Err(INVALID_PARAMETER);
        }
        let mut irql = 0;
        IoAcquireVpbSpinLock(&mut irql);
        let old = (*pair.virtual_disk).Vpb;
        if old.is_null() {
            IoReleaseVpbSpinLock(irql);
            return Ok(());
        }
        if (*old).RealDevice.is_null() {
            IoReleaseVpbSpinLock(irql);
            return Err(INVALID_PARAMETER);
        }
        let next = (*volume).swap_vpb;
        (*next).Size = mem::size_of::<VPB>() as i16;
        (*next).Type = IO_TYPE_VPB as i16;
        (*next).Flags = (*old).Flags & 8;
        (*next).RealDevice = (*old).RealDevice;
        (*pair.virtual_disk).Vpb = next;
        (*(*old).RealDevice).Vpb = next;
        (*volume).swap_vpb = ptr::null_mut();
        (*volume).detached_vpb = old;
        IoReleaseVpbSpinLock(irql);
        Ok(())
    }
}

// SHA-1 is used only to reproduce the stable UUIDv5 mount-manager identifier.
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    let blocks = (input.len() + 9).div_ceil(64);
    for block in 0..blocks {
        let mut bytes = [0u8; 64];
        for (i, b) in bytes.iter_mut().enumerate() {
            let pos = block * 64 + i;
            *b = if pos < input.len() {
                input[pos]
            } else if pos == input.len() {
                0x80
            } else {
                0
            };
        }
        if block + 1 == blocks {
            bytes[56..].copy_from_slice(&((input.len() as u64) * 8).to_be_bytes());
        }
        let mut w = [0u32; 80];
        for (i, part) in bytes.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*part);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.into_iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (value, next) in h.iter_mut().zip([a, b, c, d, e]) {
            *value = value.wrapping_add(next);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *chunk = word.to_be_bytes();
    }
    out
}
fn persistent_id(params: &Params) -> Result<[u8; 16], Status> {
    let b = params.bytes();
    let mut text = Name {
        text: [0; 64],
        len: 0,
    };
    for word in b[424..456].as_chunks::<2>().0 {
        let c = u16::from_le_bytes(*word);
        if c == 0 {
            break;
        }
        text.text[text.len] = c;
        text.len += 1;
    }
    let serial = u32::from_le_bytes(b[16..20].try_into().unwrap());
    let creation = u32::from_le_bytes(b[8..12].try_into().unwrap());
    write!(&mut text, ":{serial:08x}:{creation:08x}").map_err(|_| INVALID_PARAMETER)?;
    let mut data = [0u8; 144];
    data[..16].copy_from_slice(&[
        0xb4, 0x81, 0x71, 0xc3, 0xdd, 0x50, 0x48, 0x52, 0x83, 0xa3, 0x34, 0x4c, 0x50, 0xd9, 0x3b,
        0x17,
    ]);
    for (i, c) in text.text[..text.len].iter().enumerate() {
        data[16 + i * 2..18 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    let digest = sha1(&data[..16 + text.len * 2]);
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    id[..4].reverse();
    id[4..6].reverse();
    id[6..8].reverse();
    Ok(id)
}
unsafe fn random_id() -> Result<[u8; 16], Status> {
    // SAFETY: GUID is plain old data and ExUuidCreate initializes it.
    let mut guid: GUID = unsafe { mem::zeroed() };
    let mut status = 0;
    for _ in 0..3 {
        // SAFETY: guid points to writable GUID storage.
        status = unsafe { ExUuidCreate(&mut guid) };
        if status >= 0 {
            break;
        }
    }
    if status < 0 {
        return Err(Status(status as u32));
    }
    let mut id = [0u8; 16];
    id[..4].copy_from_slice(&guid.Data1.to_le_bytes());
    id[4..6].copy_from_slice(&guid.Data2.to_le_bytes());
    id[6..8].copy_from_slice(&guid.Data3.to_le_bytes());
    id[8..].copy_from_slice(&guid.Data4);
    Ok(id)
}

struct MutexGuard(*mut _KMUTANT);
impl Drop for MutexGuard {
    fn drop(&mut self) {
        // SAFETY: a successful wait acquired this mutex on the current thread.
        unsafe {
            KeReleaseMutex(self.0, 0);
        }
    }
}
unsafe fn lock(mutex: *mut _KMUTANT) -> Result<MutexGuard, Status> {
    // SAFETY: caller supplies a live initialized mutex at PASSIVE_LEVEL.
    let status = unsafe {
        KeWaitForSingleObject(mutex.cast(), _KWAIT_REASON_Executive, 0, 0, ptr::null_mut())
    };
    if status < 0 {
        Err(Status(status as u32))
    } else {
        Ok(MutexGuard(mutex))
    }
}
struct GlobalMountLock {
    state: core::sync::atomic::AtomicU8,
    value: core::cell::UnsafeCell<MaybeUninit<_KMUTANT>>,
}
// SAFETY: initialization is single-writer and published by atomic release;
// all subsequent access uses the kernel mutex.
unsafe impl Sync for GlobalMountLock {}
static MOUNT_LOCK: GlobalMountLock = GlobalMountLock {
    state: core::sync::atomic::AtomicU8::new(0),
    value: core::cell::UnsafeCell::new(MaybeUninit::uninit()),
};
unsafe fn global_mount_lock() -> Result<MutexGuard, Status> {
    use core::sync::atomic::Ordering;
    if MOUNT_LOCK
        .state
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        // SAFETY: the state transition elects the sole initializer.
        unsafe {
            KeInitializeMutex((*MOUNT_LOCK.value.get()).as_mut_ptr(), 0);
        }
        MOUNT_LOCK.state.store(2, Ordering::Release);
    } else {
        while MOUNT_LOCK.state.load(Ordering::Acquire) != 2 {
            core::hint::spin_loop();
        }
    }
    // SAFETY: state 2 publishes initialized, static storage.
    unsafe { lock((*MOUNT_LOCK.value.get()).as_mut_ptr()) }
}
fn unicode(name: &mut Name) -> UNICODE_STRING {
    UNICODE_STRING {
        Length: (name.len * 2) as u16,
        MaximumLength: (name.len * 2) as u16,
        Buffer: name.text.as_mut_ptr(),
    }
}
unsafe fn mountmgr_allowed() -> bool {
    let mut path = Name {
        text: [0; 64],
        len: 0,
    };
    let mut value = Name {
        text: [0; 64],
        len: 0,
    };
    if path
        .write_str(if cfg!(feature = "zstddrive") {
            "\\Registry\\Machine\\Software\\WOW6432Node\\ZstdDrive"
        } else {
            "\\Registry\\Machine\\Software\\WOW6432Node\\WinFsp"
        })
        .is_err()
        || value.write_str("MountUseMountmgrFromFSD").is_err()
    {
        return false;
    }
    let mut path = unicode(&mut path);
    let mut value = unicode(&mut value);
    let mut attributes = _OBJECT_ATTRIBUTES {
        Length: mem::size_of::<_OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: ptr::null_mut(),
        ObjectName: &mut path,
        Attributes: 0x240,
        SecurityDescriptor: ptr::null_mut(),
        SecurityQualityOfService: ptr::null_mut(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: attributes and output handle are valid at PASSIVE_LEVEL.
    if unsafe { ZwOpenKey(&mut handle, 1, &mut attributes) } < 0 {
        return false;
    }
    let mut data = [0u32; 4];
    let mut length = 0u32;
    // SAFETY: the key handle and output buffers are live for this query.
    let status = unsafe {
        ZwQueryValueKey(
            handle,
            &mut value,
            _KEY_VALUE_INFORMATION_CLASS_KeyValuePartialInformation,
            data.as_mut_ptr().cast(),
            16,
            &mut length,
        )
    };
    // SAFETY: handle was opened and is closed once.
    unsafe {
        ZwClose(handle);
    }
    status >= 0 && length >= 16 && data[1] == 4 && data[2] == 4 && data[3] == 1
}
unsafe fn ensure_mountdev(volume: *mut Volume, persistent: bool) -> Result<[u8; 16], Status> {
    // SAFETY: caller holds the per-volume lifecycle mutex.
    unsafe {
        let id = if let Some(id) = (*volume).mountdev.id() {
            *id
        } else if persistent {
            persistent_id(&(*volume).params)?
        } else {
            random_id()?
        };
        match (*volume).mountdev.make(persistent, id) {
            Ok(()) => {
                (*volume).mount_id = id;
                (*volume)
                    .mount_ready
                    .store(true, core::sync::atomic::Ordering::Release);
                Ok(id)
            }
            Err(control::TOO_LATE) => Ok(id),
            Err(status) => Err(status),
        }
    }
}
unsafe fn make_mountdev(
    volume: *mut Volume,
    irp: PIRP,
    input: u32,
    output: u32,
) -> Result<usize, Status> {
    // SAFETY: caller holds a live volume and buffered IRP.
    unsafe {
        if (*volume).network || output < 16 {
            return Err(INVALID_PARAMETER);
        }
        let buffer = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
        if buffer.is_null() {
            return Err(INVALID_PARAMETER);
        }
        let persistent = input != 0 && *buffer != 0;
        let _lock = lock(ptr::addr_of_mut!((*volume).lifecycle))?;
        let id = ensure_mountdev(volume, persistent)?;
        ptr::copy_nonoverlapping(id.as_ptr(), buffer, id.len());
        Ok(id.len())
    }
}
/// Complete virtual disk IOCTLs with a mutex-protected snapshot of mountdev state.
/// # Safety
/// Caller holds a volume reference and owns the live buffered IRP and stack.
pub unsafe fn virtual_ioctl(volume: *mut Volume, irp: PIRP, stack: PIO_STACK_LOCATION) -> Status {
    if volume.is_null() || irp.is_null() || stack.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: caller protects volume and the stack/IRP.
    unsafe {
        let id = if (*volume)
            .mount_ready
            .load(core::sync::atomic::Ordering::Acquire)
        {
            Some((*volume).mount_id)
        } else {
            None
        };
        let mut name = [0u8; 128];
        for (i, c) in (&(*volume).name)[..(*volume).name_len].iter().enumerate() {
            name[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        let sector = u16::from_le_bytes((*volume).params.bytes()[2..4].try_into().unwrap()) as u32;
        devices::virtual_device_ioctl(
            irp,
            stack,
            &devices::VirtualDeviceInfo {
                sector_size: sector,
                name: &name[..(*volume).name_len * 2],
                mountdev_id: id.as_ref(),
            },
        )
    }
}
unsafe fn mount_manager(volume: *mut Volume, irp: PIRP, input_len: u32) -> Result<usize, Status> {
    if input_len > 2048 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: buffered system allocation is provided by the I/O manager.
    unsafe {
        let input = Pool::new(input_len as usize)?;
        if input_len != 0 {
            let system = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
            if system.is_null() {
                return Err(INVALID_PARAMETER);
            }
            ptr::copy_nonoverlapping(system, input.ptr, input.len);
        }
        let _volume_lock = lock(ptr::addr_of_mut!((*volume).lifecycle))?;
        let has_device = !(*volume).network;
        let current = if (*volume).mountpoint_len == 0 {
            None
        } else {
            Some(&(&(*volume).mountpoint)[..(*volume).mountpoint_len])
        };
        let allowed = if input_len == 0 {
            false
        } else {
            mountmgr_allowed()
        };
        let action = control::mount_action(has_device, current, input.bytes(), allowed)?;
        let _global_lock = global_mount_lock()?;
        let mut name = [0u8; 128];
        for (i, c) in (&(*volume).name)[..(*volume).name_len].iter().enumerate() {
            name[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        let name = &name[..(*volume).name_len * 2];
        match action {
            control::MountAction::CreateDrive | control::MountAction::CreateDirectory => {
                let id = ensure_mountdev(volume, false)?;
                let mut scratch = Pool::new(2304)?;
                notify_arrival(name, scratch.bytes_mut())?;
                crate::mount::send_pair(
                    name,
                    input.bytes(),
                    action == control::MountAction::CreateDrive,
                    true,
                    scratch.bytes_mut(),
                )?;
                (&mut (*volume).mountpoint)[..input.len].copy_from_slice(input.bytes());
                (*volume).mountpoint_len = input.len;
                delete_mount_registry(&id);
            }
            control::MountAction::DeleteDrive | control::MountAction::DeleteDirectory => {
                let point = &(&(*volume).mountpoint)[..(*volume).mountpoint_len];
                if action == control::MountAction::DeleteDrive {
                    if let Ok(mut output) = Pool::new(4096) {
                        let _ = crate::mount::delete_drive(point, output.bytes_mut());
                    }
                } else if let Ok(mut scratch) = Pool::new(2304) {
                    let _ = crate::mount::send_pair(name, point, false, false, scratch.bytes_mut());
                }
                (*volume).mountpoint_len = 0;
            }
        }
        Ok(0)
    }
}
unsafe fn notify_arrival(name: &[u8], scratch: &mut [u8]) -> Result<(), Status> {
    const QUERY: u32 = (b'm' as u32) << 16 | 15 << 2;
    const SET: u32 = (b'm' as u32) << 16 | 3 << 14 | 16 << 2;
    const ARRIVAL: u32 = (b'm' as u32) << 16 | 1 << 14 | 11 << 2;
    if name.len() > u16::MAX as usize || scratch.len() < name.len() + 2 {
        return Err(INVALID_PARAMETER);
    }
    let mut old = [0u8; 4];
    // SAFETY: caller serializes mount-manager calls and buffers stay resident.
    if unsafe { crate::mount::control(QUERY, &[], &mut old)? } < 4 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller is at PASSIVE_LEVEL with a valid mount-manager context.
    if let Err(error) = unsafe { crate::mount::control(SET, &[0; 4], &mut []) } {
        // SAFETY: restore the previously queried global state, even on failure.
        unsafe {
            crate::mount::control(SET, &old, &mut [])?;
        }
        return Err(error);
    }
    scratch[..2].copy_from_slice(&(name.len() as u16).to_le_bytes());
    scratch[2..2 + name.len()].copy_from_slice(name);
    // SAFETY: buffers remain live throughout these synchronous calls.
    let arrival = unsafe { crate::mount::control(ARRIVAL, &scratch[..2 + name.len()], &mut []) };
    // SAFETY: always restore the automount state under the same global lock.
    unsafe {
        crate::mount::control(SET, &old, &mut [])?;
    }
    arrival?;
    Ok(())
}

/// Remove Mount Manager registry values for the nonpersistent generated ID,
/// matching WinFsp's cleanup after an explicitly requested mount point.
unsafe fn delete_mount_registry(id: &[u8; 16]) {
    let mut path = Name {
        text: [0; 64],
        len: 0,
    };
    if path
        .write_str("\\Registry\\Machine\\System\\MountedDevices")
        .is_err()
    {
        return;
    }
    let mut path = unicode(&mut path);
    let mut attrs = _OBJECT_ATTRIBUTES {
        Length: mem::size_of::<_OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: ptr::null_mut(),
        ObjectName: &mut path,
        Attributes: 0x240,
        SecurityDescriptor: ptr::null_mut(),
        SecurityQualityOfService: ptr::null_mut(),
    };
    let mut key = ptr::null_mut();
    // SAFETY: all structures and output handle are live, at PASSIVE_LEVEL.
    if unsafe { ZwOpenKey(&mut key, 3, &mut attrs) } < 0 {
        return;
    }
    // SAFETY: this pool buffer remains private for the complete enumeration.
    let buffer = unsafe { Pool::new(4096) };
    if let Ok(buffer) = buffer {
        let mut index = 0u32;
        loop {
            let mut length = 0u32;
            // SAFETY: key and buffer remain live, and result length is writable.
            let status = unsafe {
                ZwEnumerateValueKey(
                    key,
                    index,
                    1,
                    buffer.ptr.cast(),
                    buffer.len as u32,
                    &mut length,
                )
            };
            if status as u32 == 0x8000001a {
                break;
            }
            if status < 0 && !matches!(status as u32, 0x80000005 | 0xc0000023) {
                break;
            }
            if status >= 0 && length >= 20 && (length as usize) <= buffer.len {
                // SAFETY: a successful kernel query initialized these bytes.
                let data = unsafe { core::slice::from_raw_parts(buffer.ptr, length as usize) };
                let number = |offset| {
                    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize
                };
                let ty = number(4);
                let offset = number(8);
                let size = number(12);
                let namelen = number(16);
                if ty == 3
                    && size == 16
                    && offset
                        .checked_add(size)
                        .is_some_and(|end| end <= data.len())
                    && data[offset..offset + 16] == id[..]
                    && namelen <= u16::MAX as usize
                    && namelen % 2 == 0
                    && 20 + namelen <= data.len()
                {
                    let mut value = UNICODE_STRING {
                        Length: namelen as u16,
                        MaximumLength: namelen as u16,
                        Buffer: buffer.ptr.wrapping_add(20).cast(),
                    };
                    // SAFETY: counted value name points into the live query buffer.
                    if unsafe { ZwDeleteValueKey(key, &mut value) } >= 0 {
                        index = 0;
                        continue;
                    }
                }
            }
            let Some(next) = index.checked_add(1) else {
                break;
            };
            index = next;
        }
    }
    // SAFETY: the key handle was opened successfully and is closed once.
    unsafe {
        ZwClose(key);
    }
}
struct ProviderDispatch(*mut Volume);
impl Drop for ProviderDispatch {
    fn drop(&mut self) {
        // SAFETY: this guard owns the acquired provider rundown reference.
        unsafe {
            (*self.0)
                .provider_calls
                .fetch_sub(1, core::sync::atomic::Ordering::AcqRel);
            ExReleaseRundownProtection((*self.0).provider_rundown.as_mut_ptr());
        }
    }
}
unsafe fn extension_transact(volume: *mut Volume, irp: PIRP, code: u32) -> Result<usize, Status> {
    // SAFETY: control-channel binding keeps volume live until this call returns.
    unsafe {
        if (*volume)
            .provider_closing
            .load(core::sync::atomic::Ordering::Acquire)
        {
            return Err(CANCELLED);
        }
        if ExAcquireRundownProtection((*volume).provider_rundown.as_mut_ptr()) == 0 {
            return Err(CANCELLED);
        }
        if (*volume)
            .provider_calls
            .try_update(
                core::sync::atomic::Ordering::AcqRel,
                core::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .is_err()
        {
            ExReleaseRundownProtection((*volume).provider_rundown.as_mut_ptr());
            return Err(INSUFFICIENT_RESOURCES);
        }
        let _guard = ProviderDispatch(volume);
        if (*volume)
            .provider_closing
            .load(core::sync::atomic::Ordering::Acquire)
        {
            return Err(CANCELLED);
        }
        if !(*volume).provider_initialized {
            return Err(INVALID_DEVICE_REQUEST);
        }
        // STATUS_PENDING is handed back to entry::finish without completion;
        // a provider owns any additional lifetime it needs after this call.
        crate::fsext::transact(
            (*(*volume).pair.as_ptr()).volume,
            &(*volume).params,
            irp,
            code,
        )
    }
}
fn internal_padded_len(length: usize, declared: usize) -> Result<usize, Status> {
    if !length.is_multiple_of(8) && declared != length {
        return Err(INVALID_PARAMETER);
    }
    length
        .checked_add(7)
        .map(|n| n & !7)
        .ok_or(INVALID_PARAMETER)
}
unsafe fn transact_internal(
    volume: *mut Volume,
    irp: PIRP,
    code: u32,
    input_len: u32,
    output_len: u32,
) -> Result<usize, Status> {
    // SAFETY: caller supplies live IRP and volume; internal protocol is kernel-only.
    unsafe {
        if (*irp).RequestorMode != 0 {
            return Err(INVALID_DEVICE_REQUEST);
        }
        if input_len != 0 && input_len < winfsp_driver::wire::RESPONSE as u32 {
            return Err(INVALID_PARAMETER);
        }
        if output_len != 0 && output_len < mem::size_of::<usize>() as u32 {
            return Err(BUFFER_TOO_SMALL);
        }
        let _reference = reference(volume).ok_or(CANCELLED)?;
        let stack = dispatch::stack(irp);
        let src = if code == control::TRANSACT_INTERNAL {
            (*stack).Parameters.FileSystemControl.Type3InputBuffer
        } else {
            (*stack).Parameters.DeviceIoControl.Type3InputBuffer
        };
        let dst = if code == control::TRANSACT_INTERNAL {
            (*irp).UserBuffer
        } else {
            (*irp).AssociatedIrp.SystemBuffer
        };
        if (input_len != 0 && src.is_null()) || (output_len != 0 && dst.is_null()) {
            return Err(INVALID_PARAMETER);
        }
        let length = input_len as usize;
        let mut input = Pool::new(length.checked_add(7).ok_or(INVALID_PARAMETER)? & !7)?;
        if input_len != 0 {
            crate::seh::copy(input.ptr.cast(), src, length)?;
            let bytes = input.bytes();
            let declared = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
            let padded = internal_padded_len(length, declared)?;
            input.bytes_mut()[length..padded].fill(0);
        }
        let mut output = Pool::new(if output_len == 0 {
            0
        } else {
            winfsp_driver::wire::REQUEST_MAX
        })?;
        let q = (*volume).queue.as_mut_ptr();
        let written = transact_wait(volume, irp, input.bytes(), output.bytes_mut(), false)?;
        if written == 0 {
            return Ok(0);
        }
        let bytes = output.bytes();
        let size = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
        if size < winfsp_driver::wire::REQUEST || size > written {
            return Err(INTERNAL_ERROR);
        }
        // The complete pool allocation is handed to the kernel consumer. It is
        // allocated before dequeue so allocation failure cannot strand an IRP.
        let address = (output.ptr as usize).to_ne_bytes();
        if let Err(error) = crate::seh::copy(dst, address.as_ptr().cast(), address.len()) {
            let hint = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            let pending = queue::finish_flight(q, hint);
            if !pending.is_null() {
                transport::cancel(ptr::null_mut(), pending);
            }
            return Err(error);
        }
        mem::forget(output);
        Ok(mem::size_of::<usize>())
    }
}

/// Per-silo, pinned lifecycle manager. One dedicated kernel thread handles
/// deferred VPB and file-node cleanup without occupying a system work queue.
#[repr(C)]
pub struct Reapers {
    lock: KSPIN_LOCK,
    wake: KEVENT,
    creations_done: KEVENT,
    creating: u32,
    head: *mut Volume,
    tail: *mut Volume,
    live_head: *mut Volume,
    live_tail: *mut Volume,
    active: u32,
    closing: bool,
    thread: HANDLE,
}
/// Initialize a reaper thread before publishing a Globals instance.
/// # Safety
/// Storage is writable, nonpaged, pinned and exclusively owned at PASSIVE_LEVEL.
pub unsafe fn initialize_reapers(reapers: *mut Reapers) -> Result<(), Status> {
    if reapers.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: the caller gives unique stable storage and a system thread context.
    unsafe {
        ptr::write_bytes(reapers, 0, 1);
        KeInitializeEvent(
            ptr::addr_of_mut!((*reapers).wake),
            _EVENT_TYPE_SynchronizationEvent,
            0,
        );
        KeInitializeEvent(
            ptr::addr_of_mut!((*reapers).creations_done),
            _EVENT_TYPE_NotificationEvent,
            1,
        );
        let mut attributes = _OBJECT_ATTRIBUTES {
            Length: mem::size_of::<_OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: ptr::null_mut(),
            ObjectName: ptr::null_mut(),
            Attributes: 0x200,
            SecurityDescriptor: ptr::null_mut(),
            SecurityQualityOfService: ptr::null_mut(),
        };
        let status = PsCreateSystemThread(
            ptr::addr_of_mut!((*reapers).thread),
            0x100000,
            &mut attributes,
            ptr::null_mut(),
            ptr::null_mut(),
            Some(reaper_thread),
            reapers.cast(),
        );
        if status < 0 {
            (*reapers).thread = ptr::null_mut();
            return Err(Status(status as u32));
        }
        Ok(())
    }
}
/// Stop accepting new volumes and join the per-silo reaper thread. This may
/// wait for externally held file/VPB references to drain.
/// # Safety
/// Globals stays pinned, call at PASSIVE_LEVEL, and serialize finalization.
pub unsafe fn join_reapers(globals: *mut crate::driver::Globals) {
    if globals.is_null() {
        return;
    }
    // SAFETY: caller keeps Globals and the reaper state live throughout join.
    unsafe {
        let reapers = ptr::addr_of_mut!((*globals).reapers);
        if (*reapers).thread.is_null() {
            return;
        }
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        (*reapers).closing = true;
        KeSetEvent(ptr::addr_of_mut!((*reapers).wake), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
        // A non-alertable wait on our own kernel thread handle can only return
        // once its start routine has terminated; never unload the driver early.
        loop {
            let status = ZwWaitForSingleObject((*reapers).thread, 0, ptr::null_mut());
            if status == 0 {
                break;
            }
            let mut delay = LARGE_INTEGER {
                QuadPart: -1_000_000,
            };
            KeDelayExecutionThread(0, 0, &mut delay);
        }
        ZwClose((*reapers).thread);
        (*reapers).thread = ptr::null_mut();
    }
}
struct Reservation {
    reapers: *mut Reapers,
    committed: bool,
}
impl Reservation {
    fn commit(&mut self, volume: *mut Volume) {
        // SAFETY: the reservation protects the pinned reaper state.
        unsafe {
            let r = self.reapers;
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*r).lock));
            (*volume).live_next = ptr::null_mut();
            (*volume).live_linked = true;
            if (*r).live_tail.is_null() {
                (*r).live_head = volume;
            } else {
                (*(*r).live_tail).live_next = volume;
            }
            (*r).live_tail = volume;
            (*r).creating -= 1;
            if (*r).creating == 0 {
                KeSetEvent(ptr::addr_of_mut!((*r).creations_done), 0, 0);
            }
            KeSetEvent(ptr::addr_of_mut!((*r).wake), 0, 0);
            self.committed = true;
            KeReleaseSpinLock(ptr::addr_of_mut!((*r).lock), old);
        }
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed {
            // SAFETY: reservation protects the live reaper until rollback.
            unsafe {
                abort_reservation(self.reapers);
            }
        }
    }
}
fn next_reservation(active: u32, closing: bool, started: bool) -> Result<u32, Status> {
    if closing || !started {
        return Err(CANCELLED);
    }
    active.checked_add(1).ok_or(INSUFFICIENT_RESOURCES)
}
fn reaper_finished(closing: bool, active: u32, pending: bool) -> bool {
    closing && active == 0 && !pending
}
unsafe fn reserve_reaper(reapers: *mut Reapers) -> Result<Reservation, Status> {
    if reapers.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: initialized reaper stays alive until every reservation releases.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        let result = match next_reservation(
            (*reapers).active,
            (*reapers).closing,
            !(*reapers).thread.is_null(),
        ) {
            Ok(n) => {
                (*reapers).active = n;
                (*reapers).creating += 1;
                KeClearEvent(ptr::addr_of_mut!((*reapers).creations_done));
                Ok(Reservation {
                    reapers,
                    committed: false,
                })
            }
            Err(status) => Err(status),
        };
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
        result
    }
}
unsafe fn abort_reservation(reapers: *mut Reapers) {
    // SAFETY: an uncommitted reservation owns both counters under this lock.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        (*reapers).creating -= 1;
        (*reapers).active -= 1;
        if (*reapers).creating == 0 {
            KeSetEvent(ptr::addr_of_mut!((*reapers).creations_done), 0, 0);
        }
        KeSetEvent(ptr::addr_of_mut!((*reapers).wake), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
    }
}
unsafe fn stop_admission(reapers: *mut Reapers) {
    // SAFETY: caller pins initialized reaper state and waits at PASSIVE_LEVEL.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        (*reapers).closing = true;
        KeSetEvent(ptr::addr_of_mut!((*reapers).wake), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
        KeWaitForSingleObject(
            ptr::addr_of_mut!((*reapers).creations_done).cast(),
            _KWAIT_REASON_Executive,
            0,
            0,
            ptr::null_mut(),
        );
    }
}
unsafe fn release_reservation(reapers: *mut Reapers) {
    // SAFETY: the caller holds one registered reservation and reaper is pinned.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        (*reapers).active -= 1;
        KeSetEvent(ptr::addr_of_mut!((*reapers).wake), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
    }
}
unsafe fn enqueue_reaper(reapers: *mut Reapers, volume: *mut Volume) {
    // SAFETY: the channel owns the sole close transition and a reservation.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        if (*volume).live_linked {
            let mut cursor = ptr::addr_of_mut!((*reapers).live_head);
            let mut previous: *mut Volume = ptr::null_mut();
            while !(*cursor).is_null() && *cursor != volume {
                previous = *cursor;
                cursor = ptr::addr_of_mut!((**cursor).live_next);
            }
            if !(*cursor).is_null() {
                *cursor = (*volume).live_next;
                if (*reapers).live_tail == volume {
                    (*reapers).live_tail = previous;
                }
            }
            (*volume).live_next = ptr::null_mut();
            (*volume).live_linked = false;
        }
        if !(*volume).reap_queued {
            (*volume).reap_queued = true;
            (*volume).reap_next = ptr::null_mut();
            if (*reapers).tail.is_null() {
                (*reapers).head = volume;
            } else {
                (*(*reapers).tail).reap_next = volume;
            }
            (*reapers).tail = volume;
        }
        KeSetEvent(ptr::addr_of_mut!((*reapers).wake), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
    }
}
/// Scan one active volume in round-robin order without waiting on its mutex.
unsafe fn scan_live_once(reapers: *mut Reapers) -> bool {
    // SAFETY: caller pins the reaper; its lock protects the intrusive live list.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*reapers).lock));
        let live = (*reapers).live_head;
        let mut guard = None;
        if !live.is_null() {
            if !(*live).live_next.is_null() {
                (*reapers).live_head = (*live).live_next;
                (*live).live_next = ptr::null_mut();
                (*(*reapers).live_tail).live_next = live;
                (*reapers).live_tail = live;
            }
            guard = reference(live);
        }
        let have_live = !(*reapers).live_head.is_null();
        KeReleaseSpinLock(ptr::addr_of_mut!((*reapers).lock), old);
        if let Some(guard) = guard {
            let volume = guard.as_ptr();
            if !(*volume).network {
                let mut immediate = LARGE_INTEGER { QuadPart: 0 };
                let mutex = ptr::addr_of_mut!((*volume).lifecycle);
                let status = KeWaitForSingleObject(
                    mutex.cast(),
                    _KWAIT_REASON_Executive,
                    0,
                    0,
                    &mut immediate,
                );
                if status == 0 || status == 0x80 {
                    if !(*volume).cleaned {
                        retire_vpbs(volume, ptr::null_mut());
                    }
                    KeReleaseMutex(mutex, 0);
                }
            }
        }
        have_live
    }
}
unsafe extern "C" fn reaper_thread(context: PVOID) {
    // SAFETY: initialized Globals stays pinned until join_reapers observes exit.
    unsafe {
        let r = context.cast::<Reapers>();
        let globals = r
            .cast::<u8>()
            .sub(mem::offset_of!(crate::driver::Globals, reapers))
            .cast::<crate::driver::Globals>();
        loop {
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*r).lock));
            let item = (*r).head;
            if !item.is_null() {
                (*r).head = (*item).reap_next;
                if (*r).head.is_null() {
                    (*r).tail = ptr::null_mut();
                }
                (*item).reap_next = ptr::null_mut();
            }
            let done = reaper_finished((*r).closing, (*r).active, !item.is_null());
            KeReleaseSpinLock(ptr::addr_of_mut!((*r).lock), old);
            if done {
                break;
            }
            if item.is_null() {
                let have_live = scan_live_once(r);
                let mut timeout = LARGE_INTEGER {
                    QuadPart: -3_000_000,
                };
                KeWaitForSingleObject(
                    ptr::addr_of_mut!((*r).wake).cast(),
                    _KWAIT_REASON_Executive,
                    0,
                    0,
                    if have_live {
                        &mut timeout
                    } else {
                        ptr::null_mut()
                    },
                );
                continue;
            }
            if !(*item).cleaned {
                let _ = stop_volume(globals, item, true, true);
            }
            match reap_unmounted(globals, item) {
                Ok(()) => release_reservation(r),
                Err(_) => {
                    // Retry fairly after a bounded delay, on this dedicated thread.
                    let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*r).lock));
                    if (*r).tail.is_null() {
                        (*r).head = item;
                    } else {
                        (*(*r).tail).reap_next = item;
                    }
                    (*r).tail = item;
                    KeReleaseSpinLock(ptr::addr_of_mut!((*r).lock), old);
                    scan_live_once(r);
                    let mut delay = LARGE_INTEGER {
                        QuadPart: -3_000_000,
                    };
                    KeDelayExecutionThread(0, 0, &mut delay);
                }
            }
        }
        PsTerminateSystemThread(0);
    }
}
/// Stage one silo's unload without canceling active user-mode operations.
/// # Safety
/// Globals is initialized and pinned; caller serializes unload and silo teardown.
pub unsafe fn unpublish_for_unload(globals: *mut crate::driver::Globals) {
    if globals.is_null() {
        return;
    }
    // SAFETY: caller holds global lifecycle serialization for this silo.
    unsafe {
        stop_admission(ptr::addr_of_mut!((*globals).reapers));
        devices::VolumeList::stop_all(ptr::addr_of_mut!((*globals).volumes));
        devices::unpublish_for_unload(&mut (*globals).devices);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn transaction_wait_keeps_original_deadline() {
        assert_eq!(super::remaining_wait(10_000, 0), Some(10_000));
        assert_eq!(super::remaining_wait(10_000, 9_999), Some(1));
        assert_eq!(super::remaining_wait(10_000, 10_000), None);
        assert_eq!(super::remaining_wait(10_000, 10_001), None);
        assert_eq!(super::remaining_wait(u64::MAX, 0), Some(i64::MAX));
    }
    use super::*;
    #[test]
    fn uuid_hash_matches_sha1_and_winfsp_uuid5_fixture() {
        assert_eq!(
            sha1(b"abc"),
            [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
                0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
            ]
        );
        let mut raw = [0u8; winfsp_driver::volume::CURRENT];
        raw[8..12].copy_from_slice(&0x90abcdefu32.to_le_bytes());
        raw[16..20].copy_from_slice(&0x12345678u32.to_le_bytes());
        for (i, c) in "WinFsp".encode_utf16().enumerate() {
            raw[424 + i * 2..426 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
        let mut encoded = [0u16; winfsp_driver::volume::CURRENT];
        for (out, b) in encoded.iter_mut().zip(raw) {
            *out = 0xf000 | b as u16;
        }
        let params = Params::decode(&encoded, false).unwrap();
        assert_eq!(
            persistent_id(&params).unwrap(),
            [
                0x7c, 0x98, 0x41, 0xdc, 0x2f, 0x26, 0x57, 0x58, 0x9c, 0x97, 0xd3, 0x6f, 0x3d, 0xc3,
                0x30, 0x6e
            ]
        );
    }
    #[test]
    fn wdk_major_codes_route_filesystem_control_not_flush() {
        assert_eq!(IRP_MJ_FILE_SYSTEM_CONTROL, 0x0d);
        assert_eq!(IRP_MJ_DEVICE_CONTROL, 0x0e);
        assert_eq!(IRP_MJ_FLUSH_BUFFERS, 0x09);
        assert_eq!(IRP_MJ_CREATE, 0x00);
        assert_eq!(IRP_MJ_CLOSE, 0x02);
        assert_eq!(IRP_MJ_CLEANUP, 0x12);
        // SAFETY: all-zero IRP and stack are local WDK-layout records; only
        // the explicitly initialized fields are read by the pure router.
        unsafe {
            let mut irp: IRP = mem::zeroed();
            let mut stack: IO_STACK_LOCATION = mem::zeroed();
            let stack_ptr = ptr::addr_of_mut!(stack);
            irp.Tail
                .Overlay
                .__bindgen_anon_2
                .__bindgen_anon_1
                .CurrentStackLocation = stack_ptr;
            (*stack_ptr).MajorFunction = IRP_MJ_FILE_SYSTEM_CONTROL as u8;
            (*stack_ptr).Parameters.FileSystemControl.FsControlCode = control::VOLUME_LIST;
            assert_eq!(
                devices::route_control_irp(&mut irp),
                Ok(control::Action::VolumeList)
            );
            (*stack_ptr).Parameters.FileSystemControl.FsControlCode = control::UNLOAD;
            assert_eq!(
                devices::route_control_irp(&mut irp),
                Ok(control::Action::Unload)
            );
            (*stack_ptr).MinorFunction = 1;
            assert_eq!(
                devices::route_control_irp(&mut irp),
                Ok(control::Action::MountVolume)
            );
            (*stack_ptr).MinorFunction = 0;
            let mut file: FILE_OBJECT = mem::zeroed();
            let file_ptr = ptr::addr_of_mut!(file);
            (*file_ptr).FsContext2 = ptr::without_provenance_mut(1);
            (*stack_ptr).FileObject = file_ptr;
            (*stack_ptr).Parameters.FileSystemControl.FsControlCode = control::ctl(9, 0xc00, 0);
            assert_eq!(
                devices::route_control_irp(&mut irp),
                Ok(control::Action::Extension)
            );
            (*stack_ptr).MajorFunction = IRP_MJ_FLUSH_BUFFERS as u8;
            assert_eq!(
                devices::route_control_irp(&mut irp),
                Err(INVALID_DEVICE_REQUEST)
            );
        }
    }
    #[test]
    fn reaper_keeps_driver_live_until_every_volume_is_reclaimed() {
        assert_eq!(next_reservation(0, false, true), Ok(1));
        assert_eq!(next_reservation(1, true, true), Err(CANCELLED));
        assert_eq!(next_reservation(0, false, false), Err(CANCELLED));
        assert_eq!(
            next_reservation(u32::MAX, false, true),
            Err(INSUFFICIENT_RESOURCES)
        );
        assert!(!reaper_finished(true, 1, false));
        assert!(!reaper_finished(true, 0, true));
        assert!(!reaper_finished(false, 0, false));
        assert!(reaper_finished(true, 0, false));
    }
    #[test]
    fn internal_response_padding_accepts_exact_unaligned_record_only() {
        assert_eq!(internal_padded_len(128, 128), Ok(128));
        assert_eq!(internal_padded_len(129, 129), Ok(136));
        assert_eq!(internal_padded_len(129, 128), Err(INVALID_PARAMETER));
        assert_eq!(
            internal_padded_len(usize::MAX, usize::MAX),
            Err(INVALID_PARAMETER)
        );
    }
    #[test]
    fn reentrant_stop_fails_without_blocking_and_gate_is_reusable() {
        let gate = core::sync::atomic::AtomicBool::new(false);
        // SAFETY: the atomic gate remains live for both guards.
        let first = unsafe { StopGuard::acquire(&gate) }.unwrap();
        // SAFETY: same live gate; a second holder must be rejected.
        let second = unsafe { StopGuard::acquire(&gate) };
        assert!(matches!(second, Err(Status(0xc00000d8))));
        drop(first);
        // SAFETY: dropping the owner released the still-live gate.
        assert!(unsafe { StopGuard::acquire(&gate) }.is_ok());
    }
    #[test]
    fn mount_target_identity_rejects_foreign_and_null_addresses() {
        let ours: PDEVICE_OBJECT = ptr::without_provenance_mut(0x1000);
        let foreign: PDEVICE_OBJECT = ptr::without_provenance_mut(0x2000);
        assert!(mount_target_matches(ours, ours));
        assert!(!mount_target_matches(ours, foreign));
        assert!(!mount_target_matches(ptr::null_mut(), ptr::null_mut()));
        assert!(!mount_target_matches(ours, ptr::null_mut()));
    }
    #[test]
    fn readiness_requires_an_empty_transaction() {
        let state = Readiness::new();
        assert!(!state.is_ready());
        state.observe(0, 1);
        state.observe(1, 0);
        assert!(!state.is_ready());
        state.observe(0, 0);
        assert!(state.is_ready());
        state.observe(1, 1);
        assert!(state.is_ready());
    }
}
