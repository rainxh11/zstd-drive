//! File opens, volume opens and the second overwrite transaction.
use winfsp_driver::{
    name::{Name, Names},
    status::*,
};
const INVALID_NAME: Status = Status(0xc0000033);
const MAX_SHARING_BREAKS: u8 = 64;

fn can_retry_sharing(breaks: u8, same_as_previous: bool) -> bool {
    breaks < MAX_SHARING_BREAKS && !same_as_previous
}

// A share-break retry reuses the already resolved parent directory.
fn target_parent(path: &[u16], flags: u8, resolved: bool) -> Result<Option<usize>, Status> {
    if resolved || flags & crate::wdk::SL_OPEN_TARGET_DIRECTORY as u8 == 0 {
        return Ok(None);
    }
    let last = path.iter().rposition(|&ch| ch == 92).ok_or(INVALID_NAME)?;
    Ok(Some(last.max(1)))
}

fn layout(
    path: &[u16],
    allow_streams: bool,
    max: u32,
    table: Names<'_>,
) -> Result<(usize, u16, bool, bool), Status> {
    if path.first() != Some(&92) || path.len() > i16::MAX as usize - 1 {
        return Err(INVALID_NAME);
    }
    let trailing = path.len() > 1 && path.ends_with(&[92]);
    let name = &path[..path.len() - usize::from(trailing)];
    if name.contains(&0) {
        return Err(INVALID_NAME);
    }
    // Validate the complete name before removing the optional trailing slash.
    // Otherwise a doubled trailing slash is reduced to one and accepted.
    match table.path(path, max, allow_streams).ok_or(INVALID_NAME)? {
        Name::File => Ok((name.len(), 0, trailing, false)),
        Name::Stream {
            name: stream,
            explicit_data,
        } => {
            if trailing {
                return Err(INVALID_NAME);
            }
            let base = name.iter().position(|ch| *ch == 58).ok_or(INVALID_NAME)?;
            if stream.is_empty() {
                return Ok((base, 0, false, explicit_data));
            }
            Ok((
                if explicit_data {
                    base + 1 + stream.len()
                } else {
                    name.len()
                },
                (base * 2) as u16,
                false,
                explicit_data,
            ))
        }
    }
}
fn stream_create_options(
    named: u16,
    explicit_data: bool,
    options: u32,
    flags: u8,
) -> Result<(), Status> {
    if (named != 0 || explicit_data) && options & crate::wdk::FILE_DIRECTORY_FILE != 0 {
        return Err(Status(0xc0000103));
    }
    if named != 0 && flags & crate::wdk::SL_OPEN_TARGET_DIRECTORY as u8 != 0 {
        return Err(INVALID_NAME);
    }
    Ok(())
}
fn access(mask: u32) -> u8 {
    u8::from(mask & 0x21 != 0)
        | (u8::from(mask & 6 != 0) << 1)
        | (u8::from(mask & 0x10000 != 0) << 2)
}
#[cfg(not(test))]
pub use native::dispatch_open;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::{
        dispatch,
        file::{self, CapturedToken, OwnedFileNode, PublishedNode},
        resources::{self, FULL},
        transport, volinfo,
        volume::Volume,
        wdk::*,
    };
    use core::{
        num::NonZeroU64,
        ptr::{self, NonNull},
        slice,
    };
    use winfsp_driver::{
        nodes, ops,
        statistics::Counter,
        wire::{self, Reply},
    };

    const TAG: u32 = u32::from_le_bytes(*b"FspC");
    const ATOMIC_CREATE_ECP: GUID = GUID {
        Data1: 0x4720bd83,
        Data2: 0x52ac,
        Data3: 0x4104,
        Data4: [0xa1, 0x30, 0xd1, 0xec, 0x6a, 0x8c, 0xc8, 0xe5],
    };
    #[repr(C)]
    struct AtomicCreatePrefix {
        size: u16,
        in_flags: u16,
        out_flags: u16,
        reparse_len: u16,
        reparse: PREPARSE_DATA_BUFFER,
    }
    unsafe fn mounted_vpb(
        volume: *mut Volume,
        device: PDEVICE_OBJECT,
    ) -> Result<Option<NonNull<VPB>>, Status> {
        // SAFETY: volume rundown keeps the pair alive. The VPB spin lock
        // serializes detachment, the volume lease pins detached storage.
        // The I/O manager owns the create packet's VPB reference.
        unsafe {
            let disk = (*volume).pair.assume_init_ref().virtual_disk;
            if disk.is_null() {
                return Ok(None);
            }
            let mut old = 0;
            IoAcquireVpbSpinLock(&mut old);
            let p = (*disk).Vpb;
            let mounted = !p.is_null() && (*p).DeviceObject == device;
            IoReleaseVpbSpinLock(old);
            if !mounted {
                return Err(CANCELLED);
            }
            Ok(NonNull::new(p))
        }
    }

    struct Pool {
        ptr: *mut u8,
        n: usize,
    }
    impl Pool {
        fn new(n: usize) -> Result<Self, Status> {
            if !(1..=wire::RESPONSE_MAX).contains(&n) {
                return Err(INVALID_PARAMETER);
            }
            // SAFETY: fixed tag, zeroed nonpaged allocation, freed once on Drop.
            let p = unsafe { ExAllocatePool2(0x40, n as u64, TAG) }.cast::<u8>();
            if p.is_null() {
                Err(INSUFFICIENT_RESOURCES)
            } else {
                Ok(Self { ptr: p, n })
            }
        }
        fn bytes(&self) -> &[u8] {
            // SAFETY: the allocation is initialized through n bytes.
            unsafe { slice::from_raw_parts(self.ptr, self.n) }
        }
    }
    impl Drop for Pool {
        fn drop(&mut self) {
            // SAFETY: unique pool owner with matching tag.
            unsafe {
                ExFreePoolWithTag(self.ptr.cast(), TAG);
            }
        }
    }

    unsafe fn descriptor(sd: PSECURITY_DESCRIPTOR) -> Result<Option<Pool>, Status> {
        if sd.is_null() {
            return Ok(None);
        }
        // SAFETY: access state contains a captured kernel security descriptor.
        unsafe {
            let mut n = 0;
            if (*sd.cast::<_SECURITY_DESCRIPTOR>()).Control & 0x8000 != 0 {
                n = RtlLengthSecurityDescriptor(sd);
                let p = Pool::new(n as usize)?;
                ptr::copy_nonoverlapping(sd.cast(), p.ptr, p.n);
                return Ok(Some(p));
            }
            RtlAbsoluteToSelfRelativeSD(sd, ptr::null_mut(), &mut n);
            let mut p = Pool::new(n as usize)?;
            let s = RtlAbsoluteToSelfRelativeSD(sd, p.ptr.cast(), &mut n);
            if s < 0 {
                return Err(Status(s as u32));
            }
            if n as usize > p.n {
                return Err(INTERNAL_ERROR);
            }
            p.n = n as usize;
            Ok(Some(p))
        }
    }
    unsafe fn path(f: PFILE_OBJECT, v: *mut Volume) -> Result<(Pool, u16, bool, bool), Status> {
        // SAFETY: I/O manager pins the related file and captured name.
        unsafe {
            let name = (*f).FileName;
            if name.Length > name.MaximumLength
                || name.Length & 1 != 0
                || name.Length != 0 && name.Buffer.is_null()
            {
                return Err(INVALID_NAME);
            }
            let mut suffix = if name.Length == 0 {
                &[][..]
            } else {
                slice::from_raw_parts(name.Buffer, name.Length as usize / 2)
            };
            let related = (*f).RelatedFileObject;
            let mut parent = ptr::null_mut();
            let mut parent_len = 0;
            let mut grant = ptr::null_mut();
            if related.is_null() {
                if suffix.starts_with(&[92, 92]) {
                    suffix = &suffix[1..];
                }
                if (*v).network {
                    let params = (*v).params.bytes();
                    let prefix = ptr::addr_of!(params[40]).cast::<u16>();
                    let n = slice::from_raw_parts(prefix, 192)
                        .iter()
                        .position(|w| *w == 0)
                        .ok_or(INVALID_NAME)?;
                    if suffix.len() < n
                        || RtlCompareUnicodeStrings(suffix.as_ptr(), n as u64, prefix, n as u64, 1)
                            != 0
                    {
                        return Err(INVALID_NAME);
                    }
                    suffix = &suffix[n..];
                    if suffix.is_empty() {
                        suffix = &[92];
                    }
                }
            } else {
                let owner = (*related).FsContext.cast::<OwnedFileNode>();
                if owner.is_null()
                    || (*owner.cast::<FSRTL_COMMON_FCB_HEADER>()).NodeTypeCode != 0x425a
                    || (*owner.cast::<FSRTL_COMMON_FCB_HEADER>()).NodeByteSize
                        != size_of::<OwnedFileNode>() as i16
                {
                    return Err(Status(0xc000003a));
                }
                if suffix.starts_with(&[92]) {
                    return Err(INVALID_PARAMETER);
                }
                if !(*owner).native.is_directory && !suffix.is_empty() && !suffix.starts_with(&[58])
                {
                    return Err(Status(0xc0000103));
                }
                grant = ptr::addr_of_mut!((*(*owner).native.nonpaged).main);
                if ExAcquireResourceSharedLite(grant, 1) == 0 {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                parent = (*owner).name.Buffer;
                parent_len = (*owner).name.Length as usize / 2;
            }
            let slash = parent_len > 0
                && !suffix.is_empty()
                && !suffix.starts_with(&[58])
                && *parent.add(parent_len - 1) != 92;
            let len = parent_len + usize::from(slash) + suffix.len();
            let allocation = Pool::new((len + 1) * 2);
            if let Ok(p) = &allocation {
                let out = p.ptr.cast::<u16>();
                if parent_len != 0 {
                    ptr::copy_nonoverlapping(parent, out, parent_len);
                }
                if slash {
                    out.add(parent_len).write(92);
                }
                ptr::copy_nonoverlapping(
                    suffix.as_ptr(),
                    out.add(len - suffix.len()),
                    suffix.len(),
                );
            }
            if !grant.is_null() {
                ExReleaseResourceLite(grant);
            }
            let mut p = allocation?;
            let b = (*v).params.bytes();
            let max = u16::from_le_bytes([b[6], b[7]]) as u32;
            let table = Names(&*(*FsRtlLegalAnsiCharacterArray).cast::<[u8; 128]>());
            let (end, stream, trailing, explicit_data) = layout(
                slice::from_raw_parts(p.ptr.cast(), len),
                volinfo::flags(&(*v).params) & 64 != 0,
                max,
                table,
            )?;
            p.n = (end + 1) * 2;
            p.ptr.cast::<u16>().add(end).write(0);
            Ok((p, stream, trailing, explicit_data))
        }
    }
    struct Grant {
        owner: NonNull<OwnedFileNode>,
        descriptor: Option<NonNull<file::OwnedFileDescriptor>>,
        volume: *mut Volume,
        irp: PIRP,
        inserted: bool,
        attached: bool,
        handed: bool,
        provisional: bool,
        atomic_oplock: bool,
    }
    impl Drop for Grant {
        fn drop(&mut self) {
            // SAFETY: this grant always owns a node reference and full
            // resources until all share accounting and rollback have ended.
            unsafe {
                let owner = self.owner.as_ptr();
                let node = ptr::addr_of_mut!((*owner).native);
                let table = ptr::addr_of_mut!((*self.volume).files).cast();
                if !self.attached {
                    if self.provisional {
                        if self.atomic_oplock {
                            let _ = resources::check_oplock(
                                node,
                                self.irp,
                                4,
                                ptr::null_mut(),
                                None,
                                None,
                            );
                        }
                        let f = (*dispatch::stack(self.irp)).FileObject;
                        (*f).FsContext = ptr::null_mut();
                        (*f).FsContext2 = ptr::null_mut();
                        (*f).SectionObjectPointer = ptr::null_mut();
                        (*f).Flags &= !(FO_CACHE_SUPPORTED | FO_TEMPORARY_FILE);
                    }
                    if let Some(desc) = self.descriptor {
                        let d = desc.as_ptr();
                        if (*d).handle_initialized {
                            let h = (*d).handle.assume_init_mut();
                            if h.state() == nodes::HandleState::Open {
                                let _ = resources::cleanup_with_stream_sharing(
                                    table,
                                    node,
                                    h,
                                    false,
                                    unit(self.volume),
                                );
                            }
                            let _ = resources::with_referenced_state(table, node, |state| {
                                state.close(h, unit(self.volume))
                            });
                            (*d).handle_initialized = false;
                        }
                        let _ = file::discard_unpublished_descriptor(desc);
                    }
                    if self.inserted {
                        let _ = file::unpublish_node(table, ptr::addr_of!((*owner).name), node);
                    }
                }
                if self.handed {
                    resources::release_owner(node, FULL, self.irp.cast());
                } else {
                    resources::release(node, FULL);
                }
                if resources::dereference(node) {
                    file::free_file_node(self.owner);
                }
            }
        }
    }
    unsafe fn unit(v: *mut Volume) -> u64 {
        // SAFETY: the operation pins this volume.
        let geom = unsafe { volinfo::geometry(&(*v).params) };
        geom.sector_size as u64 * geom.sectors_per_allocation_unit as u64
    }
    unsafe fn acquire(
        v: *mut Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
        path: &[u16],
        main: Option<NonNull<OwnedFileNode>>,
    ) -> Result<Grant, Status> {
        // SAFETY: publication starts with the candidate locked and initialized.
        // On a race, switch to the reference returned by lookup.
        unsafe {
            loop {
                if (*irp).Cancel != 0 {
                    return Err(CANCELLED);
                }
                let candidate = file::allocate_file_node(v, device, path)?;
                let table = ptr::addr_of_mut!((*v).files).cast();
                if let Some(main) = main
                    && let Err(s) = file::link_named_stream(candidate, main)
                {
                    file::free_file_node(candidate);
                    return Err(s);
                }
                let node = candidate.cast::<resources::NativeFileNode>().as_ptr();
                if !resources::acquire(node, FULL, true, true) {
                    file::free_file_node(candidate);
                    return Err(INSUFFICIENT_RESOURCES);
                }
                let mut grant = Grant {
                    owner: candidate,
                    descriptor: None,
                    volume: v,
                    irp,
                    inserted: false,
                    attached: false,
                    handed: false,
                    provisional: false,
                    atomic_oplock: false,
                };
                match file::publish_candidate(
                    table,
                    ptr::addr_of!((*candidate.as_ptr()).name),
                    node,
                ) {
                    Ok(PublishedNode::Inserted) => grant.inserted = true,
                    Ok(PublishedNode::Existing(other)) => {
                        drop(grant);
                        if !resources::acquire(other.as_ptr(), FULL, true, true) {
                            if resources::dereference(other.as_ptr()) {
                                file::free_file_node(other.cast());
                            }
                            return Err(INSUFFICIENT_RESOURCES);
                        }
                        // The last close may have detached this entry after lookup
                        // but before we acquired its main resource. Retry with a
                        // new candidate while the referenced old node stays live.
                        let present =
                            resources::with_context_state(table, other.as_ptr(), |state| {
                                state.indexed
                            })
                            .unwrap_or(false);
                        if !present {
                            resources::release(other.as_ptr(), FULL);
                            if resources::dereference(other.as_ptr()) {
                                file::free_file_node(other.cast());
                            }
                            continue;
                        }
                        grant = Grant {
                            owner: other.cast(),
                            descriptor: None,
                            volume: v,
                            irp,
                            inserted: false,
                            attached: false,
                            handed: false,
                            provisional: false,
                            atomic_oplock: false,
                        };
                    }
                    Err(Status(0xc000022d)) => {
                        drop(grant);
                        continue;
                    }
                    Err(s) => return Err(s),
                }
                return Ok(grant);
            }
        }
    }

    struct Create {
        device: PDEVICE_OBJECT,
        volume: *mut Volume,
        path: Pool,
        stream: u16,
        trailing: bool,
        token: Option<CapturedToken>,
        security: Option<Pool>,
        ea: Option<Pool>,
        ea_is_reparse: bool,
        pid: u32,
        allocation: u64,
        contexts: Option<(u64, u64)>,
        grant: Option<Grant>,
        original: Option<usize>,
        waiting: PKEVENT,
        sharing_wait: bool,
        saved_reply: Option<Pool>,
        last_break: Option<resources::RenameOplock>,
        sharing_breaks: u8,
        sharing_retry: bool,
        path_final: bool,
        failure: Option<Status>,
        again: bool,
        main: Option<file::MainFileOpenResult>,
        _rename: Option<crate::fsctl::RenameGrant>,
    }
    impl Create {
        unsafe fn break_sharing_oplock(
            &mut self,
            irp: PIRP,
            reply: &Reply<'_>,
            grant: Grant,
            open: nodes::Open,
        ) -> Result<usize, Status> {
            // SAFETY: the grant protects the node and its main resource. The
            // returned oplock owns a reference independent of the grant.
            unsafe {
                let table = (*self.volume).files.as_mut_ptr();
                let node = grant.owner.cast::<resources::NativeFileNode>().as_ptr();
                let options = (*dispatch::stack(irp)).Parameters.Create.Options;
                let candidate = resources::find_create_oplock(
                    table,
                    node,
                    open,
                    options & FILE_COMPLETE_IF_OPLOCKED != 0,
                )?
                .ok_or(nodes::SHARING_VIOLATION)?;
                let repeated = self
                    .last_break
                    .as_ref()
                    .is_some_and(|last| last.same_node(&candidate));
                if !can_retry_sharing(self.sharing_breaks, repeated) {
                    return Err(nodes::SHARING_VIOLATION);
                }
                let n = reply.frame().len().next_multiple_of(8);
                let saved = Pool::new(n)?;
                ptr::copy_nonoverlapping(reply.frame().as_ptr(), saved.ptr, reply.frame().len());
                self.saved_reply = Some(saved);
                self.sharing_breaks += 1;
                // The oplock holder must be able to clean up while we wait.
                drop(grant);
                let event =
                    ExAllocatePool2(0x40, size_of::<ResumeGate>() as u64, TAG).cast::<KEVENT>();
                if event.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                KeInitializeEvent(event, _EVENT_TYPE_NotificationEvent, 0);
                (*event.cast::<ResumeGate>()).header =
                    dispatch::slot(irp).read().map_addr(|v| v & !15);
                let result = candidate.begin_create(
                    self.volume,
                    self.device,
                    irp,
                    event.cast(),
                    resume_open,
                );
                self.last_break = Some(candidate);
                match result {
                    Ok(resources::AsyncOplockResult::Pending) => {
                        self.sharing_wait = true;
                        self.waiting = event;
                        Ok(0)
                    }
                    other => {
                        ExFreePoolWithTag(event.cast(), TAG);
                        match other {
                            Ok(resources::AsyncOplockResult::Ready(0)) => {
                                if (*irp).Cancel != 0 {
                                    return Err(CANCELLED);
                                }
                                self.saved_reply = None;
                                self.sharing_retry = true;
                                Ok(0)
                            }
                            _ => Err(nodes::SHARING_VIOLATION),
                        }
                    }
                }
            }
        }

        unsafe fn prepare(
            &mut self,
            irp: PIRP,
            hint: NonZeroU64,
            out: &mut [u8],
        ) -> Result<usize, Status> {
            // SAFETY: dispatcher holds the original IRP and its security context.
            unsafe {
                let sp = dispatch::stack(irp);
                let options = (*sp).Parameters.Create;
                if let Some((node, handle)) = self.contexts {
                    if self.failure.is_some() {
                        let close = wire::Request::close(hint, node, handle);
                        out.get_mut(..wire::REQUEST)
                            .ok_or(BUFFER_TOO_SMALL)?
                            .copy_from_slice(&close.0);
                        return Ok(wire::REQUEST);
                    }
                    let mut req = ops::RequestBuilder::new(out, ops::OVERWRITE, hint)?;
                    let owner = self.grant.as_ref().ok_or(INTERNAL_ERROR)?.owner.as_ptr();
                    let attrs = (options.FileAttributes as u32
                        & !(FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_DIRECTORY))
                        | if (*owner).native.is_directory {
                            FILE_ATTRIBUTE_DIRECTORY
                        } else {
                            0
                        };
                    req.contexts(node, handle).overwrite(
                        attrs,
                        self.allocation,
                        options.Options >> 24 == 0,
                        self.ea.as_ref().map_or(&[], Pool::bytes),
                    )?;
                    return Ok(req.finish().len());
                }
                let access = (*options.SecurityContext).AccessState;
                let token = CapturedToken::from_subject(
                    ptr::addr_of_mut!((*access).SubjectSecurityContext),
                    self.pid,
                )?;
                let granted = (*access).PreviouslyGrantedAccess;
                let desired = (*access).RemainingDesiredAccess;
                let mode =
                    (*irp).RequestorMode != 0 || (*sp).Flags & SL_FORCE_ACCESS_CHECK as u8 != 0;
                let mut flags = u32::from(mode) | (((*access).Flags & 7) << 1);
                if (*sp).Flags & SL_OPEN_TARGET_DIRECTORY as u8 != 0 {
                    flags |= 16;
                }
                if volinfo::flags(&(*self.volume).params) & 1 != 0 {
                    flags |= 32;
                }
                if self.trailing {
                    flags |= 64;
                }
                if self.stream == 0 && volinfo::flags(&(*self.volume).params) & (1 << 24) != 0 {
                    flags |= 128;
                }
                if self.ea_is_reparse {
                    flags |= 256;
                }
                let details = file::CreateDetails {
                    name: self.path.bytes(),
                    allocation_size: self.allocation,
                    access_token: token.wire(),
                    desired_access: desired,
                    granted_access: granted,
                    flags,
                    named_stream: self.stream,
                    security_descriptor: self.security.as_ref().map_or(&[], Pool::bytes),
                    extra: self.ea.as_ref().map_or(&[], Pool::bytes),
                };
                let n = file::prepare_create(irp, sp, out, hint, details)?.len();
                self.token = Some(token);
                Ok(n)
            }
        }
        unsafe fn attach(
            &mut self,
            irp: PIRP,
            opened: &ops::Opened<'_>,
            information: usize,
        ) -> Result<usize, Status> {
            let g = self.grant.as_mut().ok_or(INTERNAL_ERROR)?;
            let owner = g.owner.as_ptr();
            let desc = g.descriptor.ok_or(INTERNAL_ERROR)?;
            // SAFETY: the node and descriptor move to FILE_OBJECT ownership
            // only after all metadata and share checks have succeeded.
            unsafe {
                let node = ptr::addr_of_mut!((*owner).native);
                let params = (*self.volume).params.bytes();
                let infinite = params[32..36] == [255; 4];
                let objects = file::OpenObjects {
                    node: g.owner.cast(),
                    descriptor: desc.cast(),
                    sections: NonNull::new_unchecked(ptr::addr_of_mut!((*owner).sections)),
                    vpb: mounted_vpb(self.volume, self.device)?,
                    directory: (*node).is_directory,
                    info_timeout_infinite: infinite,
                };
                file::attach_open(irp, dispatch::stack(irp), opened, objects)?;
                if (*(*dispatch::stack(irp)).FileObject).Flags & FO_CACHE_SUPPORTED != 0
                    && !(*node).is_directory
                {
                    (*node).fast_cache_ready = true;
                }
                g.provisional = true;
                Ok(information)
            }
        }
        fn commit(&mut self) -> Result<usize, Status> {
            let info = self.original.take().ok_or(INTERNAL_ERROR)?;
            let grant = self.grant.as_mut().ok_or(INTERNAL_ERROR)?;
            // SAFETY: the descriptor and file object retain the device until
            // close. Publish only at commit so failed creates never leave a route.
            unsafe {
                if (*self.volume).network {
                    let f = (*dispatch::stack(grant.irp)).FileObject;
                    crate::routes::bind(f, self.device)?;
                }
            }
            grant.attached = true;
            // SAFETY: pinned by this transport through completion.
            unsafe {
                (*self.volume).stats.add(Counter::SuccessfulCreates, 1);
                let node = grant.owner.cast::<resources::NativeFileNode>().as_ptr();
                if info == 2 {
                    let filter = if (*node).is_directory {
                        FILE_NOTIFY_CHANGE_DIR_NAME
                    } else {
                        FILE_NOTIFY_CHANGE_FILE_NAME
                    };
                    crate::metadata::notify(self.volume, node, filter, FILE_ACTION_ADDED);
                } else if matches!(info, 0 | 3) {
                    let mut filter = FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_SIZE;
                    if self.stream == 0 && volinfo::flags(&(*self.volume).params) & 256 != 0 {
                        filter |= FILE_NOTIFY_CHANGE_EA;
                    }
                    crate::metadata::notify(self.volume, node, filter, FILE_ACTION_MODIFIED);
                }
                if matches!(info, 0 | 2 | 3) {
                    (*self.volume).metadata.invalidate();
                }
            }
            Ok(info)
        }
        unsafe fn after_oplock(&mut self, irp: PIRP) -> Result<usize, Status> {
            let g = self.grant.as_mut().ok_or(INTERNAL_ERROR)?;
            // SAFETY: full grant was retained, or reacquired after the break.
            unsafe {
                let owner = g.owner.as_ptr();
                let node = ptr::addr_of_mut!((*owner).native);
                let d = g.descriptor.ok_or(INTERNAL_ERROR)?.as_ptr();
                let options = (*dispatch::stack(irp)).Parameters.Create.Options;
                if options & FILE_OPEN_REQUIRING_OPLOCK != 0 {
                    let table = ptr::addr_of_mut!((*self.volume).files).cast();
                    let handles = resources::with_referenced_state(table, node, |s| s.handles)
                        .ok_or(INTERNAL_ERROR)?;
                    let status = resources::oplock_control(node, irp, handles)?;
                    if status != 0 {
                        return Err(Status(status as u32));
                    }
                    g.atomic_oplock = true;
                }
                let sections = ptr::addr_of_mut!((*owner).sections);
                if matches!(self.original, Some(0 | 3)) {
                    let mut zero = LARGE_INTEGER { QuadPart: 0 };
                    if MmCanFileBeTruncated(sections, &mut zero) == 0 {
                        return Err(Status(0xc0000243));
                    }
                    crate::seh::guarded::CcPurgeCacheSection(sections, ptr::null_mut(), 0, 0)?;
                    resources::set_owner(node, FULL, irp.cast());
                    g.handed = true;
                    self.again = true;
                    return Ok(0);
                }
                let deleting = options & FILE_DELETE_ON_CLOSE != 0;
                if !(*node).is_directory
                    && (deleting || (*d).granted_access & FILE_WRITE_DATA != 0)
                    && MmFlushImageSection(sections, _MMFLUSH_TYPE_MmFlushForWrite) == 0
                {
                    return Err(if deleting {
                        Status(0xc0000121)
                    } else {
                        Status(0xc0000043)
                    });
                }
                self.commit()
            }
        }
        unsafe fn resume(&mut self, irp: PIRP, status: Status) -> Result<usize, Status> {
            self.waiting = ptr::null_mut();
            let g = self.grant.as_ref().ok_or(INTERNAL_ERROR)?;
            // SAFETY: prepost relinquished both grants but retained the node,
            // descriptor and volume. Rollback also needs the exclusive grant.
            unsafe {
                let node = g.owner.cast().as_ptr();
                resources::acquire(node, FULL, true, true);
                if !status.success() {
                    return Err(status);
                }
                if (*irp).Cancel != 0 {
                    return Err(CANCELLED);
                }
                self.after_oplock(irp)
            }
        }
        unsafe fn process(&mut self, irp: PIRP, reply: &Reply<'_>) -> Result<usize, Status> {
            loop {
                self.sharing_retry = false;
                // SAFETY: caller retains the packet and reply throughout each
                // attempt; a synchronous break relinquishes the prior grant.
                let result = unsafe { self.process_once(irp, reply) };
                if !self.sharing_retry {
                    return result;
                }
            }
        }
        unsafe fn process_once(&mut self, irp: PIRP, reply: &Reply<'_>) -> Result<usize, Status> {
            // SAFETY: exclusive dequeued create, common full grant across overwrite.
            unsafe {
                let table = ptr::addr_of_mut!((*self.volume).files).cast();
                let volume_flags = volinfo::flags(&(*self.volume).params);
                let ea = volume_flags & 256 != 0;
                let unit = unit(self.volume);
                if self.original.is_some() {
                    let r = reply.response(ops::OVERWRITE)?;
                    if !r.status.success() {
                        return Err(r.status);
                    }
                    let node: *mut resources::NativeFileNode = self
                        .grant
                        .as_ref()
                        .ok_or(INTERNAL_ERROR)?
                        .owner
                        .cast()
                        .as_ptr();
                    if self.stream == 0 {
                        let owner = node.cast::<OwnedFileNode>();
                        resources::overwrite_open_streams(table, ptr::addr_of!((*owner).name));
                        if ea {
                            (*node).ea_generation = (*node).ea_generation.wrapping_add(1);
                        }
                    }
                    let file_object = (*dispatch::stack(irp)).FileObject;
                    let (_, sizes) = file::complete_native_metadata(
                        table,
                        node,
                        file_object,
                        &r,
                        ops::FileCompletion::Overwrite,
                        unit,
                        volinfo::file_expiration(&(*self.volume).params),
                        self.stream == 0,
                        ea,
                    )?;
                    if let Some(file::NativeSizeUpdate::CacheRecoveryRequired(_)) = sizes {
                        // As in FspFileNodeSetFileInfo, stop and purge caching
                        // when CcSetFileSizes raises after the overwrite.
                        let sections = (*file_object).SectionObjectPointer;
                        if !sections.is_null() {
                            let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
                            let _ = crate::seh::guarded::CcFlushCache(
                                sections,
                                ptr::null_mut(),
                                0,
                                &mut io,
                            );
                            crate::seh::guarded::CcPurgeCacheSection(
                                sections,
                                ptr::null_mut(),
                                0,
                                1,
                            )?;
                            if !(*sections).SharedCacheMap.is_null() {
                                let mut event: _CACHE_UNINITIALIZE_EVENT = core::mem::zeroed();
                                KeInitializeEvent(
                                    ptr::addr_of_mut!(event.Event),
                                    _EVENT_TYPE_NotificationEvent,
                                    0,
                                );
                                if CcUninitializeCacheMap(file_object, ptr::null_mut(), &mut event)
                                    != 0
                                {
                                    KeWaitForSingleObject(
                                        ptr::addr_of_mut!(event.Event).cast(),
                                        _KWAIT_REASON_Executive,
                                        0,
                                        0,
                                        ptr::null_mut(),
                                    );
                                }
                            }
                        }
                    }
                    return self.commit();
                }
                let r = reply.response(ops::CREATE)?;
                if r.status != SUCCESS {
                    return Err(r.status);
                }
                let opened = r.opened()?;
                self.contexts = Some((opened.node_context, opened.handle_context));
                let sp = dispatch::stack(irp);
                let options = (*sp).Parameters.Create;
                let is_dir = opened.info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                if self.trailing && !is_dir {
                    return Err(Status(0xc0000103));
                }
                let original =
                    slice::from_raw_parts(self.path.ptr.cast::<u16>(), self.path.n / 2 - 1);
                if let Some(end) = target_parent(original, (*sp).Flags, self.path_final)? {
                    self.path.ptr.cast::<u16>().add(end).write(0);
                    self.path.n = (end + 1) * 2;
                }
                let case_sensitive = volume_flags & 1 != 0;
                if !self.path_final && !case_sensitive && !opened.name.is_empty() {
                    let name = opened.name.strip_suffix(&[0, 0]).unwrap_or(opened.name);
                    if name.len() >= wire::REQUEST_MAX {
                        return Err(INVALID_NAME);
                    }
                    let p = Pool::new(name.len() + 2)?;
                    ptr::copy_nonoverlapping(name.as_ptr(), p.ptr, name.len());
                    let original_len = self.path.n / 2 - 1;
                    if name.len() != original_len * 2
                        || RtlCompareUnicodeStrings(
                            self.path.ptr.cast(),
                            original_len as u64,
                            p.ptr.cast(),
                            original_len as u64,
                            1,
                        ) != 0
                    {
                        return Err(INVALID_NAME);
                    }
                    self.path = p;
                }
                self.path_final = true;
                let path = slice::from_raw_parts(self.path.ptr.cast(), self.path.n / 2 - 1);
                if path.is_empty() || path[0] != 92 || path.contains(&0) {
                    return Err(INVALID_NAME);
                }
                let main = self
                    .main
                    .as_ref()
                    .and_then(|m| NonNull::new((*m.file).FsContext.cast()));
                let mut grant = acquire(self.volume, self.device, irp, path, main)?;
                let owner = grant.owner.as_ptr();
                let node = ptr::addr_of_mut!((*owner).native);
                if !grant.inserted && (*node).is_directory != is_dir {
                    return Err(INVALID_PARAMETER);
                }
                (*node).is_directory = is_dir;
                let d = file::allocate_file_descriptor(
                    self.volume,
                    node,
                    (opened.node_context, opened.handle_context),
                )?;
                grant.descriptor = Some(d);
                (*d.as_ptr())
                    .directory
                    .set_case_sensitive(volume_flags & 1 != 0);
                (*d.as_ptr()).granted_access = opened.granted_access;
                let state = (*options.SecurityContext).AccessState;
                (*d.as_ptr()).traverse_privilege = (*state).Flags & 1 != 0;
                let open = nodes::Open {
                    access: access(opened.granted_access),
                    share: (options.ShareAccess & 7) as u8,
                    delete_on_close: options.Options & FILE_DELETE_ON_CLOSE != 0,
                };
                let extra = match options.Options >> 24 {
                    0 => 4,
                    4 | 5 => 2,
                    _ => 0,
                };
                let mapped =
                    MmDoesFileHaveUserWritableReferences(ptr::addr_of_mut!((*owner).sections)) != 0;
                if let Err(status) = file::begin_owned_open(table, node, d, open, extra, mapped) {
                    if status != nodes::SHARING_VIOLATION {
                        return Err(status);
                    }
                    return self.break_sharing_oplock(irp, reply, grant, open);
                }
                (*d.as_ptr()).main_open = self.main.take();
                file::complete_native_metadata(
                    table,
                    node,
                    ptr::null_mut(),
                    &r,
                    ops::FileCompletion::Open,
                    unit,
                    volinfo::file_expiration(&(*self.volume).params),
                    self.stream == 0,
                    ea,
                )?;
                if grant.inserted
                    && self.stream == 0
                    && opened.has_security_descriptor
                    && volume_flags & (1 << 24) != 0
                {
                    let _ = crate::fastopen::set_security(
                        node,
                        opened.security_descriptor,
                        volinfo::security_expiration(&(*self.volume).params),
                    );
                }
                self.grant = Some(grant);
                if matches!(r.information, 0 | 3)
                    && opened.info.attributes & 6 & !(options.FileAttributes as u32) != 0
                {
                    return Err(Status(0xc0000022));
                }
                self.original = Some(self.attach(irp, &opened, r.information as usize)?);
                let key = resources::check_oplock(node, irp, 2, ptr::null_mut(), None, None)?;
                if key < 0 {
                    return Err(Status(key as u32));
                }
                let handles = resources::with_referenced_state(table, node, |s| s.handles)
                    .ok_or(INTERNAL_ERROR)?;
                if handles > 1 {
                    let event =
                        ExAllocatePool2(0x40, size_of::<ResumeGate>() as u64, TAG).cast::<KEVENT>();
                    if event.is_null() {
                        return Err(INSUFFICIENT_RESOURCES);
                    }
                    KeInitializeEvent(event, _EVENT_TYPE_NotificationEvent, 0);
                    (*event.cast::<ResumeGate>()).header =
                        dispatch::slot(irp).read().map_addr(|v| v & !15);
                    let result = resources::check_oplock_async(
                        self.volume,
                        self.device,
                        node,
                        irp,
                        FULL,
                        ptr::null_mut(),
                        0,
                        event.cast(),
                        resume_open,
                    );
                    if let Ok(resources::AsyncOplockResult::Pending) = result {
                        self.waiting = event;
                        return Ok(0);
                    }
                    ExFreePoolWithTag(event.cast(), TAG);
                    if let resources::AsyncOplockResult::Ready(s) = result?
                        && s < 0
                    {
                        return Err(Status(s as u32));
                    }
                }
                self.after_oplock(irp)
            }
        }
    }
    // SAFETY: all callbacks run at PASSIVE_LEVEL. Captured buffers and
    // referenced objects are retained until handoff, rollback, or cancellation.
    unsafe impl transport::Operation for Create {
        unsafe fn encode(
            &mut self,
            irp: PIRP,
            hint: NonZeroU64,
            out: &mut [u8],
        ) -> Result<usize, Status> {
            self.again = false;
            // SAFETY: request has exclusive ownership in dispatcher context.
            unsafe { self.prepare(irp, hint, out) }
        }
        unsafe fn finish(
            &mut self,
            irp: PIRP,
            result: Result<&Reply<'_>, Status>,
        ) -> (Status, usize) {
            self.again = false;
            drop(self.token.take());
            if let Some(failure) = self.failure {
                return (failure, 0);
            }
            if let Ok(reply) = result
                && reply.status == crate::reparse::REPARSE
                && self.contexts.is_none()
            {
                // SAFETY: the transport holds an exclusive live create packet.
                let parsed = reply.response(ops::CREATE).and_then(|response| unsafe {
                    crate::reparse::complete(self.volume, irp, &response)
                });
                return parsed.map_or_else(|s| (s, 0), |n| (crate::reparse::REPARSE, n));
            }
            // SAFETY: this is the unique completion owner with live volume.
            let resuming = !self.waiting.is_null();
            let processed = if resuming && self.sharing_wait {
                self.waiting = ptr::null_mut();
                self.sharing_wait = false;
                let status = result.err().unwrap_or(INTERNAL_ERROR);
                // SAFETY: the suspended transport still owns the live IRP.
                let cancelled = unsafe { (*irp).Cancel != 0 };
                if status != SUCCESS {
                    Err(nodes::SHARING_VIOLATION)
                } else if cancelled {
                    Err(CANCELLED)
                } else {
                    self.saved_reply
                        .take()
                        .ok_or(INTERNAL_ERROR)
                        .and_then(|saved| {
                            let (reply, _) = Reply::consume(saved.bytes())?;
                            // SAFETY: the saved reply and original packet are live;
                            // the prior node grant was released before the break.
                            unsafe { self.process(irp, &reply) }
                        })
                }
            } else if resuming {
                // SAFETY: resume_open has waited for the dispatch handoff.
                unsafe { self.resume(irp, result.err().unwrap_or(INTERNAL_ERROR)) }
            } else {
                // SAFETY: exclusive dequeued IRP and a privately copied reply.
                result.and_then(|reply| unsafe { self.process(irp, reply) })
            };
            match processed {
                Ok(n) => (SUCCESS, n),
                Err(s) => {
                    drop(self.grant.take());
                    // SAFETY: retained by the transport until final completion.
                    unsafe {
                        (*self.volume).stats.add(Counter::FailedCreates, 1);
                    }
                    if (result.is_ok() || resuming) && self.contexts.is_some() {
                        self.failure = Some(s);
                        self.again = true;
                    }
                    (s, 0)
                }
            }
        }
        fn again(&self) -> bool {
            self.again
        }
        fn suspended(&self) -> PKEVENT {
            self.waiting
        }
    }
    #[repr(C)]
    struct ResumeGate {
        event: KEVENT,
        header: PVOID,
    }
    unsafe extern "C" fn resume_open(_: PDEVICE_OBJECT, irp: PIRP, ctx: PVOID, status: NTSTATUS) {
        // SAFETY: the callback retains exclusive ownership of the event.
        // It cannot touch the transported state before the signal.
        unsafe {
            KeWaitForSingleObject(ctx, _KWAIT_REASON_Executive, 0, 0, ptr::null_mut());
            // FsRtl temporarily owns the IRP overlay. Prepost released all
            // node locks, so the resumed dispatch starts with clear tags.
            dispatch::slot(irp).write((*ctx.cast::<ResumeGate>()).header);
            ExFreePoolWithTag(ctx, TAG);
            transport::resume(irp, Status(status as u32));
        }
    }
    struct StreamStart {
        request: Create,
        irp: PIRP,
    }
    unsafe extern "C" fn main_opened(context: PVOID, result: file::MainFileOpenResult) {
        // SAFETY: the worker receives exclusive ownership after publication.
        // The retained rename grant and the worker pin the volume.
        unsafe {
            let StreamStart { mut request, irp } = context.cast::<StreamStart>().read();
            ExFreePoolWithTag(context, TAG);
            let scope = dispatch::DispatchScope::resume(irp);
            let status = if !result.status.success() {
                result.status
            } else if (*irp).Cancel != 0 {
                CANCELLED
            } else {
                let device = file::file_device(result.file);
                if !device.is_null() {
                    ObfDereferenceObject(device.cast());
                }
                if device == request.device {
                    request.main = Some(result);
                    let queue = ptr::addr_of_mut!((*request.volume).queue).cast();
                    if let Err((s, failed)) = transport::post(device, queue, irp, request, 0, false)
                    {
                        drop(failed);
                        drop(scope);
                        dispatch::complete(irp, s, 0);
                    }
                    return;
                }
                Status(0xc0000034)
            };
            drop(request);
            drop(result);
            drop(scope);
            dispatch::complete(irp, status, 0);
        }
    }
    unsafe fn start_stream(mut request: Create, irp: PIRP) -> Result<(Status, usize), Status> {
        // SAFETY: copy the counted parent path and descriptor before queuing.
        // No borrow into the published request can overlap its worker.
        unsafe {
            let sp = dispatch::stack(irp);
            let options = (*sp).Parameters.Create;
            let access = (*options.SecurityContext).AccessState;
            let subject = ptr::addr_of_mut!((*access).SubjectSecurityContext);
            let volume = request.volume;
            let device = request.device;
            let bytes = usize::from(request.stream);
            let main = Pool::new(bytes)?;
            ptr::copy_nonoverlapping(request.path.ptr, main.ptr, bytes);
            let security = request.security.take();
            request.ea = None;
            let p =
                ExAllocatePool2(0x40, size_of::<StreamStart>() as u64, TAG).cast::<StreamStart>();
            if p.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            p.write(StreamStart { request, irp });
            let control = (*sp).Control;
            (*sp).Control |= SL_PENDING_RETURNED as u8;
            if let Err(s) = file::queue_stream_main_open(
                volume,
                device,
                (*(*sp).FileObject).DeviceObject,
                subject,
                slice::from_raw_parts(main.ptr.cast(), bytes / 2),
                security.as_ref().map(Pool::bytes),
                volinfo::flags(&(*volume).params) & 1 != 0,
                file::normalized_create_attributes(options.Options, options.FileAttributes as u32),
                options.Options >> 24,
                main_opened,
                p.cast(),
            ) {
                (*sp).Control = control;
                ptr::drop_in_place(p);
                ExFreePoolWithTag(p.cast(), TAG);
                return Err(s);
            }
            Ok((PENDING, 0))
        }
    }
    unsafe fn start(
        volume: *mut Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
    ) -> Result<(Status, usize), Status> {
        // SAFETY: fresh create with I/O-manager-captured name, security
        // context and EA buffer. No user pointers survive this capture.
        unsafe {
            let stack = dispatch::stack(irp);
            let f = (*stack).FileObject;
            if f.is_null() {
                return Err(INVALID_PARAMETER);
            }
            let related = (*f).RelatedFileObject;
            if (*f).FileName.Length == 0 && (related.is_null() || (*related).FsContext.is_null()) {
                if let Some(vpb) = mounted_vpb(volume, device)? {
                    (*f).Vpb = vpb.as_ptr();
                }
                let retained = crate::volume::reference(volume).ok_or(CANCELLED)?;
                if (*volume).network {
                    crate::routes::bind(f, device)?;
                }
                // A network volume object retains the MUP device as its
                // FILE_OBJECT device. Keep the forwarded volume device alive
                // until its matching close so subsequent IRPs can resolve it.
                ObfReferenceObject(device.cast());
                (*f).FsContext2 = device.cast();
                core::mem::forget(retained);
                return Ok((SUCCESS, 1));
            }
            if !crate::volume::ready(volume) {
                return Err(CANCELLED);
            }
            let create = (*stack).Parameters.Create;
            let sec = create.SecurityContext;
            if sec.is_null() || (*sec).AccessState.is_null() {
                return Err(INVALID_PARAMETER);
            }
            let opts = create.Options;
            if opts & FILE_OPEN_BY_FILE_ID != 0 {
                return Err(Status(0xc0000002));
            }
            if (*stack).Flags & SL_OPEN_PAGING_FILE as u8 != 0 {
                return Err(Status(0xc0000022));
            }
            if opts & FILE_DIRECTORY_FILE != 0 && opts & FILE_NON_DIRECTORY_FILE != 0 {
                return Err(INVALID_PARAMETER);
            }
            if opts & FILE_DIRECTORY_FILE != 0
                && create.FileAttributes as u32 & FILE_ATTRIBUTE_TEMPORARY != 0
                && matches!(opts >> 24, 2 | 3)
            {
                return Err(INVALID_PARAMETER);
            }
            let flags = volinfo::flags(&(*volume).params);
            if flags & 512 != 0
                && (matches!(opts >> 24, 0 | 2 | 4 | 5) || opts & FILE_DELETE_ON_CLOSE != 0)
            {
                return Err(Status(0xc00000a2));
            }
            let mut list = ptr::null_mut();
            let mut marker = ptr::null_mut();
            let reentrant = FsRtlGetEcpListFromIrp(irp, &mut list) >= 0
                && !list.is_null()
                && FsRtlFindExtraCreateParameter(
                    list,
                    &file::MAIN_FILE_ECP,
                    &mut marker,
                    ptr::null_mut(),
                ) >= 0
                && !marker.is_null()
                && FsRtlIsEcpFromUserMode(marker) == 0;
            let mut atomic_ea = None;
            let mut ea_is_reparse = false;
            if flags & (1 << 26) != 0 && !list.is_null() {
                let mut raw = ptr::null_mut();
                if FsRtlFindExtraCreateParameter(
                    list,
                    &ATOMIC_CREATE_ECP,
                    &mut raw,
                    ptr::null_mut(),
                ) >= 0
                    && !raw.is_null()
                    && FsRtlIsEcpFromUserMode(raw) == 0
                {
                    let atomic = raw.cast::<AtomicCreatePrefix>();
                    if !matches!(opts >> 24, 2 | 3)
                        || !(*irp).AssociatedIrp.SystemBuffer.is_null()
                        || usize::from((*atomic).size) < size_of::<AtomicCreatePrefix>()
                        || (*atomic).in_flags & (0x100 | 2) == 0
                    {
                        return Err(INVALID_PARAMETER);
                    }
                    if (*atomic).in_flags & 2 != 0 {
                        let status = FsRtlValidateReparsePointBuffer(
                            u32::from((*atomic).reparse_len),
                            (*atomic).reparse,
                        );
                        if status < 0 {
                            return Err(Status(status as u32));
                        }
                        (*atomic).out_flags = 2;
                        let data = Pool::new(usize::from((*atomic).reparse_len))?;
                        ptr::copy_nonoverlapping((*atomic).reparse.cast::<u8>(), data.ptr, data.n);
                        atomic_ea = Some(data);
                        ea_is_reparse = true;
                    }
                }
            }
            let rename = if reentrant {
                None
            } else {
                Some(crate::fsctl::RenameGrant::acquire(volume, irp, false)?)
            };
            let (path, stream, trailing, explicit_data) = path(f, volume)?;
            stream_create_options(stream, explicit_data, opts, (*stack).Flags)?;
            let root = path.n == 4 && *path.ptr.cast::<u16>() == 92;
            if root {
                if matches!(opts >> 24, 0 | 2 | 4 | 5)
                    || (*stack).Flags & SL_OPEN_TARGET_DIRECTORY as u8 != 0
                {
                    return Err(Status(0xc0000022));
                }
                if opts & FILE_DELETE_ON_CLOSE != 0 {
                    return Err(Status(0xc0000121));
                }
            }
            if stream != 0 && reentrant {
                return Err(INVALID_NAME);
            }
            let security = descriptor((*(*sec).AccessState).SecurityDescriptor)?;
            let ea = if create.EaLength != 0 {
                if flags & 256 == 0 {
                    return Err(Status(0xc000004f));
                }
                if opts & FILE_NO_EA_KNOWLEDGE != 0 {
                    return Err(Status(0xc0000022));
                }
                let src = (*irp).AssociatedIrp.SystemBuffer;
                if src.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                let data = Pool::new(create.EaLength as usize)?;
                ptr::copy_nonoverlapping(src.cast::<u8>(), data.ptr, data.n);
                let buffer = core::slice::from_raw_parts_mut(data.ptr, data.n);
                if let Err(failure) = crate::ea::validate(buffer) {
                    return Ok(failure);
                }
                Some(data)
            } else {
                atomic_ea
            };
            let size = u64::try_from((*irp).Overlay.AllocationSize.QuadPart)
                .map_err(|_| INVALID_PARAMETER)?;
            let unit = unit(volume);
            let allocation = size
                .checked_next_multiple_of(unit)
                .filter(|n| *n <= i64::MAX as u64)
                .ok_or(INVALID_PARAMETER)?;
            let request = Create {
                main: None,
                _rename: rename,
                device,
                volume,
                path,
                stream,
                trailing,
                security,
                ea,
                ea_is_reparse,
                allocation,
                token: None,
                pid: IoGetRequestorProcessId(irp),
                contexts: None,
                grant: None,
                original: None,
                waiting: ptr::null_mut(),
                sharing_wait: false,
                saved_reply: None,
                last_break: None,
                sharing_breaks: 0,
                sharing_retry: false,
                path_final: false,
                failure: None,
                again: false,
            };
            (*volume).stats.add(Counter::CreateHits, 1);
            if stream != 0 {
                return start_stream(request, irp);
            }
            transport::post(
                device,
                ptr::addr_of_mut!((*volume).queue).cast(),
                irp,
                request,
                0,
                false,
            )
            .map_err(|(e, _)| e)?;
            Ok((PENDING, 0))
        }
    }
    /// # Safety
    /// The caller owns a current packet and a volume rundown reference,
    /// dispatching in the receiving thread at PASSIVE_LEVEL.
    pub unsafe fn dispatch_open(
        volume: *mut Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
    ) -> (Status, usize) {
        // SAFETY: validated caller dispatch and live current IRP.
        unsafe {
            match (*dispatch::stack(irp)).MajorFunction {
                0 => start(volume, device, irp).unwrap_or_else(|s| (s, 0)),
                2 => file::dispatch_close(volume, device, irp),
                18 => file::dispatch_cleanup(volume, device, irp),
                _ => (INVALID_DEVICE_REQUEST, 0),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    #[test]
    fn target_directory_does_not_move_up_on_share_retry() {
        let flag = crate::wdk::SL_OPEN_TARGET_DIRECTORY as u8;
        let path = [92, 97, 92, 98, 92, 99];
        assert_eq!(target_parent(&path, flag, false), Ok(Some(4)));
        assert_eq!(target_parent(&path[..4], flag, true), Ok(None));
        assert_eq!(target_parent(&path[..2], flag, false), Ok(Some(1)));
        assert_eq!(target_parent(&path, 0, false), Ok(None));
    }
    #[test]
    fn normalized_stream_boundaries_and_access() {
        let table = [0xffu8; 128];
        let named = [92, 97, 58, 98, 58, 36, 68, 65, 84, 65];
        assert_eq!(
            layout(&named, true, 255, Names(&table)),
            Ok((4, 4, false, true))
        );
        assert_eq!(layout(&named, false, 255, Names(&table)), Err(INVALID_NAME));
        assert_eq!(
            layout(&[92, 97, 92], true, 255, Names(&table)),
            Ok((2, 0, true, false))
        );
        assert_eq!(
            layout(&[92, 97, 92, 92], true, 255, Names(&table)),
            Err(INVALID_NAME)
        );
        assert_eq!(
            layout(&[92, 97, 92, 92, 98], true, 255, Names(&table)),
            Err(INVALID_NAME)
        );
        assert_eq!(
            layout(&[92, 97, 58, 98, 92], true, 255, Names(&table)),
            Err(INVALID_NAME)
        );
        assert_eq!(
            layout(&[92], false, 255, Names(&table)),
            Ok((1, 0, false, false))
        );
        assert_eq!(
            layout(&[92, 0], false, 255, Names(&table)),
            Err(INVALID_NAME)
        );
        assert_eq!(access(0x10027), 7);
        assert_eq!(access(0x80), 0);
    }

    #[test]
    fn explicit_data_stream_type_is_preserved_for_directory_checks() {
        let table = [0xffu8; 128];
        let unnamed: Vec<u16> = r"\dir1::$dAtA".encode_utf16().collect();
        let (end, named, trailing, data) = layout(&unnamed, true, 255, Names(&table)).unwrap();
        assert_eq!((end, named, trailing, data), (5, 0, false, true));
        assert_eq!(
            stream_create_options(named, data, crate::wdk::FILE_DIRECTORY_FILE, 0),
            Err(Status(0xc0000103))
        );
        assert_eq!(stream_create_options(named, data, 0, 0), Ok(()));

        let named_path: Vec<u16> = r"\dir1:foo".encode_utf16().collect();
        let (_, named, _, data) = layout(&named_path, true, 255, Names(&table)).unwrap();
        assert_eq!(
            stream_create_options(named, data, crate::wdk::FILE_DIRECTORY_FILE, 0),
            Err(Status(0xc0000103))
        );
        assert_eq!(
            stream_create_options(named, data, 0, crate::wdk::SL_OPEN_TARGET_DIRECTORY as u8),
            Err(INVALID_NAME)
        );
        for invalid in [
            r"\file:",
            r"\file:foo:",
            r"\file:foo:$OTHER",
            r"\file:foo:$DATA:",
        ] {
            let path: Vec<u16> = invalid.encode_utf16().collect();
            assert_eq!(layout(&path, true, 255, Names(&table)), Err(INVALID_NAME));
        }
    }

    #[test]
    fn sharing_oplock_retry_is_bounded_and_requires_progress() {
        assert!(can_retry_sharing(0, false));
        assert!(can_retry_sharing(MAX_SHARING_BREAKS - 1, false));
        assert!(!can_retry_sharing(0, true));
        assert!(!can_retry_sharing(MAX_SHARING_BREAKS, false));
    }
}
