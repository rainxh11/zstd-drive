//! Driver object setup, per-silo device registration and teardown.
use crate::{
    devices::{self, Devices, MupTable, VolumeList},
    resources,
    wdk::*,
};
use core::{
    ptr,
    sync::atomic::{AtomicPtr, Ordering},
};
use winfsp_driver::{status::*, sxs::Instance};

#[repr(C)]
pub struct Globals {
    pub devices: Devices,
    pub mup: MupTable,
    pub volumes: VolumeList,
    pub reapers: crate::volume::Reapers,
    silo: PESILO,
    next: *mut Globals,
    unload_rundown: _EX_RUNDOWN_REF,
    unpublishing: bool,
}
#[repr(C)]
struct Driver {
    host: Globals,
    object: PDRIVER_OBJECT,
    fast: FAST_IO_DISPATCH,
    suffix: Instance,
    monitor: PSILO_MONITOR,
    lifecycle: _KMUTANT,
    closing: bool,
    silos: *mut Globals,
}
static ACTIVE: AtomicPtr<Driver> = AtomicPtr::new(ptr::null_mut());

/// Does this device belong to this instance of the driver?
///
/// # Safety
/// The caller holds the file's device reference and a live driver dispatch.
pub unsafe fn owns_device(device: PDEVICE_OBJECT) -> bool {
    let state = ACTIVE.load(Ordering::Acquire);
    // SAFETY: the dispatch keeps both device objects and driver state alive.
    !state.is_null() && !device.is_null() && unsafe { (*device).DriverObject == (*state).object }
}

struct Lifecycle(*mut _KMUTANT);
impl Lifecycle {
    unsafe fn lock(state: *mut Driver) -> Self {
        // SAFETY: driver storage is pinned until the monitor has drained.
        unsafe {
            let lock = ptr::addr_of_mut!((*state).lifecycle);
            KeWaitForSingleObject(lock.cast(), _KWAIT_REASON_Executive, 0, 0, ptr::null_mut());
            Self(lock)
        }
    }
}
impl Drop for Lifecycle {
    fn drop(&mut self) {
        // SAFETY: paired nonalertable acquisition on this thread.
        unsafe {
            KeReleaseMutex(self.0, 0);
        }
    }
}
fn service_path(driver: &[u16], out: &mut [u16]) -> Result<u16, Status> {
    let name = driver
        .rsplit(|c| *c == 92)
        .next()
        .ok_or(INVALID_PARAMETER)?;
    if name.is_empty() || name.contains(&0) {
        return Err(INVALID_PARAMETER);
    }
    let mut n = 0;
    for c in r"\Registry\Machine\System\CurrentControlSet\Services\"
        .encode_utf16()
        .chain(name.iter().copied())
    {
        *out.get_mut(n).ok_or(BUFFER_TOO_SMALL)? = c;
        n += 1;
    }
    u16::try_from(2 * n).map_err(|_| BUFFER_TOO_SMALL)
}
/// Host control channel only. A live dispatch prevents actual unload until
/// after the caller exits. Keep final object references through DriverUnload.
/// # Safety
/// Caller owns a current device dispatch at PASSIVE_LEVEL in a critical region.
pub unsafe fn request_unload(globals: *mut Globals) -> Result<(), Status> {
    // SAFETY: all list mutations and enumeration use lifecycle. Each linked
    // silo owns its globals until its termination callback unlinks it.
    unsafe {
        let state = ACTIVE.load(Ordering::Acquire);
        if state.is_null()
            || globals != ptr::addr_of_mut!((*state).host)
            || !PsGetCurrentServerSilo().is_null()
        {
            return Err(INVALID_DEVICE_REQUEST);
        }
        if SeSinglePrivilegeCheck(
            LUID {
                LowPart: 10,
                HighPart: 0,
            },
            1,
        ) == 0
        {
            return Err(Status(0xc0000061));
        }
        let _guard = Lifecycle::lock(state);
        if (*state).closing {
            return Ok(());
        }
        let driver = (*(*state).object).DriverName;
        let mut buf = [0u16; 320];
        let len = service_path(
            core::slice::from_raw_parts(driver.Buffer, driver.Length as usize / 2),
            &mut buf,
        )?;
        let mut name = UNICODE_STRING {
            Length: len,
            MaximumLength: 640,
            Buffer: buf.as_mut_ptr(),
        };
        let status = ZwUnloadDriver(&mut name);
        if status < 0 {
            return Err(Status(status as u32));
        }
        (*state).closing = true;
        drop(_guard);
        // Never wait for a provider or volume creation under the monitor
        // list mutex. Select one pinned silo at a time. Termination removes
        // its entry first, then waits outside that mutex before teardown.
        loop {
            let guard = Lifecycle::lock(state);
            let mut current = (*state).silos;
            while !current.is_null() && (*current).unpublishing {
                current = (*current).next;
            }
            if current.is_null() {
                break;
            }
            (*current).unpublishing = true;
            let rundown = ptr::addr_of_mut!((*current).unload_rundown);
            if ExAcquireRundownProtection(rundown) == 0 {
                continue;
            }
            drop(guard);
            let previous = PsAttachSiloToCurrentThread((*current).silo);
            crate::volume::unpublish_for_unload(current);
            PsDetachSiloFromCurrentThread(previous);
            ExReleaseRundownProtection(rundown);
        }
        crate::volume::unpublish_for_unload(globals);
        Ok(())
    }
}

unsafe fn initialize_devices(
    state: *mut Driver,
    g: *mut Globals,
    silo: PESILO,
) -> Result<(), Status> {
    // SAFETY: unpublished, aligned per-silo extension. Initialize intrusive
    // tables in place and never move them after publication.
    unsafe {
        ptr::addr_of_mut!((*g).devices).write(Devices::new());
        (*g).silo = silo;
        (*g).next = ptr::null_mut();
        (*g).unpublishing = false;
        ExInitializeRundownProtection(ptr::addr_of_mut!((*g).unload_rundown));
        MupTable::initialize(ptr::addr_of_mut!((*g).mup));
        VolumeList::initialize(ptr::addr_of_mut!((*g).volumes));
        crate::volume::initialize_reapers(ptr::addr_of_mut!((*g).reapers))?;
        let guid = if silo.is_null() {
            None
        } else {
            PsGetSiloContainerId(silo).as_ref()
        };
        let devices = match devices::initialize_silo(
            (*state).object,
            (*state).suffix.suffix(),
            g.cast(),
            guid,
        ) {
            Ok(devices) => devices,
            Err(status) => {
                crate::volume::join_reapers(g);
                return Err(status);
            }
        };
        ptr::addr_of_mut!((*g).devices).write(devices);
        devices::publish_controls(ptr::addr_of_mut!((*g).devices));
        Ok(())
    }
}

unsafe extern "C" fn create_silo(silo: PESILO) -> NTSTATUS {
    // SAFETY: callback is bracketed by PsStart/UnregisterSiloMonitor. The
    // local reference and inserted reference are separate. A failure here
    // must not prevent Windows from creating the container.
    unsafe {
        let state = ACTIVE.load(Ordering::Acquire);
        if state.is_null() {
            return 0;
        }
        let _guard = Lifecycle::lock(state);
        if (*state).closing {
            return 0;
        }
        let slot = PsGetSiloMonitorContextSlot((*state).monitor);
        let mut p = ptr::null_mut();
        if PsCreateSiloContext(
            silo,
            size_of::<Globals>() as u32,
            _POOL_TYPE_NonPagedPoolNx,
            None,
            &mut p,
        ) >= 0
        {
            if PsInsertSiloContext(silo, slot, p) >= 0 {
                KeEnterCriticalRegion();
                let previous = PsAttachSiloToCurrentThread(silo);
                let result = initialize_devices(state, p.cast(), silo);
                PsDetachSiloFromCurrentThread(previous);
                KeLeaveCriticalRegion();
                if result.is_err() {
                    PsRemoveSiloContext(silo, slot, ptr::null_mut());
                } else {
                    (*p.cast::<Globals>()).next = (*state).silos;
                    (*state).silos = p.cast();
                }
            }
            PsDereferenceSiloContext(p);
        }
        0
    }
}
unsafe extern "C" fn terminate_silo(silo: PESILO) {
    // SAFETY: the monitor owns a reference while devices are torn down.
    unsafe {
        let state = ACTIVE.load(Ordering::Acquire);
        if state.is_null() {
            return;
        }
        let slot = PsGetSiloMonitorContextSlot((*state).monitor);
        let mut p = ptr::null_mut();
        if PsGetSiloContext(silo, slot, &mut p) >= 0 {
            {
                let _guard = Lifecycle::lock(state);
                let mut link = ptr::addr_of_mut!((*state).silos);
                while !(*link).is_null() {
                    if (*link).cast() == p {
                        *link = (**link).next;
                        break;
                    }
                    link = ptr::addr_of_mut!((**link).next);
                }
            }
            ExWaitForRundownProtectionRelease(ptr::addr_of_mut!(
                (*p.cast::<Globals>()).unload_rundown
            ));
            KeEnterCriticalRegion();
            let previous = PsAttachSiloToCurrentThread(silo);
            crate::volume::join_reapers(p.cast());
            devices::finalize(&mut (*p.cast::<Globals>()).devices);
            PsDetachSiloFromCurrentThread(previous);
            KeLeaveCriticalRegion();
            PsRemoveSiloContext(silo, slot, ptr::null_mut());
            PsDereferenceSiloContext(p);
        }
    }
}

unsafe extern "C" fn unload(object: PDRIVER_OBJECT) {
    // SAFETY: invoked on unload after all volume and callback references
    // have drained, or by initialization rollback after host registration.
    unsafe {
        let state = ACTIVE.load(Ordering::Acquire);
        if state.is_null() || (*state).object != object {
            return;
        }
        PsUnregisterSiloMonitor((*state).monitor);
        crate::volume::join_reapers(ptr::addr_of_mut!((*state).host));
        devices::finalize(&mut (*state).host.devices);
        ACTIVE.store(ptr::null_mut(), Ordering::Release);
    }
}

const MAJORS: [usize; 19] = [
    0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 20, 21,
];
fn install(table: &mut [PDRIVER_DISPATCH; 28], dispatch: PDRIVER_DISPATCH) {
    for index in MAJORS {
        table[index] = dispatch;
    }
}
/// Install the WinFsp major functions and register the host before starting
/// monitoring of existing and future server silos. The I/O manager frees
/// the driver object extension even on an early initialization error.
/// # Safety
/// Called once by DriverEntry with a valid OS driver object at PASSIVE_LEVEL.
/// Dispatch must own completion for every registered operation.
pub unsafe fn initialize(object: PDRIVER_OBJECT, dispatch: PDRIVER_DISPATCH) -> Result<(), Status> {
    if object.is_null() || dispatch.is_none() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: the object is unpublished and DriverName is owned by the OS.
    unsafe {
        let name = (*object).DriverName;
        if name.Buffer.is_null() || name.Length > name.MaximumLength || name.Length & 1 != 0 {
            return Err(INVALID_PARAMETER);
        }
        let suffix = Instance::from_driver_name(core::slice::from_raw_parts(
            name.Buffer,
            name.Length as usize / 2,
        ));
        let mut p = ptr::null_mut();
        let status = IoAllocateDriverObjectExtension(
            object,
            ptr::addr_of!(ACTIVE).cast_mut().cast(),
            size_of::<Driver>() as u32,
            &mut p,
        );
        if status < 0 {
            return Err(Status(status as u32));
        }
        let state = p.cast::<Driver>();
        ptr::addr_of_mut!((*state).suffix).write(suffix);
        (*state).object = object;
        ptr::addr_of_mut!((*state).fast).write(resources::fast_io_dispatch());
        (*state).monitor = ptr::null_mut();
        KeInitializeMutex(ptr::addr_of_mut!((*state).lifecycle), 0);
        (*state).closing = false;
        (*state).silos = ptr::null_mut();
        install(&mut (*object).MajorFunction, dispatch);
        (*object).DriverUnload = Some(unload);
        (*object).FastIoDispatch = ptr::addr_of_mut!((*state).fast);
        let mut reg: _SILO_MONITOR_REGISTRATION = core::mem::zeroed();
        reg.Version = 1;
        reg.MonitorExistingSilos = 1;
        reg.__bindgen_anon_1.DriverObjectName = ptr::addr_of_mut!((*object).DriverName);
        reg.CreateCallback = Some(create_silo);
        reg.TerminateCallback = Some(terminate_silo);
        let status = PsRegisterSiloMonitor(&mut reg, ptr::addr_of_mut!((*state).monitor));
        if status < 0 {
            return Err(Status(status as u32));
        }
        if ACTIVE
            .compare_exchange(ptr::null_mut(), state, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            PsUnregisterSiloMonitor((*state).monitor);
            return Err(INTERNAL_ERROR);
        }
        if let Err(status) =
            initialize_devices(state, ptr::addr_of_mut!((*state).host), ptr::null_mut())
        {
            PsUnregisterSiloMonitor((*state).monitor);
            ACTIVE.store(ptr::null_mut(), Ordering::Release);
            return Err(status);
        }
        let status = PsStartSiloMonitor((*state).monitor);
        if status < 0 {
            unload(object);
            return Err(Status(status as u32));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unload_uses_only_the_service_basename() {
        let mut out = [0u16; 320];
        let name = [92, 65, 92, 66, 67];
        let n = service_path(&name, &mut out).unwrap();
        assert!(
            out[..n as usize / 2]
                .iter()
                .copied()
                .eq(r"\Registry\Machine\System\CurrentControlSet\Services\BC".encode_utf16())
        );
        assert_eq!(service_path(&name, &mut out[..3]), Err(BUFFER_TOO_SMALL));
        assert_eq!(service_path(&[92, 0], &mut out), Err(INVALID_PARAMETER));
        assert_eq!(service_path(&[92], &mut out), Err(INVALID_PARAMETER));
    }
    #[test]
    fn driver_major_table_leaves_unsupported_handlers_alone() {
        unsafe extern "C" fn handler(_: PDEVICE_OBJECT, _: PIRP) -> NTSTATUS {
            0
        }
        let mut table: [PDRIVER_DISPATCH; 28] = [None; 28];
        install(&mut table, Some(handler));
        for (i, slot) in table.iter().enumerate() {
            assert_eq!(slot.is_some(), !matches!(i, 1 | 15 | 19 | 22..=27));
        }
    }
}
