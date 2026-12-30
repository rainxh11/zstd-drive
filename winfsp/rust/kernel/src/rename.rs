//! Capture rename input and its subject before dispatching to the filesystem.
use winfsp_driver::status::*;

pub(crate) fn descendant_boundary(name: &[u16], root_len: usize) -> bool {
    name.len() == root_len
        || name
            .get(root_len)
            .is_some_and(|c| *c == b'\\' as u16 || *c == b':' as u16)
}
pub(crate) fn open_child_conflicts(handles: u32, posix: bool, all_share_delete: bool) -> bool {
    handles != 0 && (!posix || !all_share_delete)
}
fn exhausted_oplock_retries(same: bool, attempts: usize, limit: usize) -> bool {
    same || attempts >= limit
}
fn rename_flags(replace: bool, extended: bool, supplied: u32) -> u32 {
    u32::from(replace) | if extended { supplied & (2 | 64) } else { 0 }
}

fn leaf(mut bytes: &[u8]) -> Result<&[u8], Status> {
    if !bytes.len().is_multiple_of(2) {
        return Err(INVALID_PARAMETER);
    }
    if bytes.ends_with(&[92, 0]) {
        bytes = &bytes[..bytes.len() - 2];
    }
    let start = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .rposition(|w| *w == [92, 0])
        .map_or(0, |i| 2 * i + 2);
    let leaf = &bytes[start..];
    if leaf.is_empty()
        || leaf == [46, 0]
        || leaf == [46, 0, 46, 0]
        || leaf.as_chunks::<2>().0.iter().any(|w| {
            matches!(
                u16::from_le_bytes(*w),
                0..=31 | 34 | 42 | 47 | 58 | 60 | 62 | 63 | 124
            )
        })
    {
        return Err(INVALID_PARAMETER);
    }
    Ok(leaf)
}
fn payload(data: &[u8], extended: bool) -> Result<(u32, &[u8]), Status> {
    if data.len() < 20 {
        return Err(INVALID_PARAMETER);
    }
    let flags = if extended {
        u32::from_le_bytes([data[0], data[1], data[2], data[3]])
    } else {
        u32::from(data[0] != 0)
    };
    let n = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;
    Ok((flags, leaf(data.get(20..20 + n).ok_or(INVALID_PARAMETER)?)?))
}

#[cfg(not(test))]
pub use native::Rename;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::{
        dispatch,
        file::{CapturedToken, OwnedFileNode},
        resources,
        wdk::*,
    };
    use core::{ptr, slice};
    const TAG: u32 = u32::from_le_bytes(*b"FspN");
    struct ParentGrant(PERESOURCE);
    impl Drop for ParentGrant {
        fn drop(&mut self) {
            // SAFETY: a non-null grant was acquired on this thread and
            // the target file is referenced throughout rename capture.
            if !self.0.is_null() {
                // SAFETY: only set by a successful shared acquisition.
                unsafe {
                    ExReleaseResourceLite(self.0);
                }
            }
        }
    }
    pub struct Rename {
        name: UNICODE_STRING,
        plan: Option<resources::RenamePlan>,
        table: *mut resources::NativeContextTable,
        owner: *mut OwnedFileNode,
        requester: PFILE_OBJECT,
        flags: Option<u32>,
        replace: bool,
        posix: bool,
        last_oplock: Option<resources::RenameOplock>,
        oplock_attempts: usize,
        subject: Option<SECURITY_SUBJECT_CONTEXT>,
        token: Option<CapturedToken>,
        pid: u32,
    }
    impl Rename {
        /// Preserve the original requesting thread's captured security context
        /// when a rename is recaptured on an oplock-resume worker.
        pub fn preserve_requester(&mut self, previous: &mut Self) {
            core::mem::swap(&mut self.subject, &mut previous.subject);
            core::mem::swap(&mut self.last_oplock, &mut previous.last_oplock);
            self.oplock_attempts = previous.oplock_attempts;
            self.pid = previous.pid;
        }
        /// # Safety
        /// Live owner under the exclusive main and paging grant. Capture in
        /// the requesting thread. Any target directory belongs to this volume.
        pub unsafe fn capture(
            irp: PIRP,
            owner: *mut OwnedFileNode,
            data: &[u8],
            extended: bool,
            max: usize,
        ) -> Result<Self, Status> {
            // SAFETY: caller provides the documented grants and live IRP.
            unsafe { Self::capture_inner(irp, owner, data, extended, max, true) }
        }
        /// Capture a stable target name before testing descendant oplocks.
        /// # Safety
        /// Same requirements as `capture`; the caller must either prepare
        /// the plan under the same grants or discard this capture and retry.
        pub unsafe fn capture_for_oplock(
            irp: PIRP,
            owner: *mut OwnedFileNode,
            data: &[u8],
            extended: bool,
            max: usize,
        ) -> Result<Self, Status> {
            // SAFETY: caller supplies the same validated inputs and grants.
            unsafe { Self::capture_inner(irp, owner, data, extended, max, false) }
        }
        unsafe fn capture_inner(
            irp: PIRP,
            owner: *mut OwnedFileNode,
            data: &[u8],
            extended: bool,
            max: usize,
            prepare: bool,
        ) -> Result<Self, Status> {
            let (supplied, tail) = payload(data, extended)?;
            if tail.len() / 2 > max {
                return Err(INVALID_PARAMETER);
            }
            // SAFETY: stack and owner are referenced during this capture.
            unsafe {
                let set = (*dispatch::stack(irp)).Parameters.SetFile;
                let flags = rename_flags(
                    set.__bindgen_anon_1.__bindgen_anon_1.ReplaceIfExists != 0,
                    extended,
                    supplied,
                );
                if extended
                    && crate::volinfo::flags(&(*(*owner).volume.as_ptr()).params) & (1 << 29) == 0
                {
                    return Err(INVALID_PARAMETER);
                }
                if (*owner).posix_deleted {
                    return Err(Status(0xc0000022));
                }
                let old = (*owner).name;
                if old.Length <= 2
                    || old.Buffer.is_null()
                    || slice::from_raw_parts(old.Buffer, old.Length as usize / 2)
                        .contains(&(b':' as u16))
                {
                    return Err(INVALID_PARAMETER);
                }
                let target = set.FileObject;
                let mut grant = ParentGrant(ptr::null_mut());
                let parent = if target.is_null() {
                    let old = (*owner).name;
                    let units = slice::from_raw_parts(old.Buffer, old.Length as usize / 2);
                    &units[..units
                        .iter()
                        .rposition(|c| *c == 92)
                        .ok_or(INVALID_PARAMETER)?]
                } else {
                    let parent = (*target).FsContext.cast::<OwnedFileNode>();
                    if parent.is_null()
                        || (*parent.cast::<FSRTL_COMMON_FCB_HEADER>()).NodeTypeCode != 0x425a
                        || (*parent).device != (*owner).device
                        || !(*parent).native.is_directory
                    {
                        return Err(INVALID_PARAMETER);
                    }
                    // Avoid blocking with two nodes held in arbitrary order.
                    // The raw grant must not overwrite the source IRP's tags.
                    if parent != owner {
                        let resource = ptr::addr_of_mut!((*(*parent).native.nonpaged).main);
                        if ExAcquireResourceSharedLite(resource, 0) == 0 {
                            return Err(Status(0xc00000d8));
                        }
                        grant.0 = resource;
                    }
                    let name = (*parent).name;
                    let units = slice::from_raw_parts(name.Buffer, name.Length as usize / 2);
                    units.strip_suffix(&[92]).unwrap_or(units)
                };
                let n = parent.len() * 2 + 2 + tail.len();
                if n + 2 > u16::MAX as usize {
                    return Err(INVALID_PARAMETER);
                }
                let p = ExAllocatePool2(0x40, (n + 2) as u64, TAG).cast::<u16>();
                if p.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                ptr::copy_nonoverlapping(parent.as_ptr(), p, parent.len());
                p.add(parent.len()).write(92);
                ptr::copy_nonoverlapping(tail.as_ptr(), p.add(parent.len() + 1).cast(), tail.len());
                let mut result = Self {
                    name: UNICODE_STRING {
                        Buffer: p,
                        Length: n as u16,
                        MaximumLength: (n + 2) as u16,
                    },
                    plan: None,
                    table: ptr::addr_of_mut!((*(*owner).volume.as_ptr()).files).cast(),
                    owner,
                    requester: (*dispatch::stack(irp)).FileObject,
                    flags: extended.then_some(flags),
                    replace: flags & 1 != 0,
                    posix: extended && flags & 2 != 0,
                    last_oplock: None,
                    oplock_attempts: 0,
                    subject: None,
                    token: None,
                    pid: IoGetRequestorProcessId(irp),
                };
                if flags & 1 != 0 {
                    let mut subject = core::mem::zeroed();
                    SeCaptureSubjectContext(&mut subject);
                    result.subject = Some(subject);
                }
                if prepare {
                    result.prepare()?;
                }
                Ok(result)
            }
        }
        /// Find one participant to break while the rename grant is held.
        /// # Safety
        /// The exclusive rename and source grants remain held.
        pub unsafe fn find_oplock(&mut self) -> Result<Option<resources::RenameOplock>, Status> {
            // SAFETY: the caller holds the grants and this capture owns the target name.
            unsafe {
                let found = resources::find_rename_oplock(
                    self.table,
                    ptr::addr_of_mut!((*self.owner).native),
                    ptr::addr_of!(self.name),
                    self.requester,
                )?;
                if let Some(ref current) = found {
                    // A successful check can leave the requester's oplock in
                    // place. Never spin or repeatedly wait on that same state.
                    // We cannot distinguish it from a new foreign grant, so
                    // fail conservatively instead of ignoring it.
                    if exhausted_oplock_retries(
                        self.last_oplock
                            .as_ref()
                            .is_some_and(|last| last.same_node(current)),
                        self.oplock_attempts,
                        resources::NativeContextTable::rename_retry_limit(self.table),
                    ) {
                        return Err(Status(0xc00000d8));
                    }
                    self.last_oplock = Some(current.duplicate()?);
                    self.oplock_attempts += 1;
                }
                Ok(found)
            }
        }
        /// Finish preflight and reserve all replacement names before dispatch.
        /// # Safety
        /// The same source and exclusive rename grants from capture remain held.
        pub unsafe fn prepare(&mut self) -> Result<(), Status> {
            // SAFETY: caller retains all grants required by plan preparation.
            unsafe {
                if self.plan.is_some() {
                    return Err(INVALID_PARAMETER);
                }
                self.plan = Some(resources::prepare_subtree_rename(
                    self.table,
                    ptr::addr_of_mut!((*self.owner).native),
                    ptr::addr_of!(self.name),
                    self.replace,
                    self.posix,
                )?);
                Ok(())
            }
        }
        /// # Safety
        /// Encode once in the dispatcher process at PASSIVE_LEVEL.
        pub unsafe fn operation(
            &mut self,
        ) -> Result<winfsp_driver::ops::SetInformation<'_>, Status> {
            // SAFETY: the captured subject remains referenced and our name
            // allocation includes the zero-filled trailing WCHAR.
            unsafe {
                if let Some(subject) = self.subject.as_mut() {
                    self.token = Some(CapturedToken::from_subject(subject, self.pid)?);
                }
                let name = slice::from_raw_parts(
                    self.name.Buffer.cast(),
                    self.name.MaximumLength as usize,
                );
                Ok(winfsp_driver::ops::SetInformation::Rename {
                    name,
                    token: self.token.as_ref().map_or(0, CapturedToken::wire),
                    flags: self.flags,
                })
            }
        }
        /// # Safety
        /// Caller owns the exclusive node grant through table replacement.
        pub unsafe fn commit(
            &mut self,
            table: *mut resources::NativeContextTable,
            owner: *mut OwnedFileNode,
        ) -> Result<(), Status> {
            // SAFETY: the old slot is removed before its storage can be freed.
            unsafe {
                if table != self.table || owner != self.owner {
                    return Err(INVALID_PARAMETER);
                }
                self.plan.as_mut().ok_or(INTERNAL_ERROR)?.commit()
            }
        }
    }
    impl Drop for Rename {
        fn drop(&mut self) {
            // SAFETY: release only resources retained by this operation.
            unsafe {
                if let Some(subject) = self.subject.as_mut() {
                    SeReleaseSubjectContext(subject);
                }
                if !self.name.Buffer.is_null() {
                    ExFreePoolWithTag(self.name.Buffer.cast(), TAG);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rename_leaf_and_flags() {
        assert_eq!(leaf(b"\\\0a\0\\\0b\0\\\0"), Ok(&b"b\0"[..]));
        for invalid in [&b".\0.\0"[..], b"f\0:\0s\0", b"?\0", b"\0"] {
            assert_eq!(leaf(invalid), Err(INVALID_PARAMETER));
        }
        let mut data = [0u8; 22];
        data[0] = 3;
        data[16] = 2;
        data[20] = 65;
        assert_eq!(payload(&data, true), Ok((3, &b"A\0"[..])));
        assert_eq!(payload(&data, false), Ok((1, &b"A\0"[..])));
        assert_eq!(payload(&data[..21], false), Err(INVALID_PARAMETER));
        assert_eq!(rename_flags(false, true, 0xffff), 66);
        assert_eq!(rename_flags(true, true, 0), 1);
        assert_eq!(rename_flags(false, false, 1), 0);
    }
    #[test]
    fn subtree_boundaries_do_not_match_sibling_prefixes() {
        let name = [92, 102, 111, 108, 100, 101, 114, 92, 99];
        let root = [92, 102, 111, 108, 100, 101, 114];
        assert!(descendant_boundary(&name, root.len()));
        assert!(descendant_boundary(&root, root.len()));
        let sibling = [92, 102, 111, 108, 100, 101, 114, 45, 111];
        assert!(!descendant_boundary(&sibling, root.len()));
        let stream = [92, 102, 111, 108, 100, 101, 114, 58, 100];
        assert!(descendant_boundary(&stream, root.len()));
    }
    #[test]
    fn open_descendants_require_posix_and_delete_sharing() {
        assert!(!open_child_conflicts(0, false, false));
        assert!(open_child_conflicts(1, false, true));
        assert!(open_child_conflicts(1, true, false));
        assert!(!open_child_conflicts(1, true, true));
    }
    #[test]
    fn persistent_or_excessive_oplocks_stop_retrying() {
        assert!(!exhausted_oplock_retries(false, 0, 200));
        assert!(!exhausted_oplock_retries(false, 199, 200));
        assert!(exhausted_oplock_retries(true, 1, 200));
        assert!(exhausted_oplock_retries(false, 200, 200));
    }
}
