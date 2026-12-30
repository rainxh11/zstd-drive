//! Buffered metadata requests on live files.
use crate::{
    dispatch, file, information, memory,
    resources::{self, FULL, NativeDescriptor, NativeFileNode},
    transport, volinfo,
    volume::Volume,
    wdk::*,
};
use core::{num::NonZeroU64, ptr, slice};
use winfsp_driver::{
    ops::{self, FileCompletion, SetInformation},
    status::*,
    wire::{self, Reply},
};

struct Metadata {
    key: crate::metacache::Key,
    epoch: u64,
    ea_list: Option<crate::ea::List>,
    rename: Option<crate::rename::Rename>,
    _rename_grant: Option<crate::fsctl::RenameGrant>,
    volume: *mut Volume,
    node: *mut NativeFileNode,
    file: PFILE_OBJECT,
    contexts: (u64, u64),
    kind: u32,
    len: usize,
    class: u32,
    version: u32,
    flush: Status,
    stat_access: u32,
    stat_lx: information::LxStat,
}

#[repr(C)]
struct StatQueryWait {
    event: KEVENT,
    status: NTSTATUS,
    information: usize,
}
#[repr(align(8))]
struct AlignedSecurity([u8; 256]);
unsafe extern "C" fn stat_query_complete(_: PDEVICE_OBJECT, irp: PIRP, context: PVOID) -> NTSTATUS {
    // SAFETY: caller's stack context remains live through completion; the
    // completion routine uniquely owns the synthetic IRP.
    unsafe {
        let wait = context.cast::<StatQueryWait>();
        (*wait).status = (*irp).IoStatus.__bindgen_anon_1.Status;
        (*wait).information = (*irp).IoStatus.Information as usize;
        IoFreeIrp(irp);
        KeSetEvent(ptr::addr_of_mut!((*wait).event), 0, 0);
        0xc0000016u32 as i32 // STATUS_MORE_PROCESSING_REQUIRED
    }
}
/// Send an internal query while the original requestor and grant are live.
unsafe fn stat_query(
    device: PDEVICE_OBJECT,
    file: PFILE_OBJECT,
    major: u8,
    output: &mut [u8],
    names: &[u8],
) -> Result<usize, (Status, usize)> {
    // SAFETY: caller retains the device/file and waits at PASSIVE_LEVEL.
    unsafe {
        if (*device).StackSize < 1 {
            return Err((INVALID_DEVICE_REQUEST, 0));
        }
        let irp = IoAllocateIrp((*device).StackSize, 0);
        if irp.is_null() {
            return Err((INSUFFICIENT_RESOURCES, 0));
        }
        let mut wait: StatQueryWait = core::mem::zeroed();
        wait.status = INTERNAL_ERROR.0 as i32;
        KeInitializeEvent(
            ptr::addr_of_mut!(wait.event),
            _EVENT_TYPE_NotificationEvent,
            0,
        );
        (*irp).RequestorMode = 0;
        (*irp).AssociatedIrp.SystemBuffer = output.as_mut_ptr().cast();
        (*irp).UserBuffer = output.as_mut_ptr().cast();
        let sp = dispatch::stack(irp).sub(1);
        (*sp).MajorFunction = major;
        (*sp).FileObject = file;
        if major == 7 {
            (*sp).Parameters.QueryEa.Length = output.len() as u32;
            (*sp).Parameters.QueryEa.EaList = names.as_ptr().cast_mut().cast();
            (*sp).Parameters.QueryEa.EaListLength = names.len() as u32;
        } else {
            (*sp).Parameters.QuerySecurity.Length = output.len() as u32;
            (*sp).Parameters.QuerySecurity.SecurityInformation = 7;
        }
        (*sp).Context = ptr::addr_of_mut!(wait).cast();
        (*sp).CompletionRoutine = Some(stat_query_complete);
        (*sp).Control = (SL_INVOKE_ON_CANCEL | SL_INVOKE_ON_SUCCESS | SL_INVOKE_ON_ERROR) as u8;
        let status = IofCallDriver(device, irp);
        if status == PENDING.0 as i32 {
            KeWaitForSingleObject(
                ptr::addr_of_mut!(wait.event).cast(),
                _KWAIT_REASON_Executive,
                0,
                0,
                ptr::null_mut(),
            );
        }
        if wait.status < 0 {
            Err((Status(wait.status as u32), wait.information))
        } else {
            Ok(wait.information)
        }
    }
}
unsafe fn stat_effective_access(device: PDEVICE_OBJECT, file: PFILE_OBJECT) -> u32 {
    const TAG: u32 = u32::from_le_bytes(*b"sFsW");
    // SAFETY: caller remains in the originating thread and retains device/file.
    unsafe {
        let mut small = AlignedSecurity([0u8; 256]);
        let mut allocated = ptr::null_mut();
        let (descriptor, size) = match stat_query(device, file, 20, &mut small.0, &[]) {
            Ok(size) if size <= small.0.len() => (small.0.as_mut_ptr(), size),
            Err((status, needed))
                if status == BUFFER_OVERFLOW
                    && needed > small.0.len()
                    && needed <= u32::MAX as usize =>
            {
                allocated = ExAllocatePool2(0x40, needed as u64, TAG).cast::<u8>();
                if allocated.is_null() {
                    return 0;
                }
                let out = slice::from_raw_parts_mut(allocated, needed);
                match stat_query(device, file, 20, out, &[]) {
                    Ok(size) if size <= needed => (allocated, size),
                    _ => {
                        ExFreePoolWithTag(allocated.cast(), TAG);
                        return 0;
                    }
                }
            }
            _ => return 0,
        };
        let bytes = slice::from_raw_parts(descriptor, size);
        if ops::validate_security_descriptor(bytes).is_err()
            || RtlValidRelativeSecurityDescriptor(descriptor.cast(), size as u32, 0) == 0
        {
            if !allocated.is_null() {
                ExFreePoolWithTag(allocated.cast(), TAG);
            }
            return 0;
        }
        let mut subject: SECURITY_SUBJECT_CONTEXT = core::mem::zeroed();
        SeCaptureSubjectContext(&mut subject);
        let mut granted = 0;
        let mut status = 0;
        let ok = SeAccessCheck(
            descriptor.cast(),
            &mut subject,
            0,
            0x02000000,
            0,
            ptr::null_mut(),
            IoGetFileObjectGenericMapping(),
            1,
            &mut granted,
            &mut status,
        );
        SeReleaseSubjectContext(&mut subject);
        if !allocated.is_null() {
            ExFreePoolWithTag(allocated.cast(), TAG);
        }
        if ok != 0 { granted } else { 0 }
    }
}
unsafe fn stat_lx_eas(
    device: PDEVICE_OBJECT,
    file: PFILE_OBJECT,
) -> Result<information::LxStat, Status> {
    let mut names = [0u8; 48];
    for (i, name) in [b"$LXUID", b"$LXGID", b"$LXMOD", b"$LXDEV"]
        .into_iter()
        .enumerate()
    {
        let offset = i * 12;
        names[offset..offset + 4]
            .copy_from_slice(&(if i == 3 { 0u32 } else { 12u32 }).to_le_bytes());
        names[offset + 4] = 6;
        names[offset + 5..offset + 11].copy_from_slice(name);
    }
    let mut output = [0u8; 128];
    // SAFETY: caller retains file/device; local buffers remain live through wait.
    let length = unsafe { stat_query(device, file, 7, &mut output, &names) }.map_err(|e| e.0)?;
    information::lx_from_eas(output.get(..length).ok_or(INTERNAL_ERROR)?)
}

fn query_prefix(params: &winfsp_driver::volume::Params, network: bool) -> &[u8] {
    if !network {
        return &[];
    }
    let raw = &params.bytes()[40..424];
    let n = raw
        .as_chunks::<2>()
        .0
        .iter()
        .position(|c| *c == [0, 0])
        .unwrap_or(raw.len() / 2);
    &raw[..n * 2]
}

unsafe fn name<'a>(node: *mut NativeFileNode, terminated: bool) -> Result<&'a [u8], Status> {
    // SAFETY: this is an owned, referenced node under the full grant.
    unsafe {
        let n = (*node.cast::<file::OwnedFileNode>()).name;
        let bytes = n.Length as usize + if terminated { 2 } else { 0 };
        if n.Buffer.is_null() || bytes > n.MaximumLength as usize {
            return Err(INTERNAL_ERROR);
        }
        Ok(slice::from_raw_parts(n.Buffer.cast(), bytes))
    }
}

fn set_info(class: u32, data: &[u8]) -> Result<SetInformation<'_>, Status> {
    let number = |start: usize| -> Result<u64, Status> {
        Ok(u64::from_le_bytes(
            *data
                .get(start..)
                .and_then(|b| b.first_chunk())
                .ok_or(INVALID_PARAMETER)?,
        ))
    };
    match class {
        4 if data.len() >= size_of::<FILE_BASIC_INFORMATION>() => Ok(SetInformation::Basic {
            creation: number(0)?,
            access: number(8)?,
            write: number(16)?,
            change: number(24)?,
            attributes: u32::from_le_bytes(
                *data
                    .get(32..)
                    .and_then(|b| b.first_chunk())
                    .ok_or(INVALID_PARAMETER)?,
            ),
        }),
        19 | 20 => {
            let n = number(0)?;
            if n > i64::MAX as u64 {
                return Err(INVALID_PARAMETER);
            }
            Ok(if class == 19 {
                SetInformation::Allocation(n)
            } else {
                SetInformation::EndOfFile(n)
            })
        }
        _ => Err(INVALID_PARAMETER),
    }
}

unsafe fn system<'a>(irp: PIRP, n: usize, output: bool) -> Result<&'a mut [u8], Status> {
    if n == 0 {
        return Ok(&mut []);
    }
    // SAFETY: the I/O manager or capture allocated the exact stack size.
    unsafe {
        let p = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
        if p.is_null() {
            return Err(INVALID_PARAMETER);
        }
        if output {
            ptr::write_bytes(p, 0, n);
        }
        Ok(slice::from_raw_parts_mut(p, n))
    }
}

/// The node resource stabilizes both its name buffer and the descriptor.
pub(crate) unsafe fn notify(
    v: *mut Volume,
    node: *mut NativeFileNode,
    mut filter: u32,
    mut action: u32,
) {
    // SAFETY: caller holds the node grant and volume rundown.
    unsafe {
        if !(*node).main_file.is_null() {
            (filter, action) = resources::stream_notification(filter, action);
        }
        if filter == 0 {
            return;
        }
        let name = ptr::addr_of_mut!((*node.cast::<file::OwnedFileNode>()).name);
        if (*name).Buffer.is_null() {
            return;
        }
        let path = slice::from_raw_parts((*name).Buffer, (*name).Length as usize / 2);
        let offset = path
            .iter()
            .rposition(|&ch| ch == 92)
            .map_or(0, |i| (i + 1) * 2);
        let _ = resources::report_change(
            (*v).notify.as_mut_ptr(),
            name,
            offset as u16,
            filter,
            action,
        );
    }
}
impl Metadata {
    unsafe fn done(&mut self, irp: PIRP, r: &Reply<'_>) -> Result<(Status, usize), Status> {
        let reply = r.response(self.kind)?;
        if self.kind == 11 {
            let status = reply.status.flush(self.flush);
            if status == SUCCESS {
                // SAFETY: the file is still held by the full grant.
                unsafe {
                    crate::entry::update_write(self.file, reply.file_info(24)?)?;
                }
            }
            return Ok((status, 0));
        }
        if !reply.status.success() {
            return Err(reply.status);
        }
        // SAFETY: the transport restores the original packet. The grant
        // and volume reference remain held throughout all output and updates.
        unsafe {
            let sp = dispatch::stack(irp);
            let params = &(*self.volume).params;
            let flags = volinfo::flags(params);
            let table = ptr::addr_of_mut!((*self.volume).files).cast();
            let desc = (*self.file).FsContext2.cast::<file::OwnedFileDescriptor>();
            if let Some(rename) = self.rename.as_mut() {
                let filter = if (*self.node).is_directory {
                    FILE_NOTIFY_CHANGE_DIR_NAME
                } else {
                    FILE_NOTIFY_CHANGE_FILE_NAME
                };
                notify(self.volume, self.node, filter, FILE_ACTION_RENAMED_OLD_NAME);
                rename.commit(table, self.node.cast())?;
                notify(self.volume, self.node, filter, FILE_ACTION_RENAMED_NEW_NAME);
                return Ok((SUCCESS, 0));
            }
            let geometry = volinfo::geometry(params);
            let unit = geometry.sector_size as u64 * geometry.sectors_per_allocation_unit as u64;
            let output = matches!(
                self.kind,
                ops::QUERY_INFORMATION | ops::QUERY_STREAM | ops::QUERY_EA | ops::QUERY_SECURITY
            );
            let out = if output {
                system(irp, self.len, true)?
            } else {
                &mut []
            };
            match self.kind {
                ops::SET_INFORMATION if matches!(self.class, 13 | 64) => {
                    let flags =
                        information::disposition(self.class, system(irp, self.len, false)?)?;
                    let delete = flags & 1 != 0;
                    resources::with_referenced_state(table, self.node, |s| {
                        s.delete_pending = delete
                    })
                    .ok_or(INTERNAL_ERROR)?;
                    (*self.file).DeletePending = delete as u8;
                    if !delete || flags & 2 != 0 {
                        (*desc).posix_delete = delete;
                    }
                    if delete && (*self.node).is_directory {
                        let _ = resources::notify_delete_pending(
                            (*self.volume).notify.as_mut_ptr(),
                            self.node,
                        );
                    }
                    resources::invalidate_fast_info(self.node);
                    Ok((SUCCESS, 0))
                }
                ops::QUERY_INFORMATION | ops::SET_INFORMATION => {
                    let operation = if self.kind == ops::QUERY_INFORMATION {
                        FileCompletion::Query {
                            version: self.version,
                        }
                    } else {
                        match self.class {
                            4 => FileCompletion::SetBasic,
                            19 => FileCompletion::SetAllocation,
                            20 => FileCompletion::SetEndOfFile,
                            _ => return Err(INVALID_PARAMETER),
                        }
                    };
                    let (effect, sizes) = file::complete_native_metadata(
                        table,
                        self.node,
                        self.file,
                        &reply,
                        operation,
                        unit,
                        volinfo::file_expiration(params),
                        (*self.node).main_file.is_null(),
                        flags & 256 != 0,
                    )?;
                    if let Some(file::NativeSizeUpdate::CacheRecoveryRequired(s)) = sizes {
                        (*self.node).fast_cache_ready = false;
                        CcUninitializeCacheMap(self.file, ptr::null_mut(), ptr::null_mut());
                        return Err(s);
                    }
                    if effect.file_modified {
                        (*self.file).Flags |= FO_FILE_MODIFIED;
                    }
                    if self.kind == ops::SET_INFORMATION {
                        let mut filter = FILE_NOTIFY_CHANGE_SIZE;
                        if self.class == 4
                            && let SetInformation::Basic {
                                attributes,
                                creation,
                                access,
                                write,
                                change,
                            } = information::normalize_set(
                                set_info(self.class, system(irp, self.len, false)?)?,
                                (*self.node).is_directory,
                            )?
                        {
                            if !(*self.node).is_directory {
                                if reply.file_info(24)?.attributes & FILE_ATTRIBUTE_TEMPORARY != 0 {
                                    (*self.file).Flags |= FO_TEMPORARY_FILE;
                                } else {
                                    (*self.file).Flags &= !FO_TEMPORARY_FILE;
                                }
                            }
                            (*desc).did_set_attributes |= attributes != u32::MAX;
                            (*desc).did_set_access_time |= access != 0;
                            (*desc).did_set_write_time |= write != 0;
                            (*desc).did_set_change_time |= change != 0;
                            (*desc).did_set_metadata = true;
                            filter = 0;
                            if attributes != u32::MAX {
                                filter |= FILE_NOTIFY_CHANGE_ATTRIBUTES;
                            }
                            if access != 0 {
                                filter |= FILE_NOTIFY_CHANGE_LAST_ACCESS;
                            }
                            if write != 0 {
                                filter |= FILE_NOTIFY_CHANGE_LAST_WRITE;
                            }
                            if creation != 0 {
                                filter |= FILE_NOTIFY_CHANGE_CREATION;
                            }
                        }
                        notify(self.volume, self.node, filter, FILE_ACTION_MODIFIED);
                        resources::invalidate_fast_info(self.node);
                        return Ok((SUCCESS, 0));
                    }
                    let info = reply.file_info(24)?;
                    let pending =
                        resources::with_referenced_state(table, self.node, |s| s.delete_pending)
                            .ok_or(INTERNAL_ERROR)?;
                    let state = ops::FileState {
                        index_number: info.index_number,
                        delete_pending: pending,
                        directory: (*self.node).is_directory,
                        position: (*self.file).CurrentByteOffset.QuadPart as u64,
                        extended_attributes: flags & 256 != 0,
                    };
                    if self.class == 18 {
                        return information::all(
                            &info,
                            state,
                            query_prefix(params, (*self.volume).network),
                            name(self.node, false)?,
                            out,
                        );
                    }
                    let status = file::query_file(irp, sp, out, &info, state);
                    if status == SUCCESS && matches!(self.class, 68 | 70) {
                        information::finish_stat(self.class, out, self.stat_access, self.stat_lx)?;
                    }
                    Ok((status, (*irp).IoStatus.Information as usize))
                }
                ops::QUERY_STREAM => {
                    let effect = ops::copy_streams(reply.payload(24)?, out)?;
                    Ok((effect.status, effect.written))
                }
                ops::QUERY_SECURITY => {
                    let status = file::query_security(irp, sp, out, reply.payload(24)?);
                    Ok((status, (*irp).IoStatus.Information as usize))
                }
                ops::QUERY_EA => {
                    if let Some(list) = &self.ea_list {
                        return list.query(
                            reply.payload(24)?,
                            out,
                            (*sp).Flags & SL_RETURN_SINGLE_ENTRY as u8 != 0,
                            flags & (1 << 25) != 0,
                        );
                    }
                    let cursor =
                        &mut (*(*self.file).FsContext2.cast::<file::OwnedFileDescriptor>())
                            .directory;
                    let index = (*sp).Flags & SL_INDEX_SPECIFIED as u8 != 0;
                    let generation = (*self.node).ea_generation;
                    let start = cursor.ea.start(
                        index.then(|| (*sp).Parameters.QueryEa.EaIndex),
                        (*sp).Flags & SL_RESTART_SCAN as u8 != 0,
                        generation,
                    )?;
                    let single = (*sp).Flags & SL_RETURN_SINGLE_ENTRY as u8 != 0;
                    let (effect, next) =
                        ops::copy_ea_index(reply.payload(24)?, out, start, index, single, |c| {
                            if flags & (1 << 25) != 0 {
                                c
                            } else {
                                RtlUpperChar(c as i8) as u8
                            }
                        })?;
                    cursor.ea.advance(effect.status, next, generation);
                    Ok((effect.status, effect.written))
                }
                ops::SET_EA | ops::SET_SECURITY => {
                    let filter = if self.kind == ops::SET_SECURITY {
                        let security_node = if (*self.node).main_file.is_null() {
                            self.node
                        } else {
                            (*self.node).main_file
                        };
                        crate::fastopen::invalidate_security(security_node);
                        if flags & (1 << 24) != 0
                            && let Some(data) = reply.set_security_descriptor()?
                        {
                            let _ = crate::fastopen::set_security(
                                security_node,
                                data,
                                volinfo::security_expiration(params),
                            );
                        }
                        FILE_NOTIFY_CHANGE_SECURITY
                    } else {
                        (*self.node).ea_generation = (*self.node).ea_generation.wrapping_add(1);
                        FILE_NOTIFY_CHANGE_EA
                    };
                    notify(self.volume, self.node, filter, FILE_ACTION_MODIFIED);
                    (*desc).did_set_metadata = true;
                    (*desc).did_set_security |= self.kind == ops::SET_SECURITY;
                    resources::invalidate_fast_info(self.node);
                    resources::with_referenced_state(table, self.node, |s| s.invalidate_info());
                    Ok((SUCCESS, 0))
                }
                _ => Err(INVALID_DEVICE_REQUEST),
            }
        }
    }
}
// SAFETY: the exclusive grant protects the descriptor and file, the
// transport holds volume rundown, and I/O buffers are captured before post.
unsafe impl transport::Operation for Metadata {
    unsafe fn encode(
        &mut self,
        irp: PIRP,
        hint: NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        // SAFETY: only the stack member selected at submission is read.
        unsafe {
            let sp = dispatch::stack(irp);
            let packet = match self.kind {
                ops::SET_INFORMATION if matches!(self.class, 10 | 65) => {
                    let op = self.rename.as_mut().ok_or(INTERNAL_ERROR)?.operation()?;
                    file::prepare_set_information(
                        irp,
                        sp,
                        out,
                        hint,
                        self.contexts,
                        Some(name(self.node, true)?),
                        op,
                    )?
                }
                ops::SET_INFORMATION if matches!(self.class, 13 | 64) => {
                    let flags = information::effective_disposition(information::disposition(
                        self.class,
                        system(irp, self.len, false)?,
                    )?);
                    let op = if self.class == 13 {
                        SetInformation::Disposition(flags != 0)
                    } else {
                        SetInformation::DispositionEx(flags)
                    };
                    file::prepare_set_information(
                        irp,
                        sp,
                        out,
                        hint,
                        self.contexts,
                        Some(name(self.node, true)?),
                        op,
                    )?
                }
                ops::SET_INFORMATION => file::prepare_set_information(
                    irp,
                    sp,
                    out,
                    hint,
                    self.contexts,
                    None,
                    information::normalize_set(
                        set_info(self.class, system(irp, self.len, false)?)?,
                        (*self.node).is_directory,
                    )?,
                )?,
                ops::SET_EA => file::prepare_set_ea_or_security(
                    irp,
                    sp,
                    out,
                    hint,
                    self.contexts,
                    system(irp, self.len, false)?,
                )?,
                ops::SET_SECURITY => {
                    let sd = (*sp).Parameters.SetSecurity.SecurityDescriptor;
                    if sd.is_null() {
                        return Err(INVALID_PARAMETER);
                    }
                    // Security descriptors supplied by the I/O manager are
                    // captured and valid through completion of this IRP.
                    if (*sd.cast::<_SECURITY_DESCRIPTOR>()).Control & 0x8000 != 0 {
                        let size = RtlLengthSecurityDescriptor(sd) as usize;
                        let input = slice::from_raw_parts(sd.cast(), size);
                        file::prepare_set_ea_or_security(irp, sp, out, hint, self.contexts, input)?
                    } else {
                        let mut n = 0;
                        RtlAbsoluteToSelfRelativeSD(sd, ptr::null_mut(), &mut n);
                        if n == 0 || n as usize > wire::REQUEST_MAX - wire::REQUEST {
                            return Err(INVALID_PARAMETER);
                        }
                        let tag = u32::from_le_bytes(*b"FspS");
                        let tmp = ExAllocatePool2(0x40, n as u64, tag);
                        if tmp.is_null() {
                            return Err(INSUFFICIENT_RESOURCES);
                        }
                        let status = RtlAbsoluteToSelfRelativeSD(sd, tmp, &mut n);
                        let result = if status < 0 {
                            Err(Status(status as u32))
                        } else {
                            file::prepare_set_ea_or_security(
                                irp,
                                sp,
                                out,
                                hint,
                                self.contexts,
                                slice::from_raw_parts(tmp.cast(), n as usize),
                            )
                        };
                        ExFreePoolWithTag(tmp, tag);
                        result?
                    }
                }
                11 => {
                    let req = wire::Request::flush(hint, Some(self.contexts));
                    out.get_mut(..wire::REQUEST)
                        .ok_or(BUFFER_TOO_SMALL)?
                        .copy_from_slice(&req.0);
                    return Ok(wire::REQUEST);
                }
                _ => file::prepare_query(irp, sp, out, hint, self.contexts)?,
            };
            Ok(packet.len())
        }
    }
    unsafe fn finish(&mut self, irp: PIRP, result: Result<&Reply<'_>, Status>) -> (Status, usize) {
        // SAFETY: every handoff acquired the grant and uses the same owner token.
        unsafe {
            let result = result.and_then(|r| {
                let done = self.done(irp, r)?;
                let cache = &(*self.volume).metadata;
                if matches!(
                    self.kind,
                    ops::SET_EA | ops::SET_INFORMATION | ops::SET_SECURITY
                ) {
                    cache.invalidate();
                } else if done.0 == SUCCESS {
                    cache.remember(self.key, self.epoch, &(*self.volume).params, r);
                }
                Ok(done)
            });
            resources::release_owner(self.node, FULL, irp.cast());
            result.unwrap_or_else(|s| (s, 0))
        }
    }
}
/// # Safety
/// At PASSIVE_LEVEL on a validated file packet and live volume, after
/// oplock and access checks. User buffers must still be in caller context.
pub unsafe fn handle(
    volume: *mut Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
) -> Result<(Status, usize), Status> {
    // SAFETY: this is the first pass on the requestor thread.
    unsafe { handle_inner(volume, device, irp, None) }
}

const RETRY_TAG: u32 = u32::from_le_bytes(*b"FspY");
struct Retry {
    volume: *mut Volume,
    prior: crate::rename::Rename,
}
unsafe fn take_retry(context: PVOID) -> Retry {
    // SAFETY: the successful begin transfers ownership to its callback.
    unsafe {
        let saved = context.cast::<Retry>().read();
        ExFreePoolWithTag(context, RETRY_TAG);
        saved
    }
}
unsafe extern "C" fn retry_rename(
    device: PDEVICE_OBJECT,
    irp: PIRP,
    context: PVOID,
    status: NTSTATUS,
) {
    // SAFETY: the oplock worker pins the original volume and packet. The
    // captured subject is moved into the new request before encoding.
    unsafe {
        dispatch::slot(irp).write(ptr::null_mut());
        let scope = dispatch::DispatchScope::resume(irp);
        let retry = take_retry(context);
        let result = if status < 0 {
            Err(Status(status as u32))
        } else if (*irp).Cancel != 0 {
            Err(CANCELLED)
        } else {
            handle_inner(retry.volume, device, irp, Some(retry.prior))
        };
        drop(scope);
        let (s, n) = result.unwrap_or_else(|e| (e, 0));
        if s != PENDING {
            dispatch::complete(irp, s, n);
        }
    }
}
unsafe extern "C" fn retry_disposition(
    device: PDEVICE_OBJECT,
    irp: PIRP,
    context: PVOID,
    status: NTSTATUS,
) {
    // SAFETY: the oplock worker retains the volume and uniquely owns the IRP;
    // prepost released the original resource grant before this callback.
    unsafe {
        let scope = dispatch::DispatchScope::resume(irp);
        let result = if status < 0 {
            Err(Status(status as u32))
        } else if (*irp).Cancel != 0 {
            Err(CANCELLED)
        } else {
            handle_inner(context.cast(), device, irp, None)
        };
        drop(scope);
        let (s, n) = result.unwrap_or_else(|e| (e, 0));
        if s != PENDING {
            dispatch::complete(irp, s, n);
        }
    }
}
unsafe fn handle_inner(
    volume: *mut Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
    mut previous: Option<crate::rename::Rename>,
) -> Result<(Status, usize), Status> {
    // SAFETY: stack union discriminated before use, file and descriptor
    // belong to the volume, with exclusive IRP and volume rundown held.
    unsafe {
        let sp = dispatch::stack(irp);
        let file = (*sp).FileObject;
        let node = (*file).FsContext.cast::<NativeFileNode>();
        let desc = (*file).FsContext2.cast::<NativeDescriptor>();
        if node.is_null() || desc.is_null() || !(*desc).references_node(node) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let mut ea_list = None;
        let (kind, len, class) = match (*sp).MajorFunction {
            5 => {
                let p = (*sp).Parameters.QueryFile;
                let c = p.FileInformationClass as u32;
                (
                    if c == 22 {
                        ops::QUERY_STREAM
                    } else {
                        ops::QUERY_INFORMATION
                    },
                    p.Length,
                    c,
                )
            }
            6 => {
                let p = (*sp).Parameters.SetFile;
                (
                    ops::SET_INFORMATION,
                    p.Length,
                    p.FileInformationClass as u32,
                )
            }
            7 => {
                let p = (*sp).Parameters.QueryEa;
                if !p.EaList.is_null() {
                    ea_list = Some(crate::ea::List::capture(
                        p.EaList,
                        p.EaListLength,
                        (*irp).RequestorMode != 0,
                    )?);
                }
                memory::capture(irp, p.Length, false)?;
                (ops::QUERY_EA, p.Length, 0)
            }
            8 => {
                let len = (*sp).Parameters.SetEa.Length;
                memory::capture(irp, len, true)?;
                if let Err(failure) = crate::ea::validate(system(irp, len as usize, false)?) {
                    return Ok(failure);
                }
                (ops::SET_EA, len, 0)
            }
            9 => (11, 0, 0),
            20 => {
                let len = (*sp).Parameters.QuerySecurity.Length;
                memory::capture(irp, len, false)?;
                (ops::QUERY_SECURITY, len, 0)
            }
            21 => (ops::SET_SECURITY, 0, 0),
            _ => return Err(INVALID_DEVICE_REQUEST),
        };
        let mut rename_grant = if kind == ops::SET_INFORMATION && matches!(class, 10 | 65) {
            Some(crate::fsctl::RenameGrant::acquire(volume, irp, true)?)
        } else {
            None
        };
        let mut stat_access = 0;
        let mut stat_lx = information::LxStat::default();
        if kind == ops::QUERY_INFORMATION && matches!(class, 68 | 70) {
            let required = if class == 68 { 72 } else { 96 };
            if volinfo::flags(&(*volume).params) & (1 << 26) == 0 {
                return Err(INVALID_PARAMETER);
            }
            if (len as usize) < required {
                return Err(BUFFER_TOO_SMALL);
            }
            stat_access = stat_effective_access(device, file);
            if class == 70 && volinfo::flags(&(*volume).params) & (1 << 8) != 0 {
                stat_lx = stat_lx_eas(device, file)?;
            }
        }
        if !resources::acquire(node, FULL, true, true) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        if kind == ops::QUERY_INFORMATION && matches!(class, 9 | 48) {
            let result = (|| {
                information::file_name(
                    query_prefix(&(*volume).params, (*volume).network),
                    name(node, false)?,
                    system(irp, len as usize, true)?,
                )
            })();
            resources::release(node, FULL);
            return result;
        }
        if kind == ops::SET_INFORMATION && class == 14 {
            let alignment = ((*file).Flags & FO_NO_INTERMEDIATE_BUFFERING != 0)
                .then(|| volinfo::geometry(&(*volume).params).sector_size);
            let result = system(irp, len as usize, false)
                .and_then(|b| information::position(b, alignment))
                .map(|n| {
                    (*file).CurrentByteOffset.QuadPart = n;
                    (SUCCESS, 0)
                });
            resources::release(node, FULL);
            return result;
        }
        if kind == ops::SET_INFORMATION && matches!(class, 13 | 64) {
            let owned = node.cast::<file::OwnedFileNode>();
            let validation = system(irp, len as usize, false).and_then(|data| {
                information::validate_disposition(
                    class,
                    data,
                    volinfo::flags(&(*volume).params) & (1 << 29) != 0,
                    (*owned).name.Length == 2,
                    (*owned).posix_deleted,
                )
            });
            let flags = match validation {
                Ok(flags) => flags,
                Err(s) => {
                    resources::release(node, FULL);
                    return Err(s);
                }
            };
            if flags & 1 != 0 {
                match resources::check_oplock_async(
                    volume,
                    device,
                    node,
                    irp,
                    FULL,
                    ptr::null_mut(),
                    0,
                    volume.cast(),
                    retry_disposition,
                ) {
                    Ok(resources::AsyncOplockResult::Pending) => return Ok((PENDING, 0)),
                    Ok(resources::AsyncOplockResult::Ready(s)) if s >= 0 => {}
                    result => {
                        resources::release(node, FULL);
                        return Err(match result {
                            Ok(resources::AsyncOplockResult::Ready(s)) => Status(s as u32),
                            Err(s) => s,
                            _ => INTERNAL_ERROR,
                        });
                    }
                }
            }
        }
        if kind == ops::SET_INFORMATION && matches!(class, 13 | 64 | 19 | 20) {
            let checked = (|| {
                let data = system(irp, len as usize, false)?;
                let sections = (*file).SectionObjectPointer;
                if sections.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                if matches!(class, 19 | 20) {
                    let mut size = LARGE_INTEGER {
                        QuadPart: match set_info(class, data)? {
                            SetInformation::Allocation(n) | SetInformation::EndOfFile(n) => {
                                n as i64
                            }
                            _ => return Err(INVALID_PARAMETER),
                        },
                    };
                    let common = node.cast::<FSRTL_COMMON_FCB_HEADER>();
                    if size.QuadPart < (*common).FileSize.QuadPart
                        && MmCanFileBeTruncated(sections, &mut size) == 0
                    {
                        return Err(Status(0xc0000243));
                    }
                } else {
                    let flags = information::disposition(class, data)?;
                    if flags & 1 != 0
                        && MmFlushImageSection(sections, _MMFLUSH_TYPE_MmFlushForDelete) == 0
                    {
                        return Err(Status(0xc0000121));
                    }
                }
                Ok(())
            })();
            if let Err(s) = checked {
                resources::release(node, FULL);
                return Err(s);
            }
        }
        let table = ptr::addr_of_mut!((*volume).files).cast();
        if kind == ops::SET_INFORMATION
            && matches!(class, 13 | 64)
            && !(*node).is_directory
            && volinfo::flags(&(*volume).params) & (1 << 30) != 0
        {
            let decision = (|| {
                let flags = information::effective_disposition(information::disposition(
                    class,
                    system(irp, len as usize, false)?,
                )?);
                let mut counter = 0;
                let now = KeQueryInterruptTimePrecise(&mut counter);
                let shortcut = resources::with_referenced_state(table, node, |state| {
                    let attrs = (state.info_expires != 0 && now < state.info_expires)
                        .then_some(state.info.attributes);
                    let decision = information::disposition_shortcut(flags, attrs)?;
                    if decision.is_ok() {
                        state.delete_pending = flags & 1 != 0;
                    }
                    Some(decision)
                })
                .ok_or(INTERNAL_ERROR)?;
                Ok::<_, Status>((flags, shortcut))
            })();
            let (flags, shortcut) = match decision {
                Ok(value) => value,
                Err(s) => {
                    resources::release(node, FULL);
                    return Err(s);
                }
            };
            if let Some(result) = shortcut {
                if result.is_ok() {
                    let delete = flags & 1 != 0;
                    (*file).DeletePending = delete as u8;
                    let desc = desc.cast::<file::OwnedFileDescriptor>();
                    if !delete || flags & 2 != 0 {
                        (*desc).posix_delete = delete;
                    }
                    resources::invalidate_fast_info(node);
                }
                resources::release(node, FULL);
                return result.map(|()| (SUCCESS, 0));
            }
        }
        let rename = if kind == ops::SET_INFORMATION && matches!(class, 10 | 65) {
            let b = (*volume).params.bytes();
            let max = u16::from_le_bytes([b[6], b[7]]) as usize;
            loop {
                let captured = system(irp, len as usize, false).and_then(|data| {
                    let mut r = crate::rename::Rename::capture_for_oplock(
                        irp,
                        node.cast(),
                        data,
                        class == 65,
                        max,
                    )?;
                    if let Some(mut prior) = previous.take() {
                        r.preserve_requester(&mut prior);
                    }
                    let oplock = r.find_oplock()?;
                    if oplock.is_none() {
                        r.prepare()?;
                    }
                    Ok((r, oplock))
                });
                let (r, oplock) = match captured {
                    Ok(pair) => pair,
                    Err(s) => {
                        resources::release(node, FULL);
                        return Err(s);
                    }
                };
                let Some(oplock) = oplock else {
                    break Some(r);
                };
                resources::release(node, FULL);
                drop(rename_grant.take());
                let p = ExAllocatePool2(0x40, size_of::<Retry>() as u64, RETRY_TAG).cast::<Retry>();
                if p.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                p.write(Retry { volume, prior: r });
                let check = oplock.begin(volume, device, irp, p.cast(), retry_rename);
                if let Ok(resources::AsyncOplockResult::Pending) = check {
                    return Ok((PENDING, 0));
                }
                previous = Some(take_retry(p.cast()).prior);
                if let resources::AsyncOplockResult::Ready(s) = check?
                    && s < 0
                {
                    return Err(Status(s as u32));
                }
                if (*irp).Cancel != 0 {
                    return Err(CANCELLED);
                }
                rename_grant = Some(crate::fsctl::RenameGrant::acquire(volume, irp, true)?);
                if !resources::acquire(node, FULL, true, true) {
                    return Err(INSUFFICIENT_RESOURCES);
                }
            }
        } else {
            None
        };
        let version = resources::with_referenced_state(table, node, |s| s.info_change).unwrap_or(0);
        let mut flush = SUCCESS;
        if kind == 11 && !(*file).SectionObjectPointer.is_null() {
            let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
            flush = match crate::seh::guarded::CcFlushCache(
                (*file).SectionObjectPointer,
                ptr::null_mut(),
                0,
                &mut io,
            ) {
                Ok(()) => Status(io.__bindgen_anon_1.Status as u32),
                Err(s) => s,
            };
        }
        if !flush.success() {
            resources::release(node, FULL);
            return Err(flush);
        }
        let key = crate::metacache::Key {
            file: file.addr(),
            kind,
            mask: if kind == ops::QUERY_SECURITY {
                (*sp).Parameters.QuerySecurity.SecurityInformation
            } else {
                0
            },
        };
        let cache = &(*volume).metadata;
        let mut request = Metadata {
            key,
            epoch: cache.epoch(),
            ea_list,
            _rename_grant: rename_grant,
            rename,
            volume,
            node,
            file,
            contexts: ((*desc).user_context, (*desc).user_context2),
            kind,
            len: len as usize,
            class,
            version,
            flush,
            stat_access,
            stat_lx,
        };
        if matches!(
            kind,
            ops::QUERY_SECURITY | ops::QUERY_STREAM | ops::QUERY_EA
        ) && let Some(done) = cache.lookup(key, |reply| request.done(irp, reply))
        {
            resources::release(node, FULL);
            return done;
        }
        resources::set_owner(node, FULL, irp.cast());
        if let Err((s, _)) = transport::post(
            device,
            ptr::addr_of_mut!((*volume).queue).cast(),
            irp,
            request,
            0,
            false,
        ) {
            resources::release_owner(node, FULL, irp.cast());
            return Err(s);
        }
        Ok((PENDING, 0))
    }
}
