//! Common dispatch for the x64 DriverObject major-function vector.
use crate::{
    cache,
    devices::{self, Extension, Kind},
    directory,
    dispatch::{self, DispatchScope},
    driver, file, memory, metadata, readwrite,
    resources::{self, FULL, MAIN, NativeDescriptor, NativeFileNode},
    volinfo,
    volume::{self, Volume},
    wdk::*,
};
use core::ptr;
use winfsp_driver::{
    buffer::Access,
    ops,
    status::*,
    transfer::{Operation, Route, Transfer},
};

type Done = Result<(Status, usize), Status>;
const IGNORE: u32 = 0x10000000;

pub(crate) unsafe fn update_write(file: PFILE_OBJECT, info: ops::FileInfo) -> Result<(), Status> {
    // SAFETY: write finalizer owns the exclusive grant and a volume reference.
    unsafe {
        let owner = (*file).FsContext.cast::<file::OwnedFileNode>();
        let device = (*owner).device;
        let node = ptr::addr_of_mut!((*owner).native);
        let previous_size = (*node.cast::<FSRTL_COMMON_FCB_HEADER>()).FileSize.QuadPart;
        let v = (*(*device).DeviceExtension.cast::<Extension>())
            .context
            .cast::<Volume>();
        let geometry = volinfo::geometry(&(*v).params);
        let unit = geometry.sector_size as u64 * geometry.sectors_per_allocation_unit as u64;
        let table = ptr::addr_of_mut!((*v).files).cast();
        let mut data = winfsp_driver::nodes::FileInfo {
            allocation_size: info.allocation_size,
            file_size: info.file_size,
            attributes: info.attributes,
            reparse_tag: info.reparse_tag,
            creation_time: info.creation_time,
            last_access_time: info.last_access_time,
            last_write_time: info.last_write_time,
            change_time: info.change_time,
            ea_size: info.ea_size,
        };
        if data.file_size > i64::MAX as u64 || data.allocation_size > i64::MAX as u64 {
            return Err(INTERNAL_ERROR);
        }
        let expires = volinfo::file_expiration(&(*v).params);
        resources::invalidate_fast_info(node);
        resources::with_referenced_state(table, node, |state| {
            state.set_info(data, unit, expires, true)?;
            data = state.info;
            Ok::<_, Status>(())
        })
        .ok_or(INTERNAL_ERROR)??;
        if let file::NativeSizeUpdate::CacheRecoveryRequired(s) =
            file::publish_file_sizes(node, file, &data)?
        {
            (*node).fast_cache_ready = false;
            CcUninitializeCacheMap(file, ptr::null_mut(), ptr::null_mut());
            return Err(s);
        }
        resources::publish_fast_info(node, data, expires, false, false);
        (*v).metadata.invalidate();
        if previous_size != data.file_size as i64 {
            metadata::notify(v, node, FILE_NOTIFY_CHANGE_SIZE, FILE_ACTION_MODIFIED);
        }
        Ok(())
    }
}

struct Work {
    reference: volume::Reference,
    item: PIO_WORKITEM,
    irp: PIRP,
}
const TAG: u32 = u32::from_le_bytes(*b"FspW");
unsafe extern "C" fn worker(device: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: work has exactly one callback and owns the held volume
    // reference and locked packet through local completion or repost.
    unsafe {
        let work = context.cast::<Work>().read();
        ExFreePoolWithTag(context, TAG);
        IoFreeWorkItem(work.item);
        let irp = work.irp;
        let scope = DispatchScope::resume(irp);
        let result = transfer(work.reference.as_ptr(), device, irp, true);
        drop(scope);
        finish(irp, result);
    }
}
unsafe extern "C" fn ready(context: PVOID, _: PVOID) {
    // SAFETY: the ticket and worker have been reserved before CcDeferWrite.
    unsafe {
        let item = (*context.cast::<Work>()).item;
        IoQueueWorkItem(
            item,
            Some(worker),
            _WORK_QUEUE_TYPE_DelayedWorkQueue,
            context,
        );
    }
}
unsafe fn defer(
    v: *mut Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
    t: Transfer,
    cache_wait: bool,
    retrying: bool,
) -> Done {
    // SAFETY: capture pages before leaving the receiving thread. Reserve
    // every resource before marking the packet pending or handing it to Cc.
    unsafe {
        let sp = dispatch::stack(irp);
        let file = (*sp).FileObject;
        if (*sp).MinorFunction & 6 == 0 {
            memory::lock(
                irp,
                t.length,
                if t.op == Operation::Read {
                    Access::Write
                } else {
                    Access::Read
                },
            )?;
        }
        let reference = volume::reference(v).ok_or(CANCELLED)?;
        let p = ExAllocatePool2(0x40, size_of::<Work>() as u64, TAG).cast::<Work>();
        if p.is_null() {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let item = IoAllocateWorkItem(device);
        if item.is_null() {
            ExFreePoolWithTag(p.cast(), TAG);
            return Err(INSUFFICIENT_RESOURCES);
        }
        p.write(Work {
            reference,
            item,
            irp,
        });
        (*sp).Control |= SL_PENDING_RETURNED as u8;
        if cache_wait {
            CcDeferWrite(
                file,
                Some(ready),
                p.cast(),
                ptr::null_mut(),
                t.length,
                retrying as u8,
            );
        } else {
            ready(p.cast(), ptr::null_mut());
        }
        Ok((PENDING, 0))
    }
}

unsafe extern "C" fn resume_io(
    device: PDEVICE_OBJECT,
    irp: PIRP,
    context: PVOID,
    status: NTSTATUS,
) {
    // SAFETY: the passive oplock worker retains the node and volume. The
    // prepost routine released its resource grants before passing the IRP on.
    unsafe {
        let v = context.cast::<Volume>();
        dispatch::slot(irp).write(ptr::null_mut());
        let scope = DispatchScope::resume(irp);
        let sp = dispatch::stack(irp);
        let result = if status < 0 {
            Err(Status(status as u32))
        } else if (*irp).Cancel != 0 {
            Err(CANCELLED)
        } else if (*sp).MajorFunction == 17 {
            lock_control(v, device, irp, (*(*sp).FileObject).FsContext.cast())
        } else {
            transfer(v, device, irp, true)
        };
        drop(scope);
        finish(irp, result);
    }
}
unsafe fn check_io(
    v: *mut Volume,
    device: PDEVICE_OBJECT,
    node: *mut NativeFileNode,
    irp: PIRP,
    held: u8,
) -> Result<bool, Status> {
    // SAFETY: called with a thread-owned resource grant. Pending transfers
    // both IRP and grant to FsRtl. On failure the caller regains the IRP.
    unsafe {
        match resources::check_oplock_async(
            v,
            device,
            node,
            irp,
            held,
            ptr::null_mut(),
            0,
            v.cast(),
            resume_io,
        ) {
            Ok(resources::AsyncOplockResult::Pending) => Ok(false),
            Ok(resources::AsyncOplockResult::Ready(s)) if s >= 0 => Ok(true),
            failure => {
                resources::release(node, held);
                match failure {
                    Ok(resources::AsyncOplockResult::Ready(s)) => Err(Status(s as u32)),
                    Err(s) => Err(s),
                    _ => Err(INTERNAL_ERROR),
                }
            }
        }
    }
}
unsafe fn transfer(v: *mut Volume, device: PDEVICE_OBJECT, irp: PIRP, retrying: bool) -> Done {
    // SAFETY: live stack, file and volume. Caller holds the dispatch scope.
    unsafe {
        let sp = dispatch::stack(irp);
        let f = (*sp).FileObject;
        if f.is_null() || (*f).FsContext.is_null() || (*f).FsContext2.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let node = (*f).FsContext.cast::<NativeFileNode>();
        let desc = (*f).FsContext2.cast::<NativeDescriptor>();
        if !(*desc).references_node(node) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let (mut t, route) = readwrite::decode(irp, sp, (*node).is_directory)?;
        if route == Route::Empty {
            return Ok((SUCCESS, 0));
        }
        if route == Route::CompleteMdl {
            readwrite::complete_mdl(irp, f, t)?;
            return Ok((SUCCESS, 0));
        }
        let write = t.op == Operation::Write;
        let paging = t.flags & IRP_PAGING_IO != 0;
        if write && volinfo::flags(&(*v).params) & 512 != 0 {
            return Err(Status(0xc00000a2));
        }
        if !retrying && (KeGetCurrentIrql() != 0 || IoIsOperationSynchronous(irp) == 0 && !paging) {
            return defer(v, device, irp, t, false, false);
        }
        let direct = route == Route::Direct;
        let grant = if direct { FULL } else { MAIN };
        if !paging && (*sp).MinorFunction & 6 == 0 {
            memory::lock(
                irp,
                t.length,
                if write { Access::Read } else { Access::Write },
            )?;
        }
        if !resources::acquire(node, grant, write || direct && !paging, true) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        if !paging && !check_io(v, device, node, irp, grant)? {
            return Ok((PENDING, 0));
        }
        let checked = (|| {
            if !paging {
                let lock = ptr::addr_of_mut!((*node).file_lock);
                let allowed = if write {
                    FsRtlCheckLockForWriteAccess(lock, irp)
                } else {
                    FsRtlCheckLockForReadAccess(lock, irp)
                };
                if allowed == 0 {
                    return Err(winfsp_driver::nodes::FILE_LOCK_CONFLICT);
                }
                let sections = (*f).SectionObjectPointer;
                if direct && !sections.is_null() && !(*sections).DataSectionObject.is_null() {
                    let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
                    let mut offset = LARGE_INTEGER {
                        QuadPart: t.offset as i64,
                    };
                    let append = t.offset == u64::MAX;
                    let start = if append { ptr::null_mut() } else { &mut offset };
                    let len = if append { 0 } else { t.length };
                    if write {
                        crate::seh::guarded::CcCoherencyFlushAndPurgeCache(
                            sections, start, len, &mut io, 0,
                        )?;
                    } else {
                        crate::seh::guarded::CcFlushCache(sections, start, len, &mut io)?;
                    }
                    if io.__bindgen_anon_1.Status < 0 {
                        return Err(Status(io.__bindgen_anon_1.Status as u32));
                    }
                }
            }
            Ok(())
        })();
        if let Err(s) = checked {
            resources::release(node, grant);
            return Err(s);
        }
        if direct {
            use winfsp_driver::statistics::Counter::*;
            if !write {
                // Exclusive ownership was needed only for coherency flush.
                // Match read.c by sharing both resources across dispatch.
                if !paging {
                    resources::release(node, FULL);
                    if !resources::acquire(node, FULL, false, true) {
                        return Err(INSUFFICIENT_RESOURCES);
                    }
                }
                if (*node).create_section {
                    let size = (*node.cast::<FSRTL_COMMON_FCB_HEADER>()).FileSize.QuadPart;
                    if let Err(s) = readwrite::section_read(&mut t, size) {
                        resources::release(node, FULL);
                        return Err(s);
                    }
                }
            }
            let (requests, bytes, disk) = match (write, paging) {
                (false, true) => (UserFileReads, UserFileReadBytes, UserDiskReads),
                (true, true) => (UserFileWrites, UserFileWriteBytes, UserDiskWrites),
                (false, false) => (NonCachedReads, NonCachedReadBytes, NonCachedDiskReads),
                (true, false) => (NonCachedWrites, NonCachedWriteBytes, NonCachedDiskWrites),
            };
            (*v).stats.add(requests, 1);
            (*v).stats.add(bytes, t.length);
            (*v).stats.add(disk, 1);
            let status = readwrite::post_direct(
                device,
                ptr::addr_of_mut!((*v).queue).cast(),
                irp,
                t,
                0,
                update_write,
            );
            return Ok((status, 0));
        }
        let result = cache::cached(device, irp, t, true, retrying);
        resources::release(node, grant);
        match result? {
            cache::Outcome::Done(n) => Ok((SUCCESS, n)),
            cache::Outcome::Retry => defer(v, device, irp, t, false, retrying),
            cache::Outcome::DeferWrite => defer(v, device, irp, t, true, retrying),
        }
    }
}
unsafe fn finish(irp: PIRP, r: Done) -> NTSTATUS {
    let (s, n) = r.unwrap_or_else(|e| (e, 0));
    if s == PENDING || s.0 & IGNORE != 0 {
        return (s.0 & !IGNORE) as i32;
    }
    // SAFETY: this branch owns local completion. No subsequent IRP access.
    unsafe { dispatch::complete(irp, s, n) }
}

unsafe fn lock_control(
    v: *mut Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
    node: *mut NativeFileNode,
) -> Done {
    // SAFETY: resources are protected by a live file reference through
    // the FsRtl handoff. Clear top-level state before it can complete the IRP.
    unsafe {
        if (*node).is_directory {
            return Err(INVALID_PARAMETER);
        }
        if !resources::acquire(node, MAIN, false, true) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        if !check_io(v, device, node, irp, MAIN)? {
            return Ok((PENDING, 0));
        }
        let flags = dispatch::local_flags(irp);
        // FsRtl can consume the last IRP reference synchronously. Pin the
        // FILE_OBJECT until after its resource has been released.
        let file = (*dispatch::stack(irp)).FileObject;
        ObfReferenceObject(file.cast());
        IoSetTopLevelIrp(ptr::null_mut());
        let status = resources::process_file_lock(node, irp);
        resources::release(node, flags);
        ObfDereferenceObject(file.cast());
        Ok((Status(status? as u32 | IGNORE), 0))
    }
}

unsafe fn volume_request(v: *mut Volume, dev: PDEVICE_OBJECT, irp: PIRP, open: Open) -> Done {
    // SAFETY: device dispatch holds a volume reference and a fresh stack.
    unsafe {
        let sp = dispatch::stack(irp);
        let major = (*sp).MajorFunction;
        let f = (*sp).FileObject;
        match major {
            0 | 2 | 18 => {
                // File object addresses can be reused after close.
                (*v).metadata.invalidate();
                return Ok(open(v, dev, irp));
            }
            10 | 11 => return volinfo::handle(v, dev, irp),
            9 if f.is_null() || (*f).FsContext.is_null() => {
                return crate::flush::volume(v, dev, irp);
            }
            13 | 14 => return crate::fsctl::handle(v, dev, irp),
            // FspShutdown does not register a shutdown notification.
            16 => return Err(INVALID_DEVICE_REQUEST),
            _ => {}
        }
        if f.is_null() || (*f).FsContext.is_null() || (*f).FsContext2.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let node = (*f).FsContext.cast::<NativeFileNode>();
        if (*node.cast::<FSRTL_COMMON_FCB_HEADER>()).NodeTypeCode != 0x425a {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let desc = (*f).FsContext2.cast::<NativeDescriptor>();
        if !(*desc).references_node(node) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        match major {
            9 if (*node).is_directory => {
                // The root directory is the only directory named by one WCHAR.
                if (*node.cast::<file::OwnedFileNode>()).name.Length == 2 {
                    return crate::flush::volume(v, dev, irp);
                }
                Ok((SUCCESS, 0))
            }
            3 | 4 => {
                if major == 4 {
                    (*v).metadata.invalidate();
                }
                transfer(v, dev, irp, false)
            }
            5..=9 | 20 | 21 => {
                let flags = volinfo::flags(&(*v).params);
                if matches!(major, 7 | 8) && flags & (1 << 8) == 0 {
                    return Err(INVALID_DEVICE_REQUEST);
                }
                if major == 5
                    && flags & (1 << 6) == 0
                    && (*sp).Parameters.QueryFile.FileInformationClass == 22
                {
                    return Err(INVALID_PARAMETER);
                }
                if matches!(major, 6 | 8 | 21) && flags & 512 != 0 {
                    return Err(Status(0xc00000a2));
                }
                metadata::handle(v, dev, irp)
            }
            12 if (*sp).MinorFunction == 2 => crate::fsctl::watch(v, irp),
            12 => directory::handle(v, dev, irp),
            17 => lock_control(v, dev, irp, node),
            _ => Err(INVALID_DEVICE_REQUEST),
        }
    }
}

unsafe fn virtual_request(v: *mut Volume, irp: PIRP) -> Done {
    // SAFETY: virtual disk retains its parent volume during this request.
    unsafe {
        let sp = dispatch::stack(irp);
        match (*sp).MajorFunction {
            0 => Ok((SUCCESS, 1)),
            2 | 18 => Ok((SUCCESS, 0)),
            14 => {
                let status = volume::virtual_ioctl(v, irp, sp);
                Ok((status, (*irp).IoStatus.Information as usize))
            }
            _ => Err(INVALID_DEVICE_REQUEST),
        }
    }
}
pub type Open = unsafe fn(*mut Volume, PDEVICE_OBJECT, PIRP) -> (Status, usize);
/// # Safety
/// Driver-owned device and live, freshly received IRP, with device lifetime
/// held until return. Open callback consumes create, cleanup and close packets.
pub unsafe fn route(device: PDEVICE_OBJECT, irp: PIRP, open: Open) -> NTSTATUS {
    // SAFETY: each extension was allocated by the device registration code.
    unsafe {
        #[cfg(feature = "trace")]
        crate::trace::packet(irp, None);
        let ext = (*device).DeviceExtension.cast::<Extension>();
        if ext.is_null() {
            return dispatch::complete(irp, INVALID_DEVICE_REQUEST, 0);
        }
        let kind = (*ext).kind;
        if kind == Kind::Mup {
            let globals = (*ext).context.cast::<driver::Globals>();
            return match devices::dispatch_mup(
                ptr::addr_of_mut!((*globals).mup),
                irp,
                file::file_device,
            ) {
                devices::MupDispatch::Forwarded(st) => st,
                devices::MupDispatch::Complete {
                    status,
                    information,
                } => dispatch::complete(irp, status, information),
            };
        }
        // Only a fresh driver dispatch reaches this point. Worker retries
        // use resume, preserving all resource tags and any request pointer.
        if !matches!((*dispatch::stack(irp)).MajorFunction, 3 | 4) {
            dispatch::slot(irp).write(ptr::null_mut());
        }
        let scope = DispatchScope::enter(irp);
        if matches!(kind, Kind::ControlDisk | Kind::ControlNetwork) {
            let result = volume::control_inner((*ext).context.cast(), device, irp);
            drop(scope);
            return finish(irp, result.map(|n| (SUCCESS, n)));
        }
        let reference = volume::reference_device(device);
        let result = if let Some(reference) = reference.as_ref() {
            let v = reference.as_ptr();
            if kind == Kind::VirtualDisk {
                virtual_request(v, irp)
            } else {
                volume_request(v, device, irp, open)
            }
        } else {
            Err(CANCELLED)
        };
        drop(scope);
        finish(irp, result)
    }
}

unsafe extern "C" fn dispatch_major(device: PDEVICE_OBJECT, irp: PIRP) -> NTSTATUS {
    // SAFETY: only installed on the devices created for this driver object.
    unsafe { route(device, irp, crate::create::dispatch_open) }
}

/// Windows x64 initialization entry point. The registry path remains owned
/// by the I/O manager. Instance selection uses the actual driver name.
/// # Safety
/// Must only be invoked by the I/O manager at PASSIVE_LEVEL during load.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn DriverEntry(object: PDRIVER_OBJECT, _path: PUNICODE_STRING) -> NTSTATUS {
    // SAFETY: WDK supplies the driver object and all callback lifetimes.
    unsafe { driver::initialize(object, Some(dispatch_major)) }.map_or_else(|s| s.0 as i32, |_| 0)
}
