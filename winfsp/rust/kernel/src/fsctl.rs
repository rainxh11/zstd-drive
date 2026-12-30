//! Volume filesystem controls and FsRtl notification handoff.
use crate::wdk::*;
#[cfg(not(test))]
use crate::{dispatch, file, resources, transport, volume};
use core::{
    mem,
    num::NonZeroU64,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};
#[cfg(not(test))]
use winfsp_driver::wire::Reply;
use winfsp_driver::{statistics::Counter, status::*, wire};
const TAG: u32 = u32::from_le_bytes(*b"cFsW");
const NONPAGED: u64 = 0x40;
const CTL_BASE: u32 = 9 << 16;
const FSCTL_MOUNTED: u32 = CTL_BASE | (10 << 2);
const FSCTL_STATS: u32 = CTL_BASE | (24 << 2);
const FSCTL_RETRIEVAL: u32 = CTL_BASE | (28 << 2) | 3;
const FSCTL_PERSISTENT: u32 = CTL_BASE | (143 << 2);
const FSCTL_SET_REPARSE: u32 = CTL_BASE | (41 << 2);
const FSCTL_GET_REPARSE: u32 = CTL_BASE | (42 << 2);
const FSCTL_DELETE_REPARSE: u32 = CTL_BASE | (43 << 2);
const MAX_DEV: usize = 4096;
const STATUS_INVALID_BUFFER_SIZE: Status = Status(0xc0000206);
const IO_REPARSE_DATA_INVALID: Status = Status(0xc0000278);
const ACCESS_DENIED: Status = Status(0xc0000022);

#[repr(C)]
struct CpuStats {
    values: [AtomicU32; 21],
}
impl CpuStats {
    const fn new() -> Self {
        Self {
            values: [const { AtomicU32::new(0) }; 21],
        }
    }
}
/// Per-processor FAT-compatible counters. Call initialize before publication,
/// destroy only after all updating callers have joined.
pub struct Statistics {
    slots: *mut CpuStats,
    cpus: u32,
}
impl Default for Statistics {
    fn default() -> Self {
        Self::new()
    }
}
impl Statistics {
    pub const fn new() -> Self {
        Self {
            slots: ptr::null_mut(),
            cpus: 0,
        }
    }
    /// # Safety
    /// Caller has exclusive unpublished storage and runs at PASSIVE_LEVEL.
    pub unsafe fn initialize(&mut self) -> Result<(), Status> {
        // SAFETY: WDK query and allocation occur before volume publication.
        unsafe {
            let cpus = KeQueryActiveProcessorCountEx(0xffff).max(1);
            let len = (cpus as usize)
                .checked_mul(mem::size_of::<CpuStats>())
                .ok_or(INSUFFICIENT_RESOURCES)?;
            let slots = ExAllocatePool2(NONPAGED, len as u64, TAG).cast::<CpuStats>();
            if slots.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            for i in 0..cpus as usize {
                slots.add(i).write(CpuStats::new());
            }
            self.slots = slots;
            self.cpus = cpus;
            Ok(())
        }
    }
    /// # Safety
    /// Volume and stats remain live until this update returns.
    pub unsafe fn add(&self, counter: Counter, value: u32) {
        // SAFETY: caller protects initialized per-volume stats allocation.
        unsafe {
            if self.cpus == 0 || self.slots.is_null() {
                return;
            }
            let mut number: PROCESSOR_NUMBER = mem::zeroed();
            KeGetCurrentProcessorNumberEx(&mut number);
            let index = KeGetProcessorIndexFromNumber(&mut number) % self.cpus;
            (*self.slots.add(index as usize)).values[counter as usize]
                .fetch_add(value, Ordering::Relaxed);
        }
    }
    /// # Safety
    /// No updates or copies can race with freeing the volume.
    pub unsafe fn destroy(&mut self) {
        // SAFETY: caller joined users and owns the allocation.
        unsafe {
            if !self.slots.is_null() {
                ExFreePoolWithTag(self.slots.cast(), TAG);
                self.slots = ptr::null_mut();
                self.cpus = 0;
            }
        }
    }
    fn encode(&self, out: &mut [u8]) -> (Status, usize) {
        if self.slots.is_null() || self.cpus == 0 {
            return (INVALID_DEVICE_REQUEST, 0);
        }
        if out.len() < winfsp_driver::statistics::BASE {
            return (BUFFER_TOO_SMALL, 0);
        }
        let total = self.cpus as usize * winfsp_driver::statistics::SIZE;
        let count = out.len().min(total);
        for (i, dst) in out[..count]
            .chunks_mut(winfsp_driver::statistics::SIZE)
            .enumerate()
        {
            let mut record = [0u8; winfsp_driver::statistics::SIZE];
            record[..2].copy_from_slice(&2u16.to_le_bytes());
            record[2..4].copy_from_slice(&1u16.to_le_bytes());
            record[4..8].copy_from_slice(&(winfsp_driver::statistics::SIZE as u32).to_le_bytes());
            // SAFETY: stats lifetime is held by the volume; slots are immutable atomics.
            let cpu = unsafe { &*self.slots.add(i) };
            for (j, value) in cpu.values.iter().enumerate() {
                record[8 + j * 4..12 + j * 4]
                    .copy_from_slice(&value.load(Ordering::Relaxed).to_le_bytes());
            }
            dst.copy_from_slice(&record[..dst.len()]);
        }
        (
            if count < total {
                BUFFER_OVERFLOW
            } else {
                SUCCESS
            },
            count,
        )
    }
}

const KIND_FS: u32 = 15;
const KIND_DEVICE: u32 = 16;
fn set_fs_target(request: &mut [u8], offset: u16) {
    request[40..42].copy_from_slice(&offset.to_le_bytes());
}
#[allow(clippy::too_many_arguments)] // Wire record fields have independent ABI positions.
fn encode_control(
    out: &mut [u8],
    hint: NonZeroU64,
    kind: u32,
    contexts: (u64, u64),
    code: u32,
    name: &[u8],
    input: &[u8],
    output_len: u32,
) -> Result<usize, Status> {
    if !matches!(kind, KIND_FS | KIND_DEVICE) {
        return Err(INVALID_PARAMETER);
    }
    if kind == KIND_FS
        && (name.len() < 2 || !name.len().is_multiple_of(2) || !name.ends_with(&[0, 0]))
    {
        return Err(INVALID_PARAMETER);
    }
    if kind == KIND_DEVICE && !name.is_empty() {
        return Err(INVALID_PARAMETER);
    }
    let len = wire::REQUEST
        .checked_add(name.len())
        .and_then(|v| v.checked_add(input.len()))
        .ok_or(INVALID_PARAMETER)?;
    if len > wire::REQUEST_MAX
        || len > out.len()
        || name.len() > u16::MAX as usize
        || input.len() > u16::MAX as usize
    {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..len].fill(0);
    out[2..4].copy_from_slice(&(len as u16).to_le_bytes());
    out[4..8].copy_from_slice(&kind.to_le_bytes());
    out[8..16].copy_from_slice(&hint.get().to_le_bytes());
    out[16..24].copy_from_slice(&contexts.0.to_le_bytes());
    out[24..32].copy_from_slice(&contexts.1.to_le_bytes());
    out[32..36].copy_from_slice(&code.to_le_bytes());
    if !input.is_empty() {
        out[36..38].copy_from_slice(&(name.len() as u16).to_le_bytes());
        out[38..40].copy_from_slice(&(input.len() as u16).to_le_bytes());
    }
    if kind == KIND_DEVICE {
        out[40..44].copy_from_slice(&output_len.to_le_bytes());
    }
    if !name.is_empty() {
        out[80..82].copy_from_slice(&0u16.to_le_bytes());
        out[82..84].copy_from_slice(&(name.len() as u16).to_le_bytes());
    }
    out[wire::REQUEST..wire::REQUEST + name.len()].copy_from_slice(name);
    out[wire::REQUEST + name.len()..len].copy_from_slice(input);
    Ok(len)
}
#[cfg(not(test))]
struct Control {
    volume: *mut volume::Volume,
    node: *mut resources::NativeFileNode,
    file: PFILE_OBJECT,
    contexts: (u64, u64),
    code: u32,
    kind: u32,
    input_len: usize,
    output_len: usize,
    target_on_filesystem: u16,
    write: bool,
}
// SAFETY: the node resource and transport volume reference outlive the IRP,
// and buffered control data remains resident until completion.
#[cfg(not(test))]
unsafe impl transport::Operation for Control {
    unsafe fn encode(
        &mut self,
        irp: PIRP,
        hint: NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        // SAFETY: this operation owns the IRP and the full resource grant.
        unsafe {
            let source = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
            let input = if self.input_len == 0 {
                &[]
            } else {
                if source.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                core::slice::from_raw_parts(source, self.input_len)
            };
            let name = if self.kind == KIND_FS {
                let n = (*self.node.cast::<file::OwnedFileNode>()).name;
                if n.Buffer.is_null() || n.Length as usize + 2 > n.MaximumLength as usize {
                    return Err(INTERNAL_ERROR);
                }
                core::slice::from_raw_parts(n.Buffer.cast(), n.Length as usize + 2)
            } else {
                &[]
            };
            let len = encode_control(
                out,
                hint,
                self.kind,
                self.contexts,
                self.code,
                name,
                input,
                self.output_len as u32,
            )?;
            if self.kind == KIND_FS {
                set_fs_target(out, self.target_on_filesystem);
            }
            Ok(len)
        }
    }
    unsafe fn finish(&mut self, irp: PIRP, result: Result<&Reply<'_>, Status>) -> (Status, usize) {
        // SAFETY: transport returns unique IRP ownership and transferred resource grant.
        unsafe {
            let result = (|| {
                let reply = result?.response(self.kind)?;
                if !reply.status.success() {
                    return Err(reply.status);
                }
                if self.kind == KIND_FS && self.write {
                    (*self.volume).metadata.invalidate();
                    let table = ptr::addr_of_mut!((*self.volume).files).cast();
                    resources::with_referenced_state(table, self.node, |s| s.invalidate_info())
                        .ok_or(INTERNAL_ERROR)?;
                    resources::invalidate_fast_info(self.node);
                    let desc = (*self.file).FsContext2.cast::<file::OwnedFileDescriptor>();
                    if !desc.is_null() {
                        (*desc).did_set_metadata = true;
                        (*desc).did_set_reparse_point = true;
                    }
                    (*self.file).Flags |= FO_FILE_MODIFIED;
                    return Ok((SUCCESS, 0));
                }
                let data = reply.payload(24).map_err(|e| {
                    if self.kind == KIND_FS {
                        IO_REPARSE_DATA_INVALID
                    } else {
                        e
                    }
                })?;
                if self.kind == KIND_FS {
                    let valid = FsRtlValidateReparsePointBuffer(
                        data.len() as u32,
                        data.as_ptr().cast_mut().cast(),
                    );
                    if valid < 0 {
                        return Err(Status(valid as u32));
                    }
                    if data.len() > self.output_len {
                        return Err(BUFFER_TOO_SMALL);
                    }
                }
                let n = data.len().min(self.output_len);
                let dst = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
                if n != 0 && dst.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                if n != 0 {
                    ptr::copy_nonoverlapping(data.as_ptr(), dst, n);
                }
                Ok((
                    if n < data.len() {
                        BUFFER_OVERFLOW
                    } else {
                        SUCCESS
                    },
                    n,
                ))
            })();
            resources::release_owner(self.node, resources::FULL, irp.cast());
            result.unwrap_or_else(|s| (s, 0))
        }
    }
}

fn persistent(input: &[u8], output: &mut [u8]) -> Result<usize, Status> {
    if input.len() < 16 || output.len() < 16 {
        return Err(BUFFER_TOO_SMALL);
    }
    let mask = u32::from_le_bytes(input[4..8].try_into().unwrap());
    let version = u32::from_le_bytes(input[8..12].try_into().unwrap());
    if version != 1 || mask & 1 == 0 {
        return Err(INVALID_PARAMETER);
    }
    output[..16].fill(0);
    output[..4].copy_from_slice(&1u32.to_le_bytes());
    Ok(16)
}
#[cfg(not(test))]
unsafe fn file_node(
    irp: PIRP,
) -> Result<
    (
        PFILE_OBJECT,
        *mut resources::NativeFileNode,
        *mut file::OwnedFileDescriptor,
    ),
    Status,
> {
    // SAFETY: caller owns live IRP and stack; descriptor identities are checked.
    unsafe {
        let file = (*dispatch::stack(irp)).FileObject;
        if file.is_null() || (*file).FsContext.is_null() || (*file).FsContext2.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let node = (*file).FsContext.cast::<resources::NativeFileNode>();
        let desc = (*file).FsContext2.cast::<file::OwnedFileDescriptor>();
        if !(*desc).native.references_node(node) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        Ok((file, node, desc))
    }
}
#[cfg(not(test))]
unsafe fn retrieval(v: *mut volume::Volume, irp: PIRP) -> Result<(Status, usize), Status> {
    // SAFETY: user buffers are probed and exception-guarded before use; caller
    // is in the requestor process at PASSIVE_LEVEL with valid IRP and volume.
    unsafe {
        let (_, node, _) = file_node(irp)?;
        let sp = dispatch::stack(irp);
        let p = (*sp).Parameters.FileSystemControl;
        let input = p.Type3InputBuffer;
        let output = (*irp).UserBuffer;
        if input.is_null() || output.is_null() {
            return Err(INVALID_PARAMETER);
        }
        if p.InputBufferLength < 8 || p.OutputBufferLength < 32 {
            return Err(BUFFER_TOO_SMALL);
        }
        if (*irp).RequestorMode != 0 {
            crate::seh::guarded::ProbeForRead(input, p.InputBufferLength as u64, 1)?;
            crate::seh::guarded::ProbeForWrite(output, p.OutputBufferLength as u64, 1)?;
        }
        let mut vcn = [0u8; 8];
        crate::seh::copy(vcn.as_mut_ptr().cast(), input, 8)?;
        let vcn = i64::from_le_bytes(vcn);
        if !resources::acquire(node, resources::MAIN, false, true) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let header = ptr::addr_of!((*node).header).cast::<FSRTL_COMMON_FCB_HEADER>();
        let size = (*header).AllocationSize.QuadPart;
        resources::release(node, resources::MAIN);
        let geometry = crate::volinfo::geometry(&(*v).params);
        let unit =
            u64::from(geometry.sector_size) * u64::from(geometry.sectors_per_allocation_unit);
        if size < 0 || unit == 0 {
            return Err(INTERNAL_ERROR);
        }
        let next = size as u64 / unit;
        if vcn > next as i64 {
            return Err(END_OF_FILE);
        }
        let mut result = [0u8; 32];
        result[..4].copy_from_slice(&1u32.to_le_bytes());
        result[16..24].copy_from_slice(&next.to_le_bytes());
        result[24..32].copy_from_slice(&(-1i64).to_le_bytes());
        crate::seh::copy(output, result.as_ptr().cast(), result.len())?;
        Ok((SUCCESS, result.len()))
    }
}
/// Extract the absolute substitute name from a validated symbolic-link buffer.
fn absolute_link_target(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 20
        || u32::from_le_bytes(data[..4].try_into().ok()?) != 0xa000000c
        || u32::from_le_bytes(data[16..20].try_into().ok()?) & 1 != 0
    {
        return None;
    }
    let offset = u16::from_le_bytes(data[8..10].try_into().ok()?) as usize;
    let length = u16::from_le_bytes(data[10..12].try_into().ok()?) as usize;
    if !offset.is_multiple_of(2) || !length.is_multiple_of(2) {
        return None;
    }
    let begin = 20usize.checked_add(offset)?;
    let target = data.get(begin..begin.checked_add(length)?)?;
    target.starts_with(&[92, 0]).then_some(target)
}

/// Locate the target device using the same component-by-component object
/// manager walk as FspGetDeviceObjectPointer. Resolution failures are benign:
/// the filesystem still receives the original reparse buffer with offset zero.
#[cfg(not(test))]
unsafe fn target_on_filesystem(v: *mut volume::Volume, file: PFILE_OBJECT, data: &[u8]) -> u16 {
    let Some(target) = absolute_link_target(data) else {
        return 0;
    };
    if !target.as_ptr().cast::<u16>().is_aligned() || target.len() > u16::MAX as usize {
        return 0;
    }
    // SAFETY: caller owns validated resident reparse data and live file/volume.
    unsafe {
        let words = core::slice::from_raw_parts(target.as_ptr().cast::<u16>(), target.len() / 2);
        let mut end = 0usize;
        while end < words.len() {
            while end < words.len() && words[end] == 92 {
                end += 1;
            }
            while end < words.len() && words[end] != 92 {
                end += 1;
            }
            let mut name = UNICODE_STRING {
                Length: (end * 2) as u16,
                MaximumLength: target.len() as u16,
                Buffer: words.as_ptr().cast_mut(),
            };
            let mut target_file: PFILE_OBJECT = ptr::null_mut();
            let mut target_device: PDEVICE_OBJECT = ptr::null_mut();
            if IoGetDeviceObjectPointer(
                &mut name,
                FILE_READ_DATA,
                &mut target_file,
                &mut target_device,
            ) >= 0
            {
                let mut result = 0;
                if end < words.len() && IoGetRelatedDeviceObject(file) == target_device {
                    if !(*v).network {
                        result = (end * 2) as u16;
                    } else {
                        let mut target_id = 0u32;
                        let mut size = mem::size_of::<u32>() as u32;
                        let status = FsRtlMupGetProviderInfoFromFileObject(
                            target_file,
                            1,
                            ptr::addr_of_mut!(target_id).cast(),
                            &mut size,
                        );
                        if status >= 0 {
                            let mut source_id = 0u32;
                            size = mem::size_of::<u32>() as u32;
                            if FsRtlMupGetProviderInfoFromFileObject(
                                file,
                                1,
                                ptr::addr_of_mut!(source_id).cast(),
                                &mut size,
                            ) >= 0
                                && source_id == target_id
                            {
                                result = (end * 2) as u16;
                            }
                        } else {
                            let params = (*v).params.bytes();
                            let mut prefix = [0u16; 192];
                            let mut n = 0;
                            for pair in params[40..424].as_chunks::<2>().0 {
                                let c = u16::from_le_bytes(*pair);
                                if c == 0 {
                                    break;
                                }
                                prefix[n] = c;
                                n += 1;
                            }
                            if n != 0 && end + n < words.len() {
                                let a = UNICODE_STRING {
                                    Length: (n * 2) as u16,
                                    MaximumLength: (n * 2) as u16,
                                    Buffer: prefix.as_mut_ptr(),
                                };
                                let b = UNICODE_STRING {
                                    Length: (n * 2) as u16,
                                    MaximumLength: (n * 2) as u16,
                                    Buffer: words.as_ptr().add(end).cast_mut(),
                                };
                                if RtlEqualUnicodeString(&a, &b, 1) != 0 {
                                    result = ((end + n) * 2) as u16;
                                }
                            }
                        }
                    }
                }
                ObfDereferenceObject(target_file.cast());
                return result;
            }
            let mut attrs = OBJECT_ATTRIBUTES {
                Length: mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: ptr::null_mut(),
                ObjectName: &mut name,
                Attributes: 0x200,
                SecurityDescriptor: ptr::null_mut(),
                SecurityQualityOfService: ptr::null_mut(),
            };
            let mut handle = ptr::null_mut();
            if ZwOpenDirectoryObject(&mut handle, 0, &mut attrs) < 0
                && ZwOpenSymbolicLinkObject(&mut handle, 0, &mut attrs) < 0
            {
                break;
            }
            ZwClose(handle);
        }
    }
    0
}
#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
unsafe fn post_control(
    v: *mut volume::Volume,
    dev: PDEVICE_OBJECT,
    irp: PIRP,
    code: u32,
    kind: u32,
    input_len: usize,
    output_len: usize,
    target_on_filesystem: u16,
) -> Result<(Status, usize), Status> {
    // SAFETY: caller validated method, stack lengths and access before posting.
    unsafe {
        let (f, node, desc) = file_node(irp)?;
        if !resources::acquire(
            node,
            resources::FULL,
            kind == KIND_FS && code != FSCTL_GET_REPARSE,
            true,
        ) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let state = Control {
            volume: v,
            node,
            file: f,
            contexts: ((*desc).native.user_context, (*desc).native.user_context2),
            code,
            kind,
            input_len,
            output_len,
            target_on_filesystem,
            write: kind == KIND_FS && code != FSCTL_GET_REPARSE,
        };
        resources::set_owner(node, resources::FULL, irp.cast());
        let mut counter = 0u64;
        let now = KeQueryInterruptTimePrecise(&mut counter);
        let seconds = u64::from((*v).params.timeout_ms()).div_ceil(1000);
        let expiration = now
            .saturating_add(seconds.saturating_mul(10_000_000))
            .max(1);
        if let Err((status, _)) = transport::post(
            dev,
            ptr::addr_of_mut!((*v).queue).cast(),
            irp,
            state,
            expiration,
            false,
        ) {
            resources::release_owner(node, resources::FULL, irp.cast());
            return Err(status);
        }
        Ok((PENDING, 0))
    }
}
/// Handle IRP_MJ_FILE_SYSTEM_CONTROL or IRP_MJ_DEVICE_CONTROL on a live volume.
/// # Safety
/// At PASSIVE_LEVEL in the requestor context; IRP, device and volume are live,
/// stack and buffered I/O are validated by the I/O manager, volume rundown held.
#[cfg(not(test))]
pub unsafe fn handle(
    v: *mut volume::Volume,
    dev: PDEVICE_OBJECT,
    irp: PIRP,
) -> Result<(Status, usize), Status> {
    // SAFETY: caller owns IRP dispatch and valid volume reference.
    unsafe {
        let sp = dispatch::stack(irp);
        let major = (*sp).MajorFunction;
        if major == 14 {
            let p = (*sp).Parameters.DeviceIoControl;
            let code = p.IoControlCode;
            if crate::volinfo::flags(&(*v).params) & (1 << 15) == 0
                || (*irp).RequestorMode == 0
                || code & 0x8000_0003 != 0x8000_0000
            {
                return Err(INVALID_DEVICE_REQUEST);
            }
            let input = p.InputBufferLength as usize;
            let output = p.OutputBufferLength as usize;
            if input > MAX_DEV || output > MAX_DEV {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            if (input != 0 || output != 0) && (*irp).AssociatedIrp.SystemBuffer.is_null() {
                return Err(INVALID_PARAMETER);
            }
            return post_control(v, dev, irp, code, KIND_DEVICE, input, output, 0);
        }
        if major != 13 || (*sp).MinorFunction != 0 {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let p = (*sp).Parameters.FileSystemControl;
        let code = p.FsControlCode;
        let input = p.InputBufferLength as usize;
        let output = p.OutputBufferLength as usize;
        match code {
            FSCTL_MOUNTED => Ok((SUCCESS, 0)),
            x if x == CTL_BASE | ((0x800 + u32::from(b'?')) << 2) => Ok((SUCCESS, 0)),
            FSCTL_PERSISTENT => {
                let buf = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
                if buf.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                if input < 16 || output < 16 {
                    return Err(BUFFER_TOO_SMALL);
                }
                let mut data = [0u8; 16];
                ptr::copy_nonoverlapping(buf, data.as_mut_ptr(), 16);
                let mut result = [0u8; 16];
                let n = persistent(&data, &mut result)?;
                ptr::copy_nonoverlapping(result.as_ptr(), buf, n);
                Ok((SUCCESS, n))
            }
            FSCTL_STATS => {
                let buf = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
                if buf.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                let dst = core::slice::from_raw_parts_mut(buf, output);
                Ok((*v).stats.encode(dst))
            }
            FSCTL_RETRIEVAL => retrieval(v, irp),
            x if [0u32, 1, 2, 3, 4, 5, 20, 23, 144]
                .iter()
                .any(|n| x == CTL_BASE | (n << 2)) =>
            {
                oplock(v, dev, irp, x, p.InputBufferLength, p.OutputBufferLength)
            }
            FSCTL_GET_REPARSE | FSCTL_SET_REPARSE | FSCTL_DELETE_REPARSE => {
                if crate::volinfo::flags(&(*v).params) & (1 << 4) == 0 {
                    return Err(INVALID_DEVICE_REQUEST);
                }
                let (file, node, desc) = file_node(irp)?;
                let mut target_offset = 0;
                let buf = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
                if code == FSCTL_GET_REPARSE {
                    if input != 0 {
                        return Err(INVALID_PARAMETER);
                    }
                    if output == 0 || buf.is_null() || (*irp).UserBuffer.is_null() {
                        return Err(Status(0xc00000e8));
                    }
                } else {
                    if input < 8 || buf.is_null() {
                        return Err(STATUS_INVALID_BUFFER_SIZE);
                    }
                    if output != 0 {
                        return Err(INVALID_PARAMETER);
                    }
                    if (*desc).granted_access & (0x2 | 0x4 | 0x100) == 0 {
                        return Err(ACCESS_DENIED);
                    }
                    let file_name = (*node.cast::<file::OwnedFileNode>()).name;
                    if wire::REQUEST
                        .checked_add(file_name.Length as usize + 2)
                        .and_then(|n| n.checked_add(input))
                        .is_none_or(|n| n > wire::REQUEST_MAX)
                    {
                        return Err(IO_REPARSE_DATA_INVALID);
                    }
                    let data = core::slice::from_raw_parts(buf, input);
                    let tag = u32::from_le_bytes(data[..4].try_into().unwrap());
                    if tag == 0xa000000c
                        && crate::volinfo::flags(&(*v).params) & (1 << 5) != 0
                        && (*irp).RequestorMode != 0
                    {
                        let privilege = LUID {
                            LowPart: 35,
                            HighPart: 0,
                        };
                        if SeSinglePrivilegeCheck(privilege, (*irp).RequestorMode) == 0 {
                            return Err(Status(0xc0000061));
                        }
                    }
                    if code == FSCTL_SET_REPARSE {
                        let st = FsRtlValidateReparsePointBuffer(input as u32, buf.cast());
                        if st < 0 {
                            return Err(Status(st as u32));
                        }
                        if tag == 0xa000000c {
                            target_offset = target_on_filesystem(v, file, data);
                        }
                    } else {
                        if !matches!(input, 8 | 24)
                            || u16::from_le_bytes(data[4..6].try_into().unwrap()) != 0
                        {
                            return Err(IO_REPARSE_DATA_INVALID);
                        }
                        if tag <= 1 {
                            return Err(Status(0xc0000276));
                        }
                        if tag & 0x8000_0000 == 0 && input != 24 {
                            return Err(IO_REPARSE_DATA_INVALID);
                        }
                    }
                }
                post_control(v, dev, irp, code, KIND_FS, input, output, target_offset)
            }
            _ => Err(INVALID_DEVICE_REQUEST),
        }
    }
}

#[cfg(not(test))]
const INVOKE: u8 = (SL_INVOKE_ON_SUCCESS | SL_INVOKE_ON_ERROR | SL_INVOKE_ON_CANCEL) as u8;
#[repr(C)]
#[cfg(not(test))]
struct Hook {
    reference: volume::Reference,
    node: *mut resources::NativeFileNode,
    work: PIO_WORKITEM,
    previous: PIO_COMPLETION_ROUTINE,
    context: PVOID,
    flags: u8,
    references: AtomicU32,
    completed: AtomicU32,
}
#[cfg(not(test))]
struct NodeLease(*mut resources::NativeFileNode);
#[cfg(not(test))]
impl Drop for NodeLease {
    fn drop(&mut self) {
        // SAFETY: the lease owns one node reference until this passive-level drop.
        unsafe {
            if resources::dereference(self.0) {
                file::free_file_node(core::ptr::NonNull::new_unchecked(self.0.cast()));
            }
        }
    }
}
#[cfg(not(test))]
unsafe extern "C" fn hook_worker(_: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: one queued worker exclusively owns the reserved hook and reference.
    unsafe {
        let p = context.cast::<Hook>();
        IoFreeWorkItem((*p).work);
        release_hook(p);
    }
}
#[cfg(not(test))]
unsafe fn release_hook(h: *mut Hook) {
    // SAFETY: caller owns one of the two hook references; only final owner
    // destroys the retained node and volume resources at PASSIVE_LEVEL.
    unsafe {
        if (*h).references.fetch_sub(1, Ordering::AcqRel) == 1 {
            let hook = h.read();
            ExFreePoolWithTag(h.cast(), TAG);
            if resources::dereference(hook.node) {
                file::free_file_node(core::ptr::NonNull::new_unchecked(hook.node.cast()));
            }
            drop(hook.reference);
        }
    }
}
#[cfg(not(test))]
unsafe extern "C" fn hook_complete(device: PDEVICE_OBJECT, irp: PIRP, context: PVOID) -> NTSTATUS {
    // SAFETY: I/O manager passes the reserved hook exactly once. Capture all
    // fields before queueing, because the passive worker may run immediately.
    unsafe {
        let h = context.cast::<Hook>();
        let prior = (*h).previous;
        let prior_context = (*h).context;
        let flags = (*h).flags;
        let work = (*h).work;
        (*h).completed.store(1, Ordering::Release);
        let status = (*irp).IoStatus.__bindgen_anon_1.Status;
        let cancel = (*irp).Cancel != 0;
        let invoke = (status >= 0 && flags & SL_INVOKE_ON_SUCCESS as u8 != 0)
            || (status < 0 && flags & SL_INVOKE_ON_ERROR as u8 != 0)
            || (cancel && flags & SL_INVOKE_ON_CANCEL as u8 != 0);
        IoQueueWorkItem(
            work,
            Some(hook_worker),
            _WORK_QUEUE_TYPE_DelayedWorkQueue,
            context,
        );
        if let Some(callback) = prior.filter(|_| invoke) {
            return callback(device, irp, prior_context);
        }
        if (*irp).PendingReturned != 0 && (*irp).CurrentLocation <= (*irp).StackCount {
            (*dispatch::stack(irp)).Control |= SL_PENDING_RETURNED as u8;
        }
        0
    }
}
#[cfg(not(test))]
unsafe fn install_hook(
    v: *mut volume::Volume,
    dev: PDEVICE_OBJECT,
    irp: PIRP,
    node: *mut resources::NativeFileNode,
) -> Result<*mut Hook, Status> {
    // SAFETY: caller owns live IRP and volume; all work is reserved before publication.
    unsafe {
        let reference = volume::reference(v).ok_or(CANCELLED)?;
        if !resources::reference(node) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let h = ExAllocatePool2(NONPAGED, mem::size_of::<Hook>() as u64, TAG).cast::<Hook>();
        if h.is_null() {
            resources::dereference(node);
            return Err(INSUFFICIENT_RESOURCES);
        }
        let work = IoAllocateWorkItem(dev);
        if work.is_null() {
            ExFreePoolWithTag(h.cast(), TAG);
            resources::dereference(node);
            return Err(INSUFFICIENT_RESOURCES);
        }
        let sp = dispatch::stack(irp);
        h.write(Hook {
            reference,
            node,
            work,
            previous: (*sp).CompletionRoutine,
            context: (*sp).Context,
            flags: (*sp).Control & INVOKE,
            references: AtomicU32::new(2),
            completed: AtomicU32::new(0),
        });
        (*sp).CompletionRoutine = Some(hook_complete);
        (*sp).Context = h.cast();
        (*sp).Control |= INVOKE;
        Ok(h)
    }
}
#[cfg(not(test))]
unsafe fn reset_hook(irp: PIRP, h: *mut Hook) -> bool {
    // SAFETY: an exception before ownership transfer leaves IRP and hook exclusive.
    unsafe {
        if (*h).completed.load(Ordering::Acquire) != 0 {
            release_hook(h);
            return false;
        }
        let sp = dispatch::stack(irp);
        (*sp).CompletionRoutine = (*h).previous;
        (*sp).Context = (*h).context;
        (*sp).Control = ((*sp).Control & !INVOKE) | (*h).flags;
        IoFreeWorkItem((*h).work);
        release_hook(h);
        release_hook(h);
        true
    }
}

/// Register a directory change IRP and hand completion to FsRtl.
/// # Safety
/// Call at PASSIVE_LEVEL in the requestor process with a live volume reference,
/// valid stack, and exclusively owned IRP. Success returns PENDING even when
/// FsRtl has already completed the IRP; caller must not access it afterwards.
#[cfg(not(test))]
pub unsafe fn watch(v: *mut volume::Volume, irp: PIRP) -> Result<(Status, usize), Status> {
    // SAFETY: caller holds volume rundown and owns the directory IRP.
    unsafe {
        let (f, node, desc) = file_node(irp)?;
        if !resources::reference(node) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let _node_lease = NodeLease(node);
        let sp = dispatch::stack(irp);
        if !(*node).is_directory {
            return Err(INVALID_PARAMETER);
        }
        let tree = (*sp).Flags & SL_WATCH_TREE as u8 != 0;
        if tree && !(*desc).traverse_privilege {
            return Err(ACCESS_DENIED);
        }
        let table = ptr::addr_of_mut!((*v).files).cast();
        if resources::with_referenced_state(table, node, |s| s.delete_pending)
            .ok_or(INTERNAL_ERROR)?
        {
            return Err(winfsp_driver::nodes::DELETE_PENDING);
        }
        let dev = (*node.cast::<file::OwnedFileNode>()).device;
        let h = install_hook(v, dev, irp, node)?;
        let top = IoGetTopLevelIrp();
        IoSetTopLevelIrp(ptr::null_mut());
        if !resources::acquire(node, resources::MAIN, true, true) {
            IoSetTopLevelIrp(top);
            let _ = reset_hook(irp, h);
            return Err(INSUFFICIENT_RESOURCES);
        }
        let name = ptr::addr_of_mut!((*node.cast::<file::OwnedFileNode>()).name);
        let result = resources::watch_directory(
            (*v).notify.as_mut_ptr(),
            desc.cast(),
            name,
            tree,
            (*sp).Parameters.NotifyDirectory.CompletionFilter,
            irp,
        );
        resources::release(node, resources::MAIN);
        if let Err(status) = result {
            if reset_hook(irp, h) {
                IoSetTopLevelIrp(top);
                return Err(status);
            }
            return Ok((PENDING, 0));
        }
        release_hook(h);
        let _ = f;
        Ok((PENDING, 0))
    }
}

#[cfg(not(test))]
unsafe fn oplock(
    v: *mut volume::Volume,
    dev: PDEVICE_OBJECT,
    irp: PIRP,
    code: u32,
    input: u32,
    output: u32,
) -> Result<(Status, usize), Status> {
    // SAFETY: caller owns live IRP in the requesting process at PASSIVE_LEVEL.
    unsafe {
        let (_, node, _) = file_node(irp)?;
        if !resources::reference(node) {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let _lease = NodeLease(node);
        let function = (code >> 2) & 0xfff;
        let mut handle_cache = false;
        let exclusive = if function == 144 {
            if input < 12 || output < 24 {
                return Err(BUFFER_TOO_SMALL);
            }
            let b = (*irp).AssociatedIrp.SystemBuffer.cast::<u8>();
            if b.is_null() {
                return Err(INVALID_PARAMETER);
            }
            let level = ptr::read_unaligned(b.add(4).cast::<u32>());
            let flags = ptr::read_unaligned(b.add(8).cast::<u32>());
            handle_cache = level & 2 != 0;
            if flags & 1 != 0 {
                true
            } else if flags & 2 != 0 {
                false
            } else {
                return Err(INVALID_PARAMETER);
            }
        } else {
            matches!(function, 0 | 1 | 2 | 23)
        };
        handle_cache |= matches!(function, 2 | 23);
        let top = IoGetTopLevelIrp();
        IoSetTopLevelIrp(ptr::null_mut());
        if !resources::acquire(node, resources::MAIN, exclusive, true) {
            IoSetTopLevelIrp(top);
            return Err(INSUFFICIENT_RESOURCES);
        }
        let table = ptr::addr_of_mut!((*v).files).cast();
        let state =
            resources::with_referenced_state(table, node, |s| (s.handles, s.delete_pending));
        let Some((handles, pending)) = state else {
            resources::release(node, resources::MAIN);
            IoSetTopLevelIrp(top);
            return Err(INTERNAL_ERROR);
        };
        if handle_cache && pending {
            resources::release(node, resources::MAIN);
            IoSetTopLevelIrp(top);
            return Err(winfsp_driver::nodes::DELETE_PENDING);
        }
        let count = if !exclusive {
            0
        } else if FsRtlOplockIsSharedRequest(irp) != 0 {
            u32::from(
                FsRtlAreThereCurrentOrInProgressFileLocks(ptr::addr_of_mut!((*node).file_lock))
                    != 0,
            )
        } else {
            handles
        };
        let hook = match install_hook(v, dev, irp, node) {
            Ok(h) => h,
            Err(e) => {
                resources::release(node, resources::MAIN);
                IoSetTopLevelIrp(top);
                return Err(e);
            }
        };
        let result = resources::oplock_control(node, irp, count);
        resources::release(node, resources::MAIN);
        match result {
            Ok(status) => {
                release_hook(hook);
                Ok((Status(status as u32 | 0x10000000), 0))
            }
            Err(status) => {
                if reset_hook(irp, hook) {
                    IoSetTopLevelIrp(top);
                    Err(status)
                } else {
                    Ok((PENDING, 0))
                }
            }
        }
    }
}

/// Volume-wide rename resource and nested external-notification session count.
/// The object is pinned in nonpaged storage until all workers have joined.
#[repr(C)]
pub struct NotificationSession {
    rename: ERESOURCE,
    mutex: FAST_MUTEX,
    count: u32,
    closed: bool,
}
/// # Safety
/// Writable pinned storage, exclusive initialization, PASSIVE_LEVEL.
pub unsafe fn initialize_session(s: *mut NotificationSession) -> Result<(), Status> {
    // SAFETY: caller owns pinned storage and initializes once.
    unsafe {
        if s.is_null() {
            return Err(INVALID_PARAMETER);
        }
        ptr::write_bytes(s, 0, 1);
        (*s).mutex.Count = 1;
        KeInitializeEvent(
            ptr::addr_of_mut!((*s).mutex.Event),
            _EVENT_TYPE_SynchronizationEvent,
            0,
        );
        let status = ExInitializeResourceLite(ptr::addr_of_mut!((*s).rename));
        if status < 0 {
            Err(Status(status as u32))
        } else {
            Ok(())
        }
    }
}
/// Release any abandoned session and delete its rename resource.
/// # Safety
/// All workers, renames and future session callers are joined; PASSIVE_LEVEL.
pub unsafe fn destroy_session(s: *mut NotificationSession) {
    // SAFETY: caller has joined all users and owns session storage.
    unsafe {
        abort_notify_session(s);
        KeEnterCriticalRegion();
        ExDeleteResourceLite(ptr::addr_of_mut!((*s).rename));
        KeLeaveCriticalRegion();
    }
}
/// Close the session and release its shared owner before joining queued
/// renames or volume rundown. Existing worker grants remain valid until release.
/// # Safety
/// Session is initialized and pinned; caller runs at PASSIVE_LEVEL and retains
/// it until all rename and notification workers have joined.
pub unsafe fn abort_notify_session(s: *mut NotificationSession) {
    // SAFETY: the mutex serializes session count and ownership transitions.
    unsafe {
        KeEnterCriticalRegion();
        ExAcquireFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        (*s).closed = true;
        if (*s).count != 0 {
            let token = (ptr::addr_of_mut!((*s).count).addr() | 3) as ERESOURCE_THREAD;
            ExReleaseResourceForThreadLite(ptr::addr_of_mut!((*s).rename), token);
            (*s).count = 0;
        }
        ExReleaseFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        KeLeaveCriticalRegion();
    }
}
/// Begin a nested notification session without blocking on a queued rename.
/// # Safety
/// Live initialized session at PASSIVE_LEVEL, protected by a volume reference.
pub unsafe fn begin_notify_session(s: *mut NotificationSession) -> Result<(), Status> {
    // SAFETY: caller keeps session pinned and supplies the required IRQL.
    unsafe {
        KeEnterCriticalRegion();
        ExAcquireFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        let result = if (*s).closed {
            Err(CANCELLED)
        } else if (*s).count == u32::MAX {
            Err(INSUFFICIENT_RESOURCES)
        } else if (*s).count != 0 {
            (*s).count += 1;
            Ok(())
        } else if ExAcquireResourceSharedLite(ptr::addr_of_mut!((*s).rename), 0) == 0 {
            Err(Status(0xc00000d8))
        } else {
            let owner = (ptr::addr_of_mut!((*s).count).addr() | 3) as PVOID;
            ExSetResourceOwnerPointer(ptr::addr_of_mut!((*s).rename), owner);
            (*s).count = 1;
            Ok(())
        };
        ExReleaseFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        KeLeaveCriticalRegion();
        result
    }
}
#[cfg(not(test))]
unsafe fn end_notify_session(s: *mut NotificationSession) {
    // SAFETY: caller holds a volume reference and session remains pinned.
    unsafe {
        KeEnterCriticalRegion();
        ExAcquireFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        if (*s).count > 0 {
            (*s).count -= 1;
            if (*s).count == 0 {
                let token = (ptr::addr_of_mut!((*s).count).addr() | 3) as ERESOURCE_THREAD;
                ExReleaseResourceForThreadLite(ptr::addr_of_mut!((*s).rename), token);
            }
        }
        ExReleaseFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        KeLeaveCriticalRegion();
    }
}
/// Acquire the same rename resource exclusively before rename/name-table work.
/// # Safety
/// Live session at IRQL <= APC_LEVEL in a filesystem critical region; caller
/// must release on the same thread or explicitly transfer ownership.
pub unsafe fn acquire_rename_exclusive(s: *mut NotificationSession, wait: bool) -> bool {
    // SAFETY: caller upholds ERESOURCE and lifetime requirements.
    unsafe { acquire_rename(s, true, wait) }
}
unsafe fn acquire_rename(s: *mut NotificationSession, exclusive: bool, wait: bool) -> bool {
    // SAFETY: caller has disabled APCs and session lifetime is protected.
    unsafe {
        ExAcquireFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        let closed = (*s).closed;
        ExReleaseFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        if closed {
            return false;
        }
        let resource = ptr::addr_of_mut!((*s).rename);
        let acquired = if exclusive {
            ExAcquireResourceExclusiveLite(resource, wait as u8)
        } else {
            ExAcquireResourceSharedLite(resource, wait as u8)
        };
        if acquired == 0 {
            return false;
        }
        ExAcquireFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        let closed = (*s).closed;
        ExReleaseFastMutexUnsafe(ptr::addr_of_mut!((*s).mutex));
        if closed {
            ExReleaseResourceLite(resource);
            return false;
        }
        true
    }
}
/// # Safety
/// Caller owns the matching grant on this thread.
pub unsafe fn release_rename(s: *mut NotificationSession) {
    // SAFETY: caller owns the resource acquisition.
    unsafe {
        ExReleaseResourceLite(ptr::addr_of_mut!((*s).rename));
    }
}
/// Transfer an exclusive rename grant to an aligned request owner.
/// # Safety
/// Caller owns the exclusive grant; token stays unique until release.
pub unsafe fn set_rename_owner(s: *mut NotificationSession, owner: PVOID) {
    // SAFETY: caller owns a live exclusive ERESOURCE grant.
    unsafe {
        ExSetResourceOwnerPointer(
            ptr::addr_of_mut!((*s).rename),
            ((owner.addr()) | 3) as PVOID,
        );
    }
}
/// # Safety
/// Caller owns the transferred grant for the supplied request token.
pub unsafe fn release_rename_owner(s: *mut NotificationSession, owner: PVOID) {
    // SAFETY: owner token and ERESOURCE are valid until release.
    unsafe {
        let r = ptr::addr_of_mut!((*s).rename);
        ExReleaseResourceForThreadLite(r, (owner.addr() | 3) as ERESOURCE_THREAD)
    }
}

/// A volume rename grant that retains the volume through asynchronous work.
/// The IRP address is used only as an opaque ERESOURCE owner token.
#[cfg(not(test))]
pub struct RenameGrant {
    volume: volume::Reference,
    owner: PVOID,
}
#[cfg(not(test))]
impl RenameGrant {
    /// Acquire the volume-wide rename resource and transfer its ownership to
    /// the IRP token before returning. Acquire before node or table locks.
    /// # Safety
    /// Caller runs at IRQL <= APC_LEVEL in a filesystem critical region;
    /// volume and IRP remain live through acquisition, and the IRP address is
    /// unique among outstanding grants until this object is dropped.
    pub unsafe fn acquire(
        v: *mut volume::Volume,
        irp: PIRP,
        exclusive: bool,
    ) -> Result<Self, Status> {
        // SAFETY: caller supplies live objects and the critical region.
        unsafe {
            if v.is_null() || irp.is_null() {
                return Err(INVALID_PARAMETER);
            }
            let reference = volume::reference(v).ok_or(CANCELLED)?;
            let session = (*v).notify_session.as_mut_ptr();
            let resource = ptr::addr_of_mut!((*session).rename);
            if !acquire_rename(session, exclusive, true) {
                return Err(CANCELLED);
            }
            ExSetResourceOwnerPointer(resource, (irp.addr() | 3) as PVOID);
            Ok(Self {
                volume: reference,
                owner: irp.cast(),
            })
        }
    }
}
#[cfg(not(test))]
impl Drop for RenameGrant {
    fn drop(&mut self) {
        // SAFETY: this object owns the transferred grant and a live volume
        // reference; the token remains reserved until this release finishes.
        unsafe {
            let v = self.volume.as_ptr();
            let resource = ptr::addr_of_mut!((*(*v).notify_session.as_mut_ptr()).rename);
            ExReleaseResourceForThreadLite(resource, (self.owner.addr() | 3) as ERESOURCE_THREAD);
        }
    }
}

#[cfg(not(test))]
#[repr(C)]
struct NotifyWork {
    volume: volume::Reference,
    item: PIO_WORKITEM,
    bytes: usize,
}

#[cfg(not(test))]
unsafe fn notify_name(v: *mut volume::Volume, path: &[u16], mut filter: u32, mut action: u32) {
    // SAFETY: caller owns a volume reference, stable UTF-16 name and rename
    // shared grant. Table lookup returns an independently referenced node.
    unsafe {
        (*v).metadata.invalidate();
        if path.len().saturating_mul(2) > u16::MAX as usize {
            return;
        }
        let mut name = UNICODE_STRING {
            Length: (path.len() * 2) as u16,
            MaximumLength: (path.len() * 2) as u16,
            Buffer: path.as_ptr().cast_mut(),
        };
        let table = ptr::addr_of_mut!((*v).files).cast();
        let node = resources::lookup_context(table, &name);
        if !node.is_null() {
            if resources::acquire(node, resources::FULL, true, true) {
                let sections = ptr::addr_of_mut!((*node.cast::<file::OwnedFileNode>()).sections);
                if !(*sections).DataSectionObject.is_null() {
                    let mut io: IO_STATUS_BLOCK = mem::zeroed();
                    if crate::seh::guarded::CcFlushCache(sections, ptr::null_mut(), 0, &mut io)
                        .is_ok()
                        && io.__bindgen_anon_1.Status >= 0
                    {
                        let _ = crate::seh::guarded::CcPurgeCacheSection(
                            sections,
                            ptr::null_mut(),
                            0,
                            0,
                        );
                    }
                }
                resources::with_referenced_state(table, node, |s| s.invalidate_info());
                resources::invalidate_fast_info(node);
                crate::fastopen::invalidate_security(node);
                if !(*node).main_file.is_null() {
                    resources::with_referenced_state(table, (*node).main_file, |s| {
                        s.invalidate_info()
                    });
                    resources::invalidate_fast_info((*node).main_file);
                    crate::fastopen::invalidate_security((*node).main_file);
                }
                if path.contains(&(b':' as u16)) {
                    (filter, action) = resources::stream_notification(filter, action);
                }
                if filter != 0 {
                    let offset = path
                        .iter()
                        .rposition(|&c| c == b'\\' as u16)
                        .map_or(0, |n| (n + 1) * 2) as u16;
                    let _ = resources::report_change(
                        (*v).notify.as_mut_ptr(),
                        &mut name,
                        offset,
                        filter,
                        action,
                    );
                }
                resources::release(node, resources::FULL);
            }
            if resources::dereference(node) {
                file::free_file_node(core::ptr::NonNull::new_unchecked(node.cast()));
            }
        } else {
            if path.contains(&(b':' as u16)) {
                (filter, action) = resources::stream_notification(filter, action);
            }
            if filter != 0 {
                let offset = path
                    .iter()
                    .rposition(|&c| c == b'\\' as u16)
                    .map_or(0, |n| (n + 1) * 2) as u16;
                let _ = resources::report_change(
                    (*v).notify.as_mut_ptr(),
                    &mut name,
                    offset,
                    filter,
                    action,
                );
            }
        }
    }
}

#[cfg(not(test))]
unsafe extern "C" fn external_notify_worker(_: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: this single work item owns the copied bytes and volume reference.
    unsafe {
        let p = context.cast::<NotifyWork>();
        let v = (*p).volume.as_ptr();
        let len = (*p).bytes;
        let data =
            core::slice::from_raw_parts(p.cast::<u8>().add(mem::size_of::<NotifyWork>()), len);
        let q = ptr::addr_of_mut!((*v).queue).cast();
        // Do not count a worker waiting on a rename grant as a dispatcher:
        // stop must be able to drain and cancel the request owning that grant.
        KeEnterCriticalRegion();
        let old = IoGetTopLevelIrp();
        IoSetTopLevelIrp(ptr::null_mut());
        let session = (*v).notify_session.as_mut_ptr();
        ExAcquireSharedStarveExclusive(ptr::addr_of_mut!((*session).rename), 1);
        let mut unlock = false;
        if crate::queue::begin_dispatch(q) {
            let mut records = winfsp_driver::control::Notifications::new(data);
            let mut base: &[u16] = &[];
            let mut combined = [0u16; 1024];
            let table =
                winfsp_driver::name::Names(&*(*FsRtlLegalAnsiCharacterArray).cast::<[u8; 128]>());
            let max = u16::from_le_bytes([(*v).params.bytes()[6], (*v).params.bytes()[7]]) as u32;
            let streams = crate::volinfo::flags(&(*v).params) & (1 << 6) != 0;
            while let Some(rec) = records.next_record() {
                if !rec.name.len().is_multiple_of(2) {
                    continue;
                }
                let mut name = core::slice::from_raw_parts(
                    rec.name.as_ptr().cast::<u16>(),
                    rec.name.len() / 2,
                );
                if name.len() >= 2 && name.last() == Some(&(b'\\' as u16)) {
                    name = &name[..name.len() - 1];
                }
                if table.path(name, max, streams).is_none() {
                    continue;
                }
                if name.first() == Some(&(b'\\' as u16)) {
                    base = name;
                    notify_name(v, name, rec.filter, rec.action);
                } else if !base.is_empty() {
                    let slash = usize::from(base.len() >= 2);
                    let Some(total) = base
                        .len()
                        .checked_add(slash)
                        .and_then(|x| x.checked_add(name.len()))
                    else {
                        continue;
                    };
                    if total > combined.len() {
                        continue;
                    }
                    combined[..base.len()].copy_from_slice(base);
                    if slash != 0 {
                        combined[base.len()] = b'\\' as u16;
                    }
                    combined[base.len() + slash..total].copy_from_slice(name);
                    notify_name(v, &combined[..total], rec.filter, rec.action);
                }
            }
            unlock = records.unlock;
            crate::queue::end_dispatch(q);
        }
        ExReleaseResourceLite(ptr::addr_of_mut!((*session).rename));
        if unlock {
            end_notify_session(session);
        }
        IoSetTopLevelIrp(old);
        KeLeaveCriticalRegion();
        let item = (*p).item;
        ptr::drop_in_place(ptr::addr_of_mut!((*p).volume));
        ExFreePoolWithTag(p.cast(), TAG);
        IoFreeWorkItem(item);
    }
}
fn validate_notify_input(length: u32, is_null: bool) -> Result<(), Status> {
    if length > 0x7fff_ffff {
        Err(INVALID_PARAMETER)
    } else if length != 0 && is_null {
        Err(Status(0xc0000005))
    } else {
        Ok(())
    }
}
/// Schedule a copied external notification batch on a worker. Zero length
/// starts a shared rename session; a short record closes one session.
/// # Safety
/// `v` and `dev` are live, caller is at PASSIVE_LEVEL in the requestor process,
/// and input is the IRP's METHOD_NEITHER buffer for exactly `length` bytes.
#[cfg(not(test))]
pub unsafe fn external_notify(
    v: *mut volume::Volume,
    dev: PDEVICE_OBJECT,
    input: PVOID,
    length: u32,
    requestor_mode: KPROCESSOR_MODE,
) -> Result<(), Status> {
    // SAFETY: caller protects input, volume and device during capture.
    unsafe {
        if v.is_null() || dev.is_null() {
            return Err(INVALID_PARAMETER);
        }
        validate_notify_input(length, input.is_null())?;
        let q = ptr::addr_of_mut!((*v).queue).cast();
        if !crate::queue::begin_dispatch(q) {
            return Err(CANCELLED);
        }
        let result = (|| {
            if length == 0 {
                return begin_notify_session((*v).notify_session.as_mut_ptr());
            }
            if requestor_mode != 0 {
                crate::seh::guarded::ProbeForRead(input, length as u64, 1)
                    .map_err(|_| Status(0xc00000e8))?;
            }
            let reference = volume::reference(v).ok_or(CANCELLED)?;
            let size = mem::size_of::<NotifyWork>()
                .checked_add(length as usize)
                .ok_or(INSUFFICIENT_RESOURCES)?;
            let work = ExAllocatePool2(NONPAGED, size as u64, TAG).cast::<NotifyWork>();
            if work.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            let item = IoAllocateWorkItem(dev);
            if item.is_null() {
                ExFreePoolWithTag(work.cast(), TAG);
                return Err(INSUFFICIENT_RESOURCES);
            }
            let dst = work.cast::<u8>().add(mem::size_of::<NotifyWork>());
            if let Err(e) = crate::seh::copy(dst.cast(), input, length as usize) {
                IoFreeWorkItem(item);
                ExFreePoolWithTag(work.cast(), TAG);
                return Err(e);
            }
            work.write(NotifyWork {
                volume: reference,
                item,
                bytes: length as usize,
            });
            IoQueueWorkItem(
                item,
                Some(external_notify_worker),
                _WORK_QUEUE_TYPE_DelayedWorkQueue,
                work.cast(),
            );
            Ok(())
        })();
        crate::queue::end_dispatch(q);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notify_null_input_reports_access_violation_with_size_bounds() {
        assert_eq!(validate_notify_input(0, true), Ok(()));
        assert_eq!(validate_notify_input(1, true), Err(Status(0xc0000005)));
        assert_eq!(
            validate_notify_input(0x7fff_ffff, true),
            Err(Status(0xc0000005))
        );
        assert_eq!(
            validate_notify_input(0x8000_0000, true),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(
            validate_notify_input(u32::MAX, true),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(validate_notify_input(1, false), Ok(()));
    }
    #[test]
    fn absolute_symbolic_link_payload_is_forwarded_unchanged() {
        let mut payload = [0u8; 30];
        payload[..4].copy_from_slice(&0xa000000cu32.to_le_bytes());
        payload[4..6].copy_from_slice(&22u16.to_le_bytes());
        payload[10..12].copy_from_slice(&10u16.to_le_bytes());
        payload[20..].copy_from_slice(b"\\\0X\0:\0\\\0f\0");
        assert_eq!(absolute_link_target(&payload), Some(&payload[20..]));
        let mut relative = payload;
        relative[16] = 1;
        assert_eq!(absolute_link_target(&relative), None);
        let mut malformed = payload;
        malformed[8] = 1;
        assert_eq!(absolute_link_target(&malformed), None);
        let mut output = [0u8; 256];
        let name = [92, 0, 108, 0, 0, 0];
        let n = encode_control(
            &mut output,
            NonZeroU64::MIN,
            KIND_FS,
            (1, 2),
            FSCTL_SET_REPARSE,
            &name,
            &payload,
            0,
        )
        .unwrap();
        assert_eq!(&output[wire::REQUEST + name.len()..n], &payload);
        set_fs_target(&mut output[..n], 38);
        assert_eq!(&output[40..42], &38u16.to_le_bytes());
    }
    #[test]
    fn control_records_keep_name_and_payload_offsets_distinct() {
        let mut out = [0u8; 256];
        let hint = NonZeroU64::new(7).unwrap();
        let name = [92, 0, 97, 0, 0, 0];
        let data = [1, 2, 3, 4];
        let n = encode_control(
            &mut out,
            hint,
            KIND_FS,
            (11, 12),
            FSCTL_SET_REPARSE,
            &name,
            &data,
            0,
        )
        .unwrap();
        assert_eq!(n, 98);
        assert_eq!(&out[36..40], &[6, 0, 4, 0]);
        assert_eq!(&out[80..84], &[0, 0, 6, 0]);
        assert_eq!(&out[88..94], &name);
        assert_eq!(&out[94..98], &data);
        let n = encode_control(
            &mut out,
            hint,
            KIND_DEVICE,
            (11, 12),
            0x80000000,
            &[],
            &data,
            100,
        )
        .unwrap();
        assert_eq!(n, 92);
        assert_eq!(&out[36..40], &[0, 0, 4, 0]);
        assert_eq!(u32::from_le_bytes(out[40..44].try_into().unwrap()), 100);
        assert!(encode_control(&mut out, hint, KIND_FS, (0, 0), 0, &[1, 0], &[], 0).is_err());
    }
    #[test]
    fn persistent_volume_checks_input_before_zeroing_output() {
        let mut input = [0u8; 16];
        let mut output = [0u8; 16];
        assert_eq!(persistent(&input, &mut output), Err(INVALID_PARAMETER));
        input[4] = 1;
        input[8] = 1;
        assert_eq!(persistent(&input, &mut output), Ok(16));
        assert_eq!(&output[..4], &1u32.to_le_bytes());
        assert_eq!(&output[4..], &[0; 12]);
        assert_eq!(persistent(&input, &mut output[..15]), Err(BUFFER_TOO_SMALL));
    }
    #[test]
    fn statistics_copy_keeps_processor_slots_and_partial_buffer() {
        let cpus = [CpuStats::new(), CpuStats::new()];
        cpus[0].values[Counter::UserFileReads as usize].store(3, Ordering::Relaxed);
        cpus[1].values[Counter::UserFileReads as usize].store(7, Ordering::Relaxed);
        let stats = Statistics {
            slots: cpus.as_ptr().cast_mut(),
            cpus: 2,
        };
        let mut out = [0u8; 256];
        assert_eq!(stats.encode(&mut out), (SUCCESS, 256));
        assert_eq!(u32::from_le_bytes(out[8..12].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(out[136..140].try_into().unwrap()), 7);
        assert_eq!(stats.encode(&mut out[..150]), (BUFFER_OVERFLOW, 150));
        assert_eq!(stats.encode(&mut out[..55]), (BUFFER_TOO_SMALL, 0));
    }
    #[test]
    fn control_code_and_status_values() {
        assert_eq!(
            [
                FSCTL_MOUNTED,
                FSCTL_STATS,
                FSCTL_RETRIEVAL,
                FSCTL_PERSISTENT,
                FSCTL_SET_REPARSE,
                FSCTL_GET_REPARSE,
                FSCTL_DELETE_REPARSE
            ],
            [
                0x90028, 0x90060, 0x90073, 0x9023c, 0x900a4, 0x900a8, 0x900ac
            ]
        );
        assert_eq!(MAX_DEV, 4096);
        assert_eq!(STATUS_INVALID_BUFFER_SIZE.0, 0xc0000206);
        assert_eq!(IO_REPARSE_DATA_INVALID.0, 0xc0000278);
        assert_eq!(ACCESS_DENIED.0, 0xc0000022);
    }
}
