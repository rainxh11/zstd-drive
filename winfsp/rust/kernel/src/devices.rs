//! WDK device registration and teardown; caller owns synchronization and state.
use crate::wdk;
use core::{mem, ptr};
use winfsp_driver::status::{INVALID_PARAMETER, Status};

const DISK_NAME: &str = if cfg!(feature = "zstddrive") {
    "\\Device\\ZstdDrive.Disk"
} else {
    "\\Device\\WinFsp.Disk"
};
const NET_NAME: &str = if cfg!(feature = "zstddrive") {
    "\\Device\\ZstdDrive.Net"
} else {
    "\\Device\\WinFsp.Net"
};
const MUP_NAME: &str = if cfg!(feature = "zstddrive") {
    "\\Device\\ZstdDrive.Mup"
} else {
    "\\Device\\WinFsp.Mup"
};

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    ControlDisk = 1,
    ControlNetwork = 2,
    Mup = 3,
    Volume = 4,
    VirtualDisk = 5,
}
/// Prefix of every extension allocated by this module. `context` belongs to
/// the caller, which must initialize and retain it until the device is deleted.
#[repr(C)]
pub struct Extension {
    pub kind: Kind,
    pub provider_size: u32,
    pub context: *mut core::ffi::c_void,
}

pub struct Devices {
    pub disk: wdk::PDEVICE_OBJECT,
    pub network: wdk::PDEVICE_OBJECT,
    pub mup: wdk::PDEVICE_OBJECT,
    mup_handle: wdk::HANDLE,
    disk_link: bool,
    net_link: bool,
    registered: bool,
    references_held: bool,
    disk_deleted: bool,
    net_deleted: bool,
    mup_deleted: bool,
    mup_name: [u16; 128],
    mup_name_len: usize,
}
impl Devices {
    pub const fn new() -> Self {
        Self {
            disk: ptr::null_mut(),
            network: ptr::null_mut(),
            mup: ptr::null_mut(),
            mup_handle: ptr::null_mut(),
            disk_link: false,
            net_link: false,
            registered: false,
            references_held: false,
            disk_deleted: false,
            net_deleted: false,
            mup_deleted: false,
            mup_name: [0; 128],
            mup_name_len: 0,
        }
    }
}
impl Default for Devices {
    fn default() -> Self {
        Self::new()
    }
}

struct Name {
    text: [u16; 128],
    len: usize,
}
impl Name {
    fn new(base: &str, suffix: &[u16]) -> Result<Self, Status> {
        let mut name = Self {
            text: [0; 128],
            len: 0,
        };
        for c in base.encode_utf16().chain(suffix.iter().copied()) {
            if name.len == name.text.len() {
                return Err(INVALID_PARAMETER);
            }
            name.text[name.len] = c;
            name.len += 1;
        }
        Ok(name)
    }
    fn unicode(&mut self) -> wdk::UNICODE_STRING {
        wdk::UNICODE_STRING {
            Length: (self.len * 2) as u16,
            MaximumLength: (self.len * 2) as u16,
            Buffer: self.text.as_mut_ptr(),
        }
    }
}
impl core::fmt::Write for Name {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for c in text.encode_utf16() {
            if self.len == self.text.len() {
                return Err(core::fmt::Error);
            }
            self.text[self.len] = c;
            self.len += 1;
        }
        Ok(())
    }
}
#[cfg(feature = "zstddrive")]
const CONTROL_GUID: wdk::GUID = wdk::GUID {
    Data1: 0x58dd91f8,
    Data2: 0x7689,
    Data3: 0x4a48,
    Data4: [0xa7, 0x04, 0x9a, 0x13, 0xe1, 0xb8, 0xb3, 0xb1],
};
#[cfg(not(feature = "zstddrive"))]
const CONTROL_GUID: wdk::GUID = wdk::GUID {
    Data1: 0x6f9d25fa,
    Data2: 0x6dee,
    Data3: 0x4a9d,
    Data4: [0x80, 0xf5, 0xe9, 0x8e, 0x14, 0xf3, 0x5e, 0x54],
};
#[cfg(feature = "zstddrive")]
const VIRTUAL_GUID: wdk::GUID = wdk::GUID {
    Data1: 0xdbd92d88,
    Data2: 0x489d,
    Data3: 0x4853,
    Data4: [0xbc, 0xc3, 0xc6, 0x9d, 0x49, 0x78, 0x2c, 0x8c],
};
#[cfg(not(feature = "zstddrive"))]
const VIRTUAL_GUID: wdk::GUID = wdk::GUID {
    Data1: 0xb48171c3,
    Data2: 0xdd50,
    Data3: 0x4852,
    Data4: [0x83, 0xa3, 0x34, 0x4c, 0x50, 0xd9, 0x3b, 0x17],
};
const DISK_FS: u32 = 8;
const NETWORK_FS: u32 = 0x14;
const DISK: u32 = 7;
const SECURE_OPEN: u32 = 0x100;
const REMOTE: u32 = 0x10;
const INITIALIZING: u32 = 0x80;

fn extension_allocation_size(extra: u32) -> Result<u32, Status> {
    (mem::size_of::<Extension>() as u32)
        .checked_add(extra)
        .ok_or(INVALID_PARAMETER)
}
unsafe fn create(
    driver: wdk::PDRIVER_OBJECT,
    name: Option<&mut Name>,
    kind: Kind,
    device_type: u32,
    characteristics: u32,
    context: *mut core::ffi::c_void,
    secure: Option<(&str, &wdk::GUID)>,
) -> Result<wdk::PDEVICE_OBJECT, Status> {
    // SAFETY: forwarded unchanged under the caller's WDK object contract.
    unsafe {
        create_with_extra(
            driver,
            name,
            kind,
            device_type,
            characteristics,
            context,
            secure,
            0,
        )
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn create_with_extra(
    driver: wdk::PDRIVER_OBJECT,
    name: Option<&mut Name>,
    kind: Kind,
    device_type: u32,
    characteristics: u32,
    context: *mut core::ffi::c_void,
    secure: Option<(&str, &wdk::GUID)>,
    extra: u32,
) -> Result<wdk::PDEVICE_OBJECT, Status> {
    let extension_size = extension_allocation_size(extra)?;
    let mut dev = ptr::null_mut();
    let mut unicode = name.map(|n| n.unicode());
    let name_ptr = unicode.as_mut().map_or(ptr::null_mut(), |s| s);
    let result = if let Some((sddl, guid)) = secure {
        let mut sd = Name::new(sddl, &[])?;
        let sd = sd.unicode();
        let mut symbol = Name::new("IoCreateDeviceSecure", &[])?;
        let mut symbol = symbol.unicode();
        // SAFETY: the counted routine name remains live for the lookup.
        let address = unsafe { wdk::MmGetSystemRoutineAddress(&mut symbol) };
        if address.is_null() {
            return Err(winfsp_driver::control::NOT_SUPPORTED);
        }
        type CreateSecure = unsafe extern "C" fn(
            wdk::PDRIVER_OBJECT,
            u32,
            wdk::PUNICODE_STRING,
            u32,
            u32,
            u8,
            wdk::PCUNICODE_STRING,
            wdk::LPCGUID,
            *mut wdk::PDEVICE_OBJECT,
        ) -> wdk::NTSTATUS;
        // SAFETY: this resolves the named WDK export with its exact x64 ABI.
        let create_secure: CreateSecure = unsafe { mem::transmute(address) };
        // SAFETY: caller supplies a live driver and all counted names remain live.
        unsafe {
            create_secure(
                driver,
                extension_size,
                name_ptr,
                device_type,
                characteristics,
                0,
                &sd,
                guid,
                &mut dev,
            )
        }
    } else {
        // SAFETY: caller owns a valid driver object; the output is initialized by the I/O manager.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::IoCreateDevice(
                driver,
                extension_size,
                name_ptr,
                device_type,
                characteristics,
                0,
                &mut dev,
            )
        }
    };
    if result < 0 {
        return Err(Status(result as u32));
    }
    // SAFETY: IoCreateDevice allocated an extension of the specified size.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        ptr::write(
            (*dev).DeviceExtension.cast::<Extension>(),
            Extension {
                kind,
                context,
                provider_size: extra,
            },
        );
    }
    Ok(dev)
}
/// Return the provider-specific bytes following a volume device extension.
/// # Safety
/// The device and its extension remain live while the caller uses the storage.
pub unsafe fn provider_extension(device: wdk::PDEVICE_OBJECT) -> Option<(*mut u8, u32)> {
    if device.is_null() {
        return None;
    }
    // SAFETY: caller guarantees a live driver-created device object.
    unsafe {
        let ext = (*device).DeviceExtension.cast::<Extension>();
        if ext.is_null() || (*ext).kind != Kind::Volume {
            return None;
        }
        let len = (*ext).provider_size;
        Some((ext.cast::<u8>().add(mem::size_of::<Extension>()), len))
    }
}
unsafe fn ready(dev: wdk::PDEVICE_OBJECT) {
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        (*dev).Flags &= !INITIALIZING;
    }
}
unsafe fn link(base: &str, target: &mut Name) -> Result<(), Status> {
    let mut name = Name::new(base, &[])?;
    let mut a = name.unicode();
    let mut b = target.unicode();
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let result = unsafe { wdk::IoCreateSymbolicLink(&mut a, &mut b) };
    if result < 0 {
        Err(Status(result as u32))
    } else {
        Ok(())
    }
}
/// Prepare the disk and network controls and register the MUP provider for one silo.
/// The supplied suffix includes the leading `+` for side-by-side instances.
///
/// # Safety
/// Driver dispatch and `context` must be fully initialized and live before
/// calling; caller must be at PASSIVE_LEVEL and serialize init/finalization.
pub unsafe fn initialize_silo(
    driver: wdk::PDRIVER_OBJECT,
    suffix: &[u16],
    context: *mut core::ffi::c_void,
    container: Option<&wdk::GUID>,
) -> Result<Devices, Status> {
    if driver.is_null() || context.is_null() {
        return Err(INVALID_PARAMETER);
    }
    let mut disk_name = Name::new(DISK_NAME, suffix)?;
    let mut net_name = Name::new(NET_NAME, suffix)?;
    let mut mup_name = Name::new(MUP_NAME, suffix)?;
    if let Some(guid) = container
        && (guid.Data1 != 0 || guid.Data2 != 0 || guid.Data3 != 0 || guid.Data4 != [0; 8])
    {
        use core::fmt::Write;
        write!(
            &mut mup_name,
            "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
            guid.Data1,
            guid.Data2,
            guid.Data3,
            guid.Data4[0],
            guid.Data4[1],
            guid.Data4[2],
            guid.Data4[3],
            guid.Data4[4],
            guid.Data4[5],
            guid.Data4[6],
            guid.Data4[7]
        )
        .map_err(|_| INVALID_PARAMETER)?;
    }
    let mut result = Devices::new();
    result.mup_name[..mup_name.len].copy_from_slice(&mup_name.text[..mup_name.len]);
    result.mup_name_len = mup_name.len;
    let operation = (|| -> Result<(), Status> {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        result.disk = unsafe {
            create(
                driver,
                Some(&mut disk_name),
                Kind::ControlDisk,
                DISK_FS,
                SECURE_OPEN,
                context,
                Some(("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;WD)", &CONTROL_GUID)),
            )?
        };
        if suffix.len() > 1 {
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            unsafe {
                link(DISK_NAME, &mut disk_name)?;
            }
            result.disk_link = true;
        }
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        result.network = unsafe {
            create(
                driver,
                Some(&mut net_name),
                Kind::ControlNetwork,
                NETWORK_FS,
                SECURE_OPEN,
                context,
                Some(("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;WD)", &CONTROL_GUID)),
            )?
        };
        if suffix.len() > 1 {
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            unsafe {
                link(NET_NAME, &mut net_name)?;
            }
            result.net_link = true;
        }
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        result.mup = unsafe { create(driver, None, Kind::Mup, NETWORK_FS, REMOTE, context, None)? };
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            ready(result.mup);
        }
        let mup_unicode = mup_name.unicode();
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        let status = unsafe {
            wdk::FsRtlRegisterUncProviderEx(&mut result.mup_handle, &mup_unicode, result.mup, 0)
        };
        if status < 0 {
            result.mup_handle = ptr::null_mut();
            return Err(Status(status as u32));
        }
        // SAFETY: retain the three primary objects until final driver teardown.
        unsafe {
            wdk::ObfReferenceObject(result.disk.cast());
            wdk::ObfReferenceObject(result.network.cast());
            wdk::ObfReferenceObject(result.mup.cast());
        }
        result.references_held = true;
        Ok(())
    })();
    if let Err(e) = operation {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            finalize(&mut result);
        }
        return Err(e);
    }
    Ok(result)
}

/// # Safety
/// Called once at PASSIVE_LEVEL after the completed device set is installed
/// in its permanent globals. Registration can synchronously dispatch mounts.
pub(crate) unsafe fn publish_controls(devices: *mut Devices) {
    // SAFETY: the primary objects have references and initialization is serialized.
    unsafe {
        (*devices).registered = true;
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        ready((*devices).network);
        ready((*devices).disk);
        wdk::IoRegisterFileSystem((*devices).disk);
    }
}

/// Unpublish primary devices but retain their objects for final driver teardown.
/// This is idempotent and may run while existing handles still reference them.
/// # Safety
/// The caller serializes silo initialization, unload and final teardown and runs
/// at PASSIVE_LEVEL. Successful initialization owns three object references.
pub unsafe fn unpublish_for_unload(devices: &mut Devices) {
    // SAFETY: the caller serializes these one-time WDK transitions.
    unsafe {
        if devices.registered {
            wdk::IoUnregisterFileSystem(devices.disk);
            devices.registered = false;
        }
        if !devices.mup_handle.is_null() {
            wdk::FsRtlDeregisterUncProvider(devices.mup_handle);
            devices.mup_handle = ptr::null_mut();
        }
        if !devices.mup.is_null() && !devices.mup_deleted {
            wdk::IoDeleteDevice(devices.mup);
            devices.mup_deleted = true;
        }
        if devices.net_link {
            if let Ok(mut name) = Name::new(NET_NAME, &[]) {
                wdk::IoDeleteSymbolicLink(&mut name.unicode());
            }
            devices.net_link = false;
        }
        if !devices.network.is_null() && !devices.net_deleted {
            wdk::IoDeleteDevice(devices.network);
            devices.net_deleted = true;
        }
        if devices.disk_link {
            if let Ok(mut name) = Name::new(DISK_NAME, &[]) {
                wdk::IoDeleteSymbolicLink(&mut name.unicode());
            }
            devices.disk_link = false;
        }
        if !devices.disk.is_null() && !devices.disk_deleted {
            wdk::IoDeleteDevice(devices.disk);
            devices.disk_deleted = true;
        }
    }
}
/// Finalize retained primary objects after volume and IRP users have drained.
/// # Safety
/// Caller must serialize with unpublish and drain all volume/device users first.
pub unsafe fn finalize(devices: &mut Devices) {
    // SAFETY: WDK unpublication and each retained reference are owned here.
    unsafe {
        unpublish_for_unload(devices);
        if devices.references_held {
            wdk::ObfDereferenceObject(devices.mup.cast());
            wdk::ObfDereferenceObject(devices.network.cast());
            wdk::ObfDereferenceObject(devices.disk.cast());
            devices.references_held = false;
        }
        devices.mup = ptr::null_mut();
        devices.network = ptr::null_mut();
        devices.disk = ptr::null_mut();
    }
}
/// Created volume pair. Network volumes have no virtual disk and instead own
/// a MUP registration and a symbolic link from `volume_name` to the provider.
pub struct VolumePair {
    pub volume: wdk::PDEVICE_OBJECT,
    pub virtual_disk: wdk::PDEVICE_OBJECT,
    network_registered: bool,
    link_created: bool,
    volume_name: Name,
}
/// MUP table implementation must acquire/release its volume reference itself.
pub type MupRegister = unsafe fn(wdk::PDEVICE_OBJECT, wdk::PDEVICE_OBJECT) -> wdk::NTSTATUS;
pub type MupUnregister = unsafe fn(wdk::PDEVICE_OBJECT, wdk::PDEVICE_OBJECT);
pub struct MupCallbacks {
    pub register: MupRegister,
    pub unregister: MupUnregister,
}
/// Create and initialize the device objects, then register network volumes.
/// `name` is the complete `\Device\Volume{GUID}` UTF-16 name generated by
/// the caller; `context` must already describe initialized per-volume state.
///
/// # Safety
/// The driver, devices, callbacks and context must remain live; caller must
/// serialize the per-volume transition, operate at PASSIVE_LEVEL, and supply
/// callbacks implementing the MUP prefix table with valid device references.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create_volume_pair(
    driver: wdk::PDRIVER_OBJECT,
    devices: &Devices,
    name: &[u16],
    network: bool,
    sector: u16,
    context: *mut core::ffi::c_void,
    extra: u32,
    callbacks: MupCallbacks,
) -> Result<VolumePair, Status> {
    if driver.is_null()
        || context.is_null()
        || devices.mup.is_null()
        || name.is_empty()
        || name.len() > 128
        || sector == 0
    {
        return Err(INVALID_PARAMETER);
    }
    let mut volume_name = Name::new("", name)?;
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let volume = unsafe {
        create_with_extra(
            driver,
            None,
            Kind::Volume,
            if network { NETWORK_FS } else { DISK_FS },
            if network { REMOTE } else { 0 },
            context,
            None,
            extra,
        )?
    };
    let mut pair = VolumePair {
        volume,
        virtual_disk: ptr::null_mut(),
        network_registered: false,
        link_created: false,
        volume_name: Name::new("", name)?,
    };
    let operation = (|| -> Result<(), Status> {
        if !network {
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            pair.virtual_disk = unsafe {
                create(
                    driver,
                    Some(&mut volume_name),
                    Kind::VirtualDisk,
                    DISK,
                    0,
                    context,
                    Some(("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGX;;;WD)", &VIRTUAL_GUID)),
                )?
            };
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            unsafe {
                (*pair.virtual_disk).SectorSize = sector;
            }
        }
        // SAFETY: this device is still unpublished while geometry is assigned.
        unsafe {
            (*pair.volume).SectorSize = sector;
        }
        if network {
            // Legacy immediate-network creation has no caller-side init phase.
            // SAFETY: caller supplied fully initialized context.
            unsafe {
                ready(pair.volume);
            }
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            let result = unsafe { (callbacks.register)(devices.mup, pair.volume) };
            if result < 0 {
                return Err(Status(result as u32));
            }
            pair.network_registered = true;
            let mut provider = Name::new("", &devices.mup_name[..devices.mup_name_len])?;
            let mut source = pair.volume_name.unicode();
            let mut target = provider.unicode();
            // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
            let result = unsafe { wdk::IoCreateSymbolicLink(&mut source, &mut target) };
            if result < 0 {
                return Err(Status(result as u32));
            }
            pair.link_created = true;
        }
        Ok(())
    })();
    if let Err(e) = operation {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            delete_volume_pair(devices, &mut pair, callbacks.unregister);
        }
        return Err(e);
    }
    Ok(pair)
}
/// Undo network registration and delete a drained volume pair.
///
/// # Safety
/// All open files, queued IRPs, timers and device references must already be
/// drained. Call at PASSIVE_LEVEL while holding the volume lifecycle lock.
pub unsafe fn delete_volume_pair(
    devices: &Devices,
    pair: &mut VolumePair,
    unregister: MupUnregister,
) {
    if pair.link_created {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::IoDeleteSymbolicLink(&mut pair.volume_name.unicode());
        }
        pair.link_created = false;
    }
    if pair.network_registered {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            unregister(devices.mup, pair.volume);
        }
        pair.network_registered = false;
    }
    if !pair.virtual_disk.is_null() {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::IoDeleteDevice(pair.virtual_disk);
        }
        pair.virtual_disk = ptr::null_mut();
    }
    if !pair.volume.is_null() {
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::IoDeleteDevice(pair.volume);
        }
        pair.volume = ptr::null_mut();
    }
}

/// Intrusive MUP entry, owned by the volume and pinned until unregistered.
#[repr(C)]
pub struct MupEntry {
    next: *mut MupEntry,
    volume: wdk::PDEVICE_OBJECT,
    length: u16,
    prefix: [u16; 192],
}
impl MupEntry {
    pub const fn new() -> Self {
        Self {
            next: ptr::null_mut(),
            volume: ptr::null_mut(),
            length: 0,
            prefix: [0; 192],
        }
    }
}
impl Default for MupEntry {
    fn default() -> Self {
        Self::new()
    }
}
/// One per MUP device. Allocate in nonpaged, stable storage; initialize before
/// publishing and drain all operations and entries before freeing.
#[repr(C)]
pub struct MupTable {
    mutex: wdk::FAST_MUTEX,
    head: *mut MupEntry,
}
impl MupTable {
    /// # Safety
    /// `table` must point to writable, aligned, stable nonpaged storage, with no
    /// concurrent access; caller must retain it until after the last operation.
    pub unsafe fn initialize(table: *mut Self) {
        // SAFETY: guaranteed by the caller; fields match ExInitializeFastMutex.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            ptr::write_bytes(table, 0, 1);
            (*table).mutex.Count = 1;
            wdk::KeInitializeEvent(
                ptr::addr_of_mut!((*table).mutex.Event),
                wdk::_EVENT_TYPE_SynchronizationEvent,
                0,
            );
        }
    }
    /// Register a prefix and retain a device object reference until removal.
    /// # Safety
    /// Table and entry must be initialized and pinned; entry must not already
    /// belong to a table; `volume` must be a live device object.
    pub unsafe fn register(
        table: *mut Self,
        entry: *mut MupEntry,
        prefix: &[u16],
        volume: wdk::PDEVICE_OBJECT,
    ) -> Result<(), Status> {
        if table.is_null()
            || entry.is_null()
            || volume.is_null()
            || prefix.len() > 191
            || winfsp_driver::control::class_name(prefix).is_err()
        {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: caller pins objects, mutex protects the linked list, and the
        // object reference keeps the target alive across table membership.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*table).mutex));
            if !(*entry).volume.is_null() {
                wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
                return Err(INVALID_PARAMETER);
            }
            let mut current = (*table).head;
            while !current.is_null() {
                if unicode_equal(&(&(*current).prefix)[..(*current).length as usize], prefix) {
                    wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
                    return Err(winfsp_driver::control::NAME_COLLISION);
                }
                current = (*current).next;
            }
            (&mut (*entry).prefix)[..prefix.len()].copy_from_slice(prefix);
            (*entry).length = prefix.len() as u16;
            (*entry).volume = volume;
            wdk::ObfReferenceObject(volume.cast());
            (*entry).next = (*table).head;
            (*table).head = entry;
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
        }
        Ok(())
    }
    /// Remove exactly this entry, returning whether it was present.
    /// # Safety
    /// Table and entry must remain pinned and valid for the whole operation.
    pub unsafe fn unregister(table: *mut Self, entry: *mut MupEntry) -> bool {
        if table.is_null() || entry.is_null() {
            return false;
        }
        // SAFETY: mutex serializes link updates and caller pins table and entry.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*table).mutex));
            let mut cursor = ptr::addr_of_mut!((*table).head);
            while !(*cursor).is_null() && *cursor != entry {
                cursor = ptr::addr_of_mut!((**cursor).next);
            }
            if (*cursor).is_null() {
                wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
                return false;
            }
            *cursor = (*entry).next;
            let volume = (*entry).volume;
            (*entry).volume = ptr::null_mut();
            (*entry).next = ptr::null_mut();
            (*entry).length = 0;
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
            wdk::ObfDereferenceObject(volume.cast());
            true
        }
    }
    /// Find the longest full prefix and return a referenced device. The caller
    /// must dereference it or pass it to `forward_referenced`.
    /// # Safety
    /// Table must be initialized, pinned and live for the duration of the call.
    pub unsafe fn lookup(table: *mut Self, path: &[u16]) -> Option<wdk::PDEVICE_OBJECT> {
        if table.is_null() {
            return None;
        }
        // SAFETY: mutex protects entries, and a reference is taken before unlock.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*table).mutex));
            let mut current = (*table).head;
            let mut best = ptr::null_mut();
            let mut best_len = 0;
            while !current.is_null() {
                let n = (*current).length as usize;
                if n > best_len
                    && n <= path.len()
                    && (n == path.len() || path[n] == 92)
                    && unicode_equal(&(&(*current).prefix)[..n], &path[..n])
                {
                    best = (*current).volume;
                    best_len = n;
                }
                current = (*current).next;
            }
            if !best.is_null() {
                wdk::ObfReferenceObject(best.cast());
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
            if best.is_null() { None } else { Some(best) }
        }
    }
    /// Return the class-prefix length in bytes accepted by QUERY_PATH_EX.
    /// # Safety
    /// Table must be initialized, pinned and live for the duration of the call.
    pub unsafe fn query_class(table: *mut Self, path: &[u16]) -> Result<usize, Status> {
        let class = winfsp_driver::control::class_name(path)
            .map_err(|_| winfsp_driver::control::BAD_NETWORK_PATH)?;
        if table.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: the lock keeps every inspected entry alive and immutable.
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*table).mutex));
            let mut current = (*table).head;
            let mut found = false;
            while !current.is_null() {
                let prefix = &(&(*current).prefix)[..(*current).length as usize];
                if winfsp_driver::control::class_name(prefix).is_ok_and(|s| unicode_equal(s, class))
                {
                    found = true;
                    break;
                }
                current = (*current).next;
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*table).mutex));
            if found {
                Ok(class.len() * 2)
            } else {
                Err(winfsp_driver::control::BAD_NETWORK_PATH)
            }
        }
    }
}
unsafe fn unicode_equal(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() || a.len() > u16::MAX as usize / 2 {
        return false;
    }
    let a = wdk::UNICODE_STRING {
        Length: (a.len() * 2) as u16,
        MaximumLength: (a.len() * 2) as u16,
        Buffer: a.as_ptr().cast_mut(),
    };
    let b = wdk::UNICODE_STRING {
        Length: (b.len() * 2) as u16,
        MaximumLength: (b.len() * 2) as u16,
        Buffer: b.as_ptr().cast_mut(),
    };
    // SAFETY: both counted strings are backed by live input slices for the call.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe { wdk::RtlEqualUnicodeString(&a, &b, 1) != 0 }
}
/// Forward an IRP to a device reference returned by `MupTable::lookup`.
/// # Safety
/// Device must hold a reference and IRP must be live with an available stack
/// location. The caller transfers completion ownership and may not access IRP.
pub unsafe fn forward_referenced(device: wdk::PDEVICE_OBJECT, irp: wdk::PIRP) -> wdk::NTSTATUS {
    // SAFETY: caller supplies a referenced device and valid IRP stack location;
    // this is the WDK IoSkipCurrentIrpStackLocation operation.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        (*irp).CurrentLocation += 1;
        let stack = ptr::addr_of_mut!(
            (*irp)
                .Tail
                .Overlay
                .__bindgen_anon_2
                .__bindgen_anon_1
                .CurrentStackLocation
        );
        *stack = (*stack).add(1);
        let result = wdk::IofCallDriver(device, irp);
        wdk::ObfDereferenceObject(device.cast());
        result
    }
}

/// Inputs for direct MUP table registration of a network volume.
pub struct NetworkVolumeSpec<'a> {
    pub name: &'a [u16],
    pub prefix: &'a [u16],
    pub sector: u16,
    pub context: *mut core::ffi::c_void,
    pub table: *mut MupTable,
    pub entry: *mut MupEntry,
}
/// Create a network volume and register it in this driver's MUP table.
/// # Safety
/// All pointers must be valid, pinned and live until deletion; the context is
/// fully initialized before publication. Caller holds the volume lifecycle
/// lock and runs at PASSIVE_LEVEL. MUP entry must be initialized and unlinked.
pub unsafe fn create_network_volume(
    driver: wdk::PDRIVER_OBJECT,
    devices: &Devices,
    spec: NetworkVolumeSpec<'_>,
) -> Result<VolumePair, Status> {
    if driver.is_null()
        || devices.mup.is_null()
        || spec.context.is_null()
        || spec.table.is_null()
        || spec.entry.is_null()
        || spec.name.is_empty()
        || spec.name.len() > 128
        || spec.sector == 0
    {
        return Err(INVALID_PARAMETER);
    }
    let name = Name::new("", spec.name)?;
    let mut target = Name::new("", &devices.mup_name[..devices.mup_name_len])?;
    // SAFETY: caller owns the live driver and initialized volume context.
    let volume = unsafe {
        create(
            driver,
            None,
            Kind::Volume,
            NETWORK_FS,
            REMOTE,
            spec.context,
            None,
        )?
    };
    let mut pair = VolumePair {
        volume,
        virtual_disk: ptr::null_mut(),
        network_registered: false,
        link_created: false,
        volume_name: name,
    };
    // SAFETY: volume is newly created and its context is ready for dispatch.
    unsafe {
        (*volume).SectorSize = spec.sector;
        ready(volume);
    }
    // SAFETY: table and entry are pinned and live; volume has just been created.
    if let Err(error) = unsafe { MupTable::register(spec.table, spec.entry, spec.prefix, volume) } {
        // SAFETY: the volume has not been published into the MUP table.
        unsafe {
            wdk::IoDeleteDevice(volume);
        }
        return Err(error);
    }
    pair.network_registered = true;
    let mut source_name = pair.volume_name.unicode();
    let mut target_name = target.unicode();
    // SAFETY: counted names remain live throughout the WDK call.
    let status = unsafe { wdk::IoCreateSymbolicLink(&mut source_name, &mut target_name) };
    if status < 0 {
        // SAFETY: remove the table-owned reference before deleting the device.
        unsafe {
            MupTable::unregister(spec.table, spec.entry);
            wdk::IoDeleteDevice(volume);
        }
        return Err(Status(status as u32));
    }
    pair.link_created = true;
    Ok(pair)
}
/// Unregister a network volume created by `create_network_volume`.
/// # Safety
/// Call with the original table and entry, after preventing and draining new
/// operations and all active volume references, at PASSIVE_LEVEL.
pub unsafe fn delete_network_volume(
    pair: &mut VolumePair,
    table: *mut MupTable,
    entry: *mut MupEntry,
) {
    if pair.link_created {
        // SAFETY: pair owns this link and its name storage remains live.
        unsafe {
            wdk::IoDeleteSymbolicLink(&mut pair.volume_name.unicode());
        }
        pair.link_created = false;
    }
    if pair.network_registered {
        // SAFETY: caller supplies the original live table and linked entry.
        unsafe {
            MupTable::unregister(table, entry);
        }
        pair.network_registered = false;
    }
    if !pair.volume.is_null() {
        // SAFETY: caller has drained references and this pair owns the device.
        unsafe {
            wdk::IoDeleteDevice(pair.volume);
        }
        pair.volume = ptr::null_mut();
    }
}

/// QUERY_PATH_REQUEST_EX as defined by the x64 WDK ntifs.h.
#[repr(C)]
pub struct QueryPathRequestEx {
    security: *mut core::ffi::c_void,
    ea_length: u32,
    ea_buffer: *mut core::ffi::c_void,
    path: wdk::UNICODE_STRING,
    domain: wdk::UNICODE_STRING,
    ecp: *mut core::ffi::c_void,
    silo: *mut core::ffi::c_void,
    reserved: usize,
}
const _: () = assert!(mem::size_of::<QueryPathRequestEx>() == 80);
pub const IOCTL_REDIR_QUERY_PATH_EX: u32 = (NETWORK_FS << 16) | (100 << 2) | 3;
/// Handle the kernel-only METHOD_NEITHER MUP path query. The upstream handler
/// returns Information=0 even when it writes a four-byte LengthAccepted.
///
/// # Safety
/// For kernel-mode requests input, output and the counted PathName buffer must
/// be valid resident kernel addresses for their declared lengths. Table stays
/// pinned. This function never dereferences user-mode request pointers.
pub unsafe fn query_path_ex(
    table: *mut MupTable,
    kernel_mode: bool,
    input: *const QueryPathRequestEx,
    input_len: usize,
    output: *mut u32,
    output_len: usize,
) -> Result<(), Status> {
    if !kernel_mode {
        return Err(winfsp_driver::status::INVALID_DEVICE_REQUEST);
    }
    if input.is_null()
        || output.is_null()
        || input_len < mem::size_of::<QueryPathRequestEx>()
        || !input.is_aligned()
        || !output.is_aligned()
    {
        return Err(INVALID_PARAMETER);
    }
    if output_len < mem::size_of::<u32>() {
        return Err(winfsp_driver::status::BUFFER_TOO_SMALL);
    }
    // SAFETY: the caller guarantees a resident counted kernel input structure.
    let path = unsafe { &(*input).path };
    if path.Length % 2 != 0
        || path.Length > path.MaximumLength
        || (path.Length != 0 && (path.Buffer.is_null() || !path.Buffer.is_aligned()))
    {
        return Err(INVALID_PARAMETER);
    }
    let chars = path.Length as usize / 2;
    // SAFETY: caller guarantees the complete kernel pathname is resident.
    let value = if chars == 0 {
        &[]
    } else {
        // SAFETY: the caller guarantees the counted kernel string is resident.
        unsafe { core::slice::from_raw_parts(path.Buffer, chars) }
    };
    // SAFETY: table was initialized and remains pinned under the caller contract.
    let accepted = unsafe { MupTable::query_class(table, value)? };
    // SAFETY: the caller guarantees the aligned output word is writable.
    unsafe {
        output.write(accepted as u32);
    }
    Ok(())
}

/// Owns the extra volume reference and VPB count acquired during a disk mount.
/// Caller must retain this value and retry `release` once Windows has dropped
/// all other VPB references; dropping it early leaks rather than freeing live state.
#[must_use]
pub struct VpbLease {
    vpb: wdk::PVPB,
    volume: wdk::PDEVICE_OBJECT,
}
/// Attach a validated volume pair to a mount IRP's VPB. Caller must hold the
/// volume-list lock across matching the virtual disk and this operation.
///
/// # Safety
/// `vpb`, `target` and both pair devices are live, the caller serializes mounts
/// and volume teardown, and target carries the mount IRP's extra object reference.
pub unsafe fn mount_volume(
    pair: &VolumePair,
    vpb: wdk::PVPB,
    target: wdk::PDEVICE_OBJECT,
    serial: u32,
    stopped: bool,
) -> Result<VpbLease, Status> {
    if vpb.is_null()
        || target.is_null()
        || pair.volume.is_null()
        || pair.virtual_disk != target
        || stopped
    {
        return Err(winfsp_driver::control::UNRECOGNIZED_VOLUME);
    }
    // SAFETY: caller holds the volume lock and both device objects are live.
    unsafe {
        wdk::ObfReferenceObject(pair.volume.cast());
        let mut irql = 0;
        wdk::IoAcquireVpbSpinLock(&mut irql);
        if (*target).Vpb != vpb || (*vpb).RealDevice != target {
            wdk::IoReleaseVpbSpinLock(irql);
            wdk::ObfDereferenceObject(pair.volume.cast());
            return Err(winfsp_driver::control::UNRECOGNIZED_VOLUME);
        }
        if (*vpb).ReferenceCount == u32::MAX {
            wdk::IoReleaseVpbSpinLock(irql);
            wdk::ObfDereferenceObject(pair.volume.cast());
            return Err(INVALID_PARAMETER);
        }
        (*vpb).ReferenceCount += 1;
        (*vpb).DeviceObject = pair.volume;
        (*vpb).SerialNumber = serial;
        wdk::IoReleaseVpbSpinLock(irql);
        wdk::ObfDereferenceObject(target.cast());
    }
    Ok(VpbLease {
        vpb,
        volume: pair.volume,
    })
}
fn retire_vpb_decision(current: wdk::PVPB, leased: wdk::PVPB, references: u32) -> bool {
    !leased.is_null() && current != leased && references == 1
}
impl VpbLease {
    pub fn vpb(&self) -> wdk::PVPB {
        self.vpb
    }
    /// Release our VPB/device references only after I/O manager detached this
    /// VPB from its real device and all external VPB references have drained.
    /// # Safety
    /// Device and VPB remain live; caller serializes this lease's retirement.
    pub unsafe fn release_if_detached(&mut self, real_device: wdk::PDEVICE_OBJECT) -> bool {
        if self.vpb.is_null() || real_device.is_null() {
            return false;
        }
        // SAFETY: the VPB lock protects pointer comparison and reference count.
        unsafe {
            let mut irql = 0;
            wdk::IoAcquireVpbSpinLock(&mut irql);
            if !retire_vpb_decision((*real_device).Vpb, self.vpb, (*self.vpb).ReferenceCount) {
                wdk::IoReleaseVpbSpinLock(irql);
                return false;
            }
            (*self.vpb).ReferenceCount = 0;
            wdk::IoReleaseVpbSpinLock(irql);
            wdk::ObfDereferenceObject(self.volume.cast());
            self.vpb = ptr::null_mut();
            self.volume = ptr::null_mut();
            true
        }
    }
}
/// Intrusive registration of a pinned volume pair in the global volume list.
#[repr(C)]
pub struct VolumeLink {
    next: *mut VolumeLink,
    pair: *mut VolumePair,
    serial: u32,
    stopped: bool,
    prefix: [u16; 192],
    prefix_len: usize,
}
impl VolumeLink {
    pub const fn new() -> Self {
        Self {
            next: ptr::null_mut(),
            pair: ptr::null_mut(),
            serial: 0,
            stopped: false,
            prefix: [0; 192],
            prefix_len: 0,
        }
    }
    pub fn set_prefix(&mut self, prefix: &[u16]) -> Result<(), Status> {
        if !self.pair.is_null() || prefix.len() > self.prefix.len() {
            return Err(INVALID_PARAMETER);
        }
        self.prefix[..prefix.len()].copy_from_slice(prefix);
        self.prefix_len = prefix.len();
        Ok(())
    }
}
impl Default for VolumeLink {
    fn default() -> Self {
        Self::new()
    }
}
/// Serializes registration, stop, mount matching and removal of volume pairs.
#[repr(C)]
pub struct VolumeList {
    mutex: wdk::FAST_MUTEX,
    head: *mut VolumeLink,
}
impl VolumeList {
    /// # Safety
    /// `list` must be aligned, writable pinned nonpaged storage with no active users.
    pub unsafe fn initialize(list: *mut Self) {
        // SAFETY: caller supplies uninitialized, stable writable storage.
        unsafe {
            ptr::write_bytes(list, 0, 1);
            (*list).mutex.Count = 1;
            wdk::KeInitializeEvent(
                ptr::addr_of_mut!((*list).mutex.Event),
                wdk::_EVENT_TYPE_SynchronizationEvent,
                0,
            );
        }
    }
    /// Register a live pair and hold references to both devices until removal.
    /// # Safety
    /// List, entry and pair must be pinned and live; entry starts unlinked, and
    /// teardown must acquire the same lifecycle lock before deleting devices.
    pub unsafe fn register(
        list: *mut Self,
        entry: *mut VolumeLink,
        pair: *mut VolumePair,
        serial: u32,
    ) -> Result<(), Status> {
        if list.is_null() || entry.is_null() || pair.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: caller pins objects and mutex protects entry links and state.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            if !(*entry).pair.is_null() || (*pair).volume.is_null() {
                wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                return Err(INVALID_PARAMETER);
            }
            let mut current = (*list).head;
            while !current.is_null() {
                if (*current).pair == pair {
                    wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                    return Err(winfsp_driver::control::NAME_COLLISION);
                }
                current = (*current).next;
            }
            wdk::ObfReferenceObject((*pair).volume.cast());
            if !(*pair).virtual_disk.is_null() {
                wdk::ObfReferenceObject((*pair).virtual_disk.cast());
            }
            (*entry).pair = pair;
            (*entry).serial = serial;
            (*entry).stopped = false;
            (*entry).next = (*list).head;
            (*list).head = entry;
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
        }
        Ok(())
    }
    /// Block future mount requests for this volume; queue cancellation is a
    /// separate operation owned by the caller.
    /// # Safety
    /// List and entry must remain pinned; entry must belong to this list.
    pub unsafe fn stop(list: *mut Self, entry: *mut VolumeLink) -> Result<(), Status> {
        if list.is_null() || entry.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: caller pins both objects; mutex serializes membership and stop.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut p = (*list).head;
            while !p.is_null() && p != entry {
                p = (*p).next;
            }
            if p.is_null() {
                wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                return Err(INVALID_PARAMETER);
            }
            (*entry).stopped = true;
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
        }
        Ok(())
    }
    /// Find the virtual disk under lock and attach its live volume to a VPB.
    /// # Safety
    /// VPB and target are live and target holds the mount IRP's extra reference;
    /// list and all registered entries are pinned. Caller retains the VPB lease.
    pub unsafe fn mount(
        list: *mut Self,
        vpb: wdk::PVPB,
        target: wdk::PDEVICE_OBJECT,
    ) -> Result<VpbLease, Status> {
        if list.is_null() || target.is_null() || vpb.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: list lock protects all pairs while mount takes its own reference.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut entry = (*list).head;
            while !entry.is_null() {
                let pair = &*(*entry).pair;
                if pair.virtual_disk == target && !(*entry).stopped {
                    let result = mount_volume(pair, vpb, target, (*entry).serial, false);
                    wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                    return result;
                }
                entry = (*entry).next;
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
        }
        Err(winfsp_driver::control::UNRECOGNIZED_VOLUME)
    }
    /// Unlink a stopped volume, releasing list references. Caller still must
    /// drain IRPs and the VPB lease before deleting either device.
    /// # Safety
    /// List, entry and pair must remain pinned throughout this call.
    pub unsafe fn unregister(list: *mut Self, entry: *mut VolumeLink) -> Result<(), Status> {
        if list.is_null() || entry.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: lock protects pointers; owned device references are dropped after unlinking.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut cursor = ptr::addr_of_mut!((*list).head);
            while !(*cursor).is_null() && *cursor != entry {
                cursor = ptr::addr_of_mut!((**cursor).next);
            }
            if (*cursor).is_null() || !(*entry).stopped {
                wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                return Err(INVALID_PARAMETER);
            }
            let pair = (*entry).pair;
            let volume = (*pair).volume;
            let virtual_disk = (*pair).virtual_disk;
            *cursor = (*entry).next;
            (*entry).next = ptr::null_mut();
            (*entry).pair = ptr::null_mut();
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
            if !virtual_disk.is_null() {
                wdk::ObfDereferenceObject(virtual_disk.cast());
            }
            wdk::ObfDereferenceObject(volume.cast());
        }
        Ok(())
    }
}

/// Immutable per-virtual-device values used by buffered device controls.
pub struct VirtualDeviceInfo<'a> {
    pub sector_size: u32,
    pub name: &'a [u8],
    pub mountdev_id: Option<&'a [u8; 16]>,
}
/// Run virtual-device storage and mountdev IOCTLs against the I/O manager's
/// buffered IRP and set IoStatus.Information. The caller completes the IRP.
/// # Safety
/// `irp` and `stack` must be a live DEVICE_CONTROL IRP and its current stack.
/// Its buffered system allocation must remain valid for max(input, output)
/// bytes; the info and its referenced data remain live for the call.
pub unsafe fn virtual_device_ioctl(
    irp: wdk::PIRP,
    stack: wdk::PIO_STACK_LOCATION,
    info: &VirtualDeviceInfo<'_>,
) -> Status {
    if irp.is_null() || stack.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: caller supplies a live IRP and matching DEVICE_CONTROL stack.
    let (params, system) = unsafe {
        (
            (*stack).Parameters.DeviceIoControl,
            (*irp).AssociatedIrp.SystemBuffer,
        )
    };
    if !matches!(
        params.IoControlCode,
        winfsp_driver::control::IOCTL_STORAGE_QUERY_PROPERTY
            | winfsp_driver::control::IOCTL_MOUNTDEV_QUERY_DEVICE_NAME
            | winfsp_driver::control::IOCTL_MOUNTDEV_QUERY_UNIQUE_ID
    ) {
        // SAFETY: caller gives exclusive access to the uncompleted IRP.
        unsafe {
            (*irp).IoStatus.Information = 0;
        }
        return winfsp_driver::control::UNRECOGNIZED_VOLUME;
    }
    let input = params.InputBufferLength as usize;
    let output = params.OutputBufferLength as usize;
    let len = input.max(output);
    if len != 0 && system.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: buffered-IRP allocation is valid for the maximum requested size.
    let data = if len == 0 {
        &mut []
    } else {
        // SAFETY: the buffered IRP allocation covers the requested lengths.
        unsafe { core::slice::from_raw_parts_mut(system.cast::<u8>(), len) }
    };
    let result = winfsp_driver::control::virtual_device_control(
        params.IoControlCode,
        input,
        output,
        data,
        info.sector_size,
        info.name,
        info.mountdev_id,
    );
    // SAFETY: caller gives exclusive access to the uncompleted IRP.
    unsafe {
        (*irp).IoStatus.Information = result.information as u64;
    }
    result.status
}

/// Result of MUP routing. For Complete the caller writes the status and
/// information and completes the IRP; Forwarded transfers IRP ownership.
pub enum MupDispatch {
    Complete { status: Status, information: usize },
    Forwarded(wdk::NTSTATUS),
}
/// Resolve a file object to a volume with a new object reference, or return null.
pub type ResolveMupFile = unsafe fn(wdk::PFILE_OBJECT) -> wdk::PDEVICE_OBJECT;
/// Route a MUP IRP, handling control-device opens, class queries and normal
/// volume forwarding. The resolver recognizes both file nodes and volume opens.
/// # Safety
/// The IRP and current stack are valid; file names and all kernel-mode query
/// pointers follow their WDK contracts. Resolver returns an object reference.
/// The table and all registered volumes remain live throughout dispatch.
pub unsafe fn dispatch_mup(
    table: *mut MupTable,
    irp: wdk::PIRP,
    resolve: ResolveMupFile,
) -> MupDispatch {
    use winfsp_driver::status::{INVALID_DEVICE_REQUEST, SUCCESS};
    let complete = |status, information| MupDispatch::Complete {
        status,
        information,
    };
    if table.is_null() || irp.is_null() {
        return complete(INVALID_PARAMETER, 0);
    }
    // SAFETY: caller supplies a live IRP and its current stack.
    let stack = unsafe { crate::dispatch::stack(irp) };
    if stack.is_null() {
        return complete(INVALID_PARAMETER, 0);
    }
    // SAFETY: the stack belongs to this IRP for the duration of dispatch.
    let (major, file) = unsafe { ((*stack).MajorFunction, (*stack).FileObject) };
    if major == wdk::IRP_MJ_DEVICE_CONTROL as u8 {
        // SAFETY: DeviceIoControl is the active union member for this major code.
        let control = unsafe { (*stack).Parameters.DeviceIoControl };
        if control.IoControlCode == IOCTL_REDIR_QUERY_PATH_EX {
            // SAFETY: kernel-only query pointers are checked and caller guarantees
            // the WDK lifetime of their resident buffers.
            let result = unsafe {
                query_path_ex(
                    table,
                    (*irp).RequestorMode == 0,
                    control.Type3InputBuffer.cast(),
                    control.InputBufferLength as usize,
                    (*irp).UserBuffer.cast(),
                    control.OutputBufferLength as usize,
                )
            };
            return complete(result.err().unwrap_or(SUCCESS), 0);
        }
    }
    if major == 0 {
        if file.is_null() {
            return complete(INVALID_PARAMETER, 0);
        }
        // SAFETY: create IRPs supply a live file object.
        let (name, related) = unsafe { (&(*file).FileName, (*file).RelatedFileObject) };
        if name.Length == 0 && related.is_null() {
            return complete(SUCCESS, 1);
        }
        if !related.is_null() {
            // SAFETY: resolver returns a new reference for a live related object.
            let device = unsafe { resolve(related) };
            if !device.is_null() {
                // SAFETY: the resolved target carries a reference and IRP is live.
                return MupDispatch::Forwarded(unsafe { forward_referenced(device, irp) });
            }
        } else if name.Length % 2 == 0
            && name.Length <= name.MaximumLength
            && !name.Buffer.is_null()
            && name.Buffer.is_aligned()
        {
            // SAFETY: caller guarantees the file object's counted name is valid.
            let path =
                unsafe { core::slice::from_raw_parts(name.Buffer, name.Length as usize / 2) };
            // SAFETY: table is pinned and lookup returns a referenced device.
            if let Some(device) = unsafe { MupTable::lookup(table, path) } {
                // SAFETY: lookup returned a reference and IRP is live.
                return MupDispatch::Forwarded(unsafe { forward_referenced(device, irp) });
            }
        }
        return complete(winfsp_driver::control::BAD_NETWORK_PATH, 0);
    }
    if !file.is_null() {
        // SAFETY: resolver returns a new reference or null for the live file object.
        let device = unsafe { resolve(file) };
        if !device.is_null() {
            // SAFETY: resolver returned a reference and IRP is live.
            return MupDispatch::Forwarded(unsafe { forward_referenced(device, irp) });
        }
    }
    match major {
        0x02 | 0x12 => complete(SUCCESS, 0),
        0x05 | 0x06 => complete(INVALID_PARAMETER, 0),
        _ => complete(INVALID_DEVICE_REQUEST, 0),
    }
}

/// Execute IRP_MN_MOUNT_VOLUME against the registered volume list. The caller
/// stores the returned lease in the mounted volume state before completing IRP.
/// # Safety
/// IRP/current stack must be a live mount request with the extra target object
/// reference described by the WDK; list and registered volumes remain pinned.
pub unsafe fn dispatch_mount(list: *mut VolumeList, irp: wdk::PIRP) -> Result<VpbLease, Status> {
    if irp.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller supplies an IRP with a current stack location.
    let stack = unsafe { crate::dispatch::stack(irp) };
    if stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller states that this is a file-system-control mount request.
    let request = unsafe { (*stack).Parameters.MountVolume };
    // SAFETY: list and WDK mount parameters satisfy the required lifetimes.
    let lease = unsafe { VolumeList::mount(list, request.Vpb, request.DeviceObject)? };
    // SAFETY: caller owns the uncompleted IRP.
    unsafe {
        (*irp).IoStatus.Information = 0;
    }
    Ok(lease)
}

/// Classify a control-device IRP and validate transaction lengths and mode.
/// The returned action is executed by the owner's queue/mount/notify handlers.
/// # Safety
/// IRP and its current stack and optional file object must be live and owned by
/// this dispatch; the major function must be DEVICE_CONTROL or FILE_SYSTEM_CONTROL.
pub unsafe fn route_control_irp(irp: wdk::PIRP) -> Result<winfsp_driver::control::Action, Status> {
    use winfsp_driver::control::{self, Action};
    if irp.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller supplies a live IRP with a current stack location.
    let stack = unsafe { crate::dispatch::stack(irp) };
    if stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller guarantees the IRP and optional file object remain live.
    let (major, minor, file, mode) = unsafe {
        (
            (*stack).MajorFunction,
            (*stack).MinorFunction,
            (*stack).FileObject,
            (*irp).RequestorMode,
        )
    };
    // SAFETY: nonnull file objects on this IRP remain live throughout dispatch.
    let bound = !file.is_null() && unsafe { !(*file).FsContext2.is_null() };
    if major == wdk::IRP_MJ_FILE_SYSTEM_CONTROL as u8 && minor != 0 {
        return control::control_fsctl(minor, 0, bound);
    }
    let (action, code, input, output) = if major == wdk::IRP_MJ_FILE_SYSTEM_CONTROL as u8 {
        // SAFETY: FILE_SYSTEM_CONTROL selects this stack union member.
        let p = unsafe { (*stack).Parameters.FileSystemControl };
        (
            control::control_fsctl(minor, p.FsControlCode, bound)?,
            p.FsControlCode,
            p.InputBufferLength,
            p.OutputBufferLength,
        )
    } else if major == wdk::IRP_MJ_DEVICE_CONTROL as u8 {
        // SAFETY: DEVICE_CONTROL selects this stack union member.
        let p = unsafe { (*stack).Parameters.DeviceIoControl };
        (
            control::control_ioctl(p.IoControlCode, bound)?,
            p.IoControlCode,
            p.InputBufferLength,
            p.OutputBufferLength,
        )
    } else {
        return Err(winfsp_driver::status::INVALID_DEVICE_REQUEST);
    };
    if action == Action::Transact {
        control::validate_transaction(code, mode == 0, input as usize, output as usize)?;
    }
    Ok(action)
}

impl VolumeList {
    /// Serialize active names as consecutive UTF-16LE NUL-terminated strings.
    /// # Safety
    /// List and entries must remain pinned; the output is caller-owned kernel memory.
    pub unsafe fn names(list: *mut Self, network: bool, out: &mut [u8]) -> Result<usize, Status> {
        if list.is_null() || out.len() > u16::MAX as usize {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: mutex protects all linked entries and the caller owns output.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut entry = (*list).head;
            let mut written = 0;
            while !entry.is_null() {
                let pair = &*(*entry).pair;
                if !(*entry).stopped && pair.virtual_disk.is_null() == network {
                    let name = &pair.volume_name.text[..pair.volume_name.len];
                    let prefix = if network {
                        &(&(*entry).prefix)[..(*entry).prefix_len]
                    } else {
                        &[]
                    };
                    let required = (name.len() + prefix.len() + 1) * 2;
                    if out.len() - written < required {
                        wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
                        return Err(winfsp_driver::status::BUFFER_TOO_SMALL);
                    }
                    for c in name.iter().chain(prefix.iter()).chain(core::iter::once(&0)) {
                        out[written..written + 2].copy_from_slice(&c.to_le_bytes());
                        written += 2;
                    }
                }
                entry = (*entry).next;
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
            Ok(written)
        }
    }
}

/// Stop publishing a network volume through MUP while retaining its device.
/// # Safety
/// Caller holds the volume lifecycle lock and table/entry remain live.
pub unsafe fn unpublish_network_volume(
    pair: &mut VolumePair,
    table: *mut MupTable,
    entry: *mut MupEntry,
) {
    if pair.link_created {
        // SAFETY: pair owns this link and its name storage remains live.
        unsafe {
            wdk::IoDeleteSymbolicLink(&mut pair.volume_name.unicode());
        }
        pair.link_created = false;
    }
    if pair.network_registered {
        // SAFETY: caller supplies the original table and linked entry.
        unsafe {
            MupTable::unregister(table, entry);
        }
        pair.network_registered = false;
    }
}

/// Create an unpublished network device. The caller registers its global
/// volume state before publishing the prefix with `publish_network`.
/// # Safety
/// Driver and context are live, initialized and pinned; call at PASSIVE_LEVEL.
pub unsafe fn create_network_unpublished(
    driver: wdk::PDRIVER_OBJECT,
    name: &[u16],
    sector: u16,
    context: *mut core::ffi::c_void,
    extra: u32,
) -> Result<VolumePair, Status> {
    if driver.is_null() || context.is_null() || name.is_empty() || name.len() > 128 || sector == 0 {
        return Err(INVALID_PARAMETER);
    }
    let volume_name = Name::new("", name)?;
    // SAFETY: driver and context are live under the caller contract.
    let volume = unsafe {
        create_with_extra(
            driver,
            None,
            Kind::Volume,
            NETWORK_FS,
            REMOTE,
            context,
            None,
            extra,
        )?
    };
    // SAFETY: this newly created device is not yet published.
    unsafe {
        (*volume).SectorSize = sector;
    }
    Ok(VolumePair {
        volume,
        virtual_disk: ptr::null_mut(),
        network_registered: false,
        link_created: false,
        volume_name,
    })
}
/// Publish initialized pair devices after provider init and list registration.
/// # Safety
/// Pair devices and all referenced context are fully initialized and pinned.
pub unsafe fn activate_volume_pair(pair: &VolumePair) {
    // SAFETY: caller exclusively owns both unpublished devices.
    unsafe {
        ready(pair.volume);
        if !pair.virtual_disk.is_null() {
            ready(pair.virtual_disk);
        }
    }
}
/// Publish a prepared network volume. All fallible operations occur before the
/// prefix becomes visible to dispatch, so failure has no published volume.
/// # Safety
/// Pair, table, entry and caller-owned context must stay pinned and live; no
/// other thread may modify this pair. Call at PASSIVE_LEVEL.
pub unsafe fn publish_network(
    pair: &mut VolumePair,
    devices: &Devices,
    table: *mut MupTable,
    entry: *mut MupEntry,
    prefix: &[u16],
) -> Result<(), Status> {
    if pair.volume.is_null()
        || !pair.virtual_disk.is_null()
        || pair.link_created
        || pair.network_registered
        || devices.mup.is_null()
    {
        return Err(INVALID_PARAMETER);
    }
    let mut target = Name::new("", &devices.mup_name[..devices.mup_name_len])?;
    let mut source = pair.volume_name.unicode();
    let mut target = target.unicode();
    // SAFETY: counted names and provider are live for the WDK call.
    let result = unsafe { wdk::IoCreateSymbolicLink(&mut source, &mut target) };
    if result < 0 {
        return Err(Status(result as u32));
    }
    pair.link_created = true;
    // SAFETY: caller pins initialized table and entry and pair owns the device.
    if let Err(error) = unsafe { MupTable::register(table, entry, prefix, pair.volume) } {
        // SAFETY: this operation owns the unpublished symbolic link.
        unsafe {
            wdk::IoDeleteSymbolicLink(&mut pair.volume_name.unicode());
        }
        pair.link_created = false;
        return Err(error);
    }
    pair.network_registered = true;
    Ok(())
}

impl VolumeList {
    /// Stop every registered queue without canceling in-flight requests.
    /// # Safety
    /// The list and all linked volume contexts remain pinned; caller serializes
    /// the enclosing driver unload and is at PASSIVE_LEVEL.
    pub unsafe fn stop_all(list: *mut Self) {
        if list.is_null() {
            return;
        }
        // SAFETY: the list mutex protects entries while each queue is stopped.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut entry = (*list).head;
            while !entry.is_null() {
                let pair = (*entry).pair;
                if !pair.is_null() && !(*pair).volume.is_null() {
                    let ext = (*(*pair).volume).DeviceExtension.cast::<Extension>();
                    if !ext.is_null() && !(*ext).context.is_null() {
                        let volume = (*ext).context.cast::<crate::volume::Volume>();
                        crate::queue::stop((*volume).queue.as_mut_ptr());
                        (*entry).stopped = true;
                    }
                }
                entry = (*entry).next;
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
        }
    }
}

impl VolumeList {
    /// Find our virtual disk by pointer identity before examining its extension.
    /// # Safety
    /// List is initialized and pinned; `driver` is the live owner. `target`
    /// is compared as an opaque address until it matches a referenced list entry.
    pub unsafe fn reference_virtual(
        list: *mut Self,
        target: wdk::PDEVICE_OBJECT,
        driver: wdk::PDRIVER_OBJECT,
    ) -> Option<crate::volume::Reference> {
        if list.is_null() || target.is_null() || driver.is_null() {
            return None;
        }
        // SAFETY: list mutex protects registered pairs and their device references.
        unsafe {
            wdk::ExAcquireFastMutex(ptr::addr_of_mut!((*list).mutex));
            let mut current = (*list).head;
            let mut result = None;
            while !current.is_null() {
                let pair = (*current).pair;
                if !pair.is_null() && (*pair).virtual_disk == target && !(*current).stopped {
                    // The pointer is now known to be our retained device object.
                    if (*target).DriverObject == driver {
                        result = crate::volume::reference_device(target);
                    }
                    break;
                }
                current = (*current).next;
            }
            wdk::ExReleaseFastMutex(ptr::addr_of_mut!((*list).mutex));
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_tail_preserves_abi_and_checks_size() {
        assert_eq!(mem::size_of::<Extension>(), 16);
        assert_eq!(mem::offset_of!(Extension, context), 8);
        assert_eq!(extension_allocation_size(0), Ok(16));
        assert_eq!(extension_allocation_size(64), Ok(80));
        assert_eq!(extension_allocation_size(u32::MAX), Err(INVALID_PARAMETER));
    }
    #[test]
    fn vpb_retirement_requires_detachment_and_sole_lease() {
        let old: wdk::PVPB = ptr::without_provenance_mut(0x1000);
        let current: wdk::PVPB = ptr::without_provenance_mut(0x2000);
        assert!(!retire_vpb_decision(old, old, 1));
        assert!(!retire_vpb_decision(current, old, 2));
        assert!(!retire_vpb_decision(current, old, 0));
        assert!(!retire_vpb_decision(current, ptr::null_mut(), 1));
        assert!(retire_vpb_decision(current, old, 1));
    }
}
