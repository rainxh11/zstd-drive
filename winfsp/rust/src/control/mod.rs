//! Safe control-plane decisions and copied-buffer codecs from WinFsp's
//! create.c, devctl.c, fsctl.c, mountdev.c, mup.c and volume.c.
//! Kernel object lifetime, IRP completion, locking and I/O are supplied by the caller.
use crate::{status::*, volume, wire};

pub const fn ctl(device: u32, function: u32, method: u32) -> u32 {
    (device << 16) | (function << 2) | method
}
const FS: u32 = 9;
const IO: u32 = 0xc657;
const fn fs(c: u8, method: u32) -> u32 {
    ctl(FS, 0x800 + c as u32, method)
}
const fn io(c: u8) -> u32 {
    ctl(IO, 0x800 + c as u32, 0)
}
pub const MOUNTDEV: u32 = fs(b'M', 0);
pub const MOUNTMGR: u32 = fs(b'm', 0);
pub const VOLUME_NAME: u32 = fs(b'N', 0);
pub const VOLUME_LIST: u32 = fs(b'L', 0);
pub const TRANSACT: u32 = fs(b'T', 0);
pub const TRANSACT_BATCH: u32 = fs(b't', 2);
pub const TRANSACT_INTERNAL: u32 = fs(b'I', 3);
pub const IO_TRANSACT: u32 = io(b'T');
pub const IO_TRANSACT_BATCH: u32 = io(b't');
pub const IO_TRANSACT_INTERNAL: u32 = io(b'I');
pub const STOP: u32 = fs(b'S', 0);
pub const STOP0: u32 = fs(b's', 0);
pub const NOTIFY: u32 = fs(b'n', 3);
pub const UNLOAD: u32 = fs(b'U', 3);
pub const QUERY_WINFSP: u32 = fs(b'?', 0);
pub const UNRECOGNIZED_VOLUME: Status = Status(0xc000014f);
pub const NOT_SUPPORTED: Status = Status(0xc00000bb);
pub const INVALID_BUFFER_SIZE: Status = Status(0xc0000206);
pub const BAD_NETWORK_PATH: Status = Status(0xc00000be);
pub const NAME_COLLISION: Status = Status(0xc0000035);
pub const ACCESS_DENIED: Status = Status(0xc0000022);
pub const TOO_LATE: Status = Status(0xc0000189);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Action {
    MountVolume,
    MakeMountdev,
    UseMountmgr,
    VolumeName,
    VolumeList,
    Transact,
    Stop { cancel: bool },
    Notify,
    Unload,
    Extension,
}
/// Route FSCTLs on a control device. Minor function is the native IRP minor code.
pub fn control_fsctl(minor: u8, code: u32, bound: bool) -> Result<Action, Status> {
    if minor == 1 {
        return Ok(Action::MountVolume);
    }
    if minor != 0 {
        return Err(INVALID_DEVICE_REQUEST);
    }
    let a = match code {
        VOLUME_LIST => Action::VolumeList,
        UNLOAD => Action::Unload,
        MOUNTDEV if bound => Action::MakeMountdev,
        MOUNTMGR if bound => Action::UseMountmgr,
        VOLUME_NAME if bound => Action::VolumeName,
        TRANSACT | TRANSACT_BATCH | TRANSACT_INTERNAL if bound => Action::Transact,
        STOP if bound => Action::Stop { cancel: true },
        STOP0 if bound => Action::Stop { cancel: false },
        NOTIFY if bound => Action::Notify,
        _ if bound && code & 0x3000 == 0x3000 => Action::Extension,
        _ => return Err(INVALID_DEVICE_REQUEST),
    };
    Ok(a)
}
pub fn control_ioctl(code: u32, bound: bool) -> Result<Action, Status> {
    if bound && matches!(code, IO_TRANSACT | IO_TRANSACT_BATCH | IO_TRANSACT_INTERNAL) {
        Ok(Action::Transact)
    } else {
        Err(INVALID_DEVICE_REQUEST)
    }
}
pub fn validate_transaction(
    code: u32,
    kernel: bool,
    input: usize,
    output: usize,
) -> Result<(), Status> {
    match code {
        TRANSACT_INTERNAL | IO_TRANSACT_INTERNAL => {
            if kernel {
                Ok(())
            } else {
                Err(INVALID_DEVICE_REQUEST)
            }
        }
        TRANSACT | IO_TRANSACT => wire::validate_buffers(input, output, false),
        TRANSACT_BATCH | IO_TRANSACT_BATCH => wire::validate_buffers(input, output, true),
        _ => Err(INVALID_DEVICE_REQUEST),
    }
}
/// Decode a create request only when the exact volume parameter prefix is present.
pub fn create_channel(
    name: &[u16],
    related: bool,
    network: bool,
) -> Result<Option<volume::Params>, Status> {
    const PREFIX: &[u16] = &[
        92, 86, 111, 108, 117, 109, 101, 80, 97, 114, 97, 109, 115, 61,
    ];
    if !related && name.starts_with(PREFIX) {
        volume::Params::decode(&name[PREFIX.len()..], network).map(Some)
    } else {
        Ok(None)
    }
}
/// Validate a custom buffered user-mode device control forwarded to the filesystem.
pub fn forward_device_control(
    enabled: bool,
    kernel: bool,
    code: u32,
    valid_file: bool,
    input: usize,
    output: usize,
) -> Result<(), Status> {
    if !enabled || kernel || code & 0x8000_0000 == 0 || code & 3 != 0 {
        return Err(INVALID_DEVICE_REQUEST);
    }
    if !valid_file {
        return Err(INVALID_PARAMETER);
    }
    if input > 4096 || output > 4096 {
        return Err(INVALID_BUFFER_SIZE);
    }
    Ok(())
}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Completion {
    pub status: Status,
    pub information: usize,
}
/// Copy the validated response data. Malformed offsets become INTERNAL_ERROR.
pub fn complete_device_control(
    reply: &wire::Reply<'_>,
    offset: u16,
    size: u16,
    output: &mut [u8],
) -> Completion {
    if !reply.status.success() {
        return Completion {
            status: reply.status,
            information: 0,
        };
    }
    let data = match reply.data(offset, size) {
        Ok(d) => d,
        Err(_) => {
            return Completion {
                status: INTERNAL_ERROR,
                information: 0,
            };
        }
    };
    let n = core::cmp::min(data.len(), output.len());
    output[..n].copy_from_slice(&data[..n]);
    Completion {
        status: if n < data.len() {
            BUFFER_OVERFLOW
        } else {
            SUCCESS
        },
        information: n,
    }
}
/// MOUNTDEV_NAME and MOUNTDEV_UNIQUE_ID have a two-byte length and a
/// one-element flexible tail; sizeof both x64 structures is four bytes.
pub fn mountdev_reply(data: &[u8], out: &mut [u8]) -> Completion {
    if out.len() < 4 {
        return Completion {
            status: BUFFER_TOO_SMALL,
            information: 0,
        };
    }
    if data.len() > u16::MAX as usize {
        return Completion {
            status: INVALID_PARAMETER,
            information: 0,
        };
    }
    out[..4].fill(0);
    out[..2].copy_from_slice(&(data.len() as u16).to_le_bytes());
    if out.len() < 2 + data.len() {
        return Completion {
            status: BUFFER_OVERFLOW,
            information: 4,
        };
    }
    out[2..2 + data.len()].copy_from_slice(data);
    Completion {
        status: SUCCESS,
        information: 2 + data.len(),
    }
}
/// STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR: query types 0 = standard, 1 = exists.
pub fn storage_alignment(query_type: u32, sector_size: u32, out: &mut [u8]) -> Completion {
    if query_type == 1 {
        return Completion {
            status: SUCCESS,
            information: 0,
        };
    }
    if query_type != 0 {
        return Completion {
            status: NOT_SUPPORTED,
            information: 0,
        };
    }
    if out.len() < 8 {
        return Completion {
            status: BUFFER_TOO_SMALL,
            information: 0,
        };
    }
    let n = if out.len() < 28 { 8 } else { 28 };
    out[..n].fill(0);
    out[..4].copy_from_slice(&28u32.to_le_bytes());
    out[4..8].copy_from_slice(&28u32.to_le_bytes());
    if n == 28 {
        out[16..20].copy_from_slice(&sector_size.to_le_bytes());
        out[20..24].copy_from_slice(&sector_size.to_le_bytes());
    }
    Completion {
        status: SUCCESS,
        information: n,
    }
}
/// Track the mountdev decision while the caller holds the mount mutex.
#[derive(Default)]
pub struct MountDevice {
    id: Option<[u8; 16]>,
    persistent: bool,
}
impl MountDevice {
    pub fn make(&mut self, persistent: bool, id: [u8; 16]) -> Result<(), Status> {
        if self.id.is_some() {
            return Err(if self.persistent == persistent {
                TOO_LATE
            } else {
                ACCESS_DENIED
            });
        }
        self.persistent = persistent;
        self.id = Some(id);
        Ok(())
    }
    pub fn id(&self) -> Option<&[u8; 16]> {
        self.id.as_ref()
    }
    pub fn purge_on_delete(&self) -> Option<&[u8; 16]> {
        if self.persistent {
            None
        } else {
            self.id.as_ref()
        }
    }
}
/// Name component selected by MUP's class-prefix resolution.
pub fn class_name(path: &[u16]) -> Result<&[u16], Status> {
    if path.first() != Some(&92) {
        return Err(INVALID_PARAMETER);
    }
    let n = path[1..]
        .iter()
        .position(|c| *c == 92)
        .ok_or(INVALID_PARAMETER)?
        + 1;
    Ok(&path[..n])
}
/// A stopped queue rejects future transactions. STOP0 and STOP differ in
/// whether the integration must also cancel queued and processing IRPs.
#[derive(Default)]
pub struct VolumeState {
    stopped: bool,
}
impl VolumeState {
    pub fn stop(&mut self, cancel: bool) -> bool {
        self.stopped = true;
        cancel
    }
    pub fn stopped(&self) -> bool {
        self.stopped
    }
    pub fn transact(&self) -> Result<(), Status> {
        if self.stopped { Err(CANCELLED) } else { Ok(()) }
    }
}
/// A borrowed registered volume prefix. The caller owns its lifetime, takes a
/// device reference during registration and serializes access to this table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Prefix<'a, T> {
    pub name: &'a [u16],
    pub volume: T,
}
/// Windows Unicode case folding is supplied by the kernel integration. A
/// prefix must end at a path-component boundary, as in Unicode prefix tables.
pub fn find_volume<'a, T>(
    entries: &'a [Prefix<'_, T>],
    path: &[u16],
    equal: impl Fn(&[u16], &[u16]) -> bool,
) -> Option<&'a T> {
    entries
        .iter()
        .filter(|entry| {
            let n = entry.name.len();
            n <= path.len() && (n == path.len() || path[n] == 92) && equal(entry.name, &path[..n])
        })
        .max_by_key(|entry| entry.name.len())
        .map(|entry| &entry.volume)
}
pub fn validate_registration<T>(
    entries: &[Prefix<'_, T>],
    name: &[u16],
    equal: impl Fn(&[u16], &[u16]) -> bool,
) -> Result<(), Status> {
    class_name(name)?;
    if entries.iter().any(|e| equal(e.name, name)) {
        Err(NAME_COLLISION)
    } else {
        Ok(())
    }
}
/// QUERY_PATH_EX accepts the registered class, irrespective of share name.
pub fn query_path<T>(
    entries: &[Prefix<'_, T>],
    path: &[u16],
    kernel: bool,
    equal: impl Fn(&[u16], &[u16]) -> bool,
) -> Result<usize, Status> {
    if !kernel {
        return Err(INVALID_DEVICE_REQUEST);
    }
    let class = class_name(path).map_err(|_| BAD_NETWORK_PATH)?;
    if entries
        .iter()
        .any(|entry| class_name(entry.name).is_ok_and(|c| equal(c, class)))
    {
        Ok(class.len() * 2)
    } else {
        Err(BAD_NETWORK_PATH)
    }
}
/// Encode a volume name (and optional network prefix) with a UTF-16 NUL.
/// The upstream single-name operation requires the full 512-byte buffer.
pub fn volume_name(name: &[u16], prefix: &[u16], network: bool, out: &mut [u8]) -> Completion {
    if out.len() < 512 {
        return Completion {
            status: BUFFER_TOO_SMALL,
            information: 0,
        };
    }
    let prefix = if network { prefix } else { &[] };
    let Some(words) = name
        .len()
        .checked_add(prefix.len())
        .and_then(|x| x.checked_add(1))
    else {
        return Completion {
            status: INVALID_PARAMETER,
            information: 0,
        };
    };
    if words > 256 {
        return Completion {
            status: INVALID_PARAMETER,
            information: 0,
        };
    }
    for (i, w) in name
        .iter()
        .chain(prefix)
        .chain(core::iter::once(&0))
        .enumerate()
    {
        out[i * 2..i * 2 + 2].copy_from_slice(&w.to_le_bytes());
    }
    Completion {
        status: SUCCESS,
        information: words * 2,
    }
}
/// Mount manager path action. The owner retains and locks mount-point storage.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum MountAction {
    CreateDrive,
    CreateDirectory,
    DeleteDrive,
    DeleteDirectory,
}
pub fn mount_action(
    has_virtual_device: bool,
    current: Option<&[u8]>,
    input: &[u8],
    allowed: bool,
) -> Result<MountAction, Status> {
    if !has_virtual_device || input.len() > 2048 {
        return Err(INVALID_PARAMETER);
    }
    if input.is_empty() {
        let previous = current.ok_or(INVALID_PARAMETER)?;
        return Ok(if previous.len() == 4 {
            MountAction::DeleteDrive
        } else {
            MountAction::DeleteDirectory
        });
    }
    if input.len() < 4
        || input[1] != 0
        || input[3] != 0
        || input[2] != b':'
        || !input[0].is_ascii_alphabetic()
        || current.is_some()
    {
        return Err(INVALID_PARAMETER);
    }
    if !allowed {
        return Err(ACCESS_DENIED);
    }
    Ok(if input.len() == 4 {
        MountAction::CreateDrive
    } else {
        MountAction::CreateDirectory
    })
}
/// Encode MOUNTMGR_VOLUME_MOUNT_POINT for directory create/delete, or
/// MOUNTMGR_CREATE_POINT_INPUT for drive creation. Input strings are UTF-16LE.
pub fn mountmgr_pair(
    volume: &[u8],
    point: &[u8],
    drive: bool,
    out: &mut [u8],
) -> Result<usize, Status> {
    const DOS: &[u8] = &[
        92, 0, 68, 0, 111, 0, 115, 0, 68, 0, 101, 0, 118, 0, 105, 0, 99, 0, 101, 0, 115, 0, 92, 0,
    ];
    if drive
        && (point.len() < 4
            || point[1] != 0
            || point[3] != 0
            || point[2] != b':'
            || !point[0].is_ascii_alphabetic())
    {
        return Err(INVALID_PARAMETER);
    }
    let point = if drive { &point[..4] } else { point };
    let source = DOS
        .len()
        .checked_add(point.len())
        .ok_or(INVALID_PARAMETER)?;
    let total = 8usize
        .checked_add(source)
        .and_then(|x| x.checked_add(volume.len()))
        .ok_or(INVALID_PARAMETER)?;
    if source > u16::MAX as usize
        || volume.len() > u16::MAX as usize
        || 8 + source > u16::MAX as usize
    {
        return Err(INVALID_PARAMETER);
    }
    if out.len() < total {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..2].copy_from_slice(&8u16.to_le_bytes());
    out[2..4].copy_from_slice(&(source as u16).to_le_bytes());
    out[4..6].copy_from_slice(&((8 + source) as u16).to_le_bytes());
    out[6..8].copy_from_slice(&(volume.len() as u16).to_le_bytes());
    out[8..8 + DOS.len()].copy_from_slice(DOS);
    out[8 + DOS.len()..8 + source].copy_from_slice(point);
    if drive {
        out[8 + DOS.len()] = point[0].to_ascii_uppercase();
    }
    out[8 + source..total].copy_from_slice(volume);
    Ok(total)
}
/// Encode the mount manager's delete-points request keyed by a unique ID.
pub fn mountmgr_delete_id(id: &[u8; 16], out: &mut [u8]) -> Result<usize, Status> {
    if out.len() < 40 {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..40].fill(0);
    out[8..12].copy_from_slice(&24u32.to_le_bytes());
    out[12..14].copy_from_slice(&16u16.to_le_bytes());
    out[24..40].copy_from_slice(id);
    Ok(40)
}
/// One copied FSP_FSCTL_NOTIFY_INFO record (UTF-16LE name bytes).
#[derive(Debug, Eq, PartialEq)]
pub struct Notification<'a> {
    pub filter: u32,
    pub action: u32,
    pub name: &'a [u8],
}
/// Notify stream parser. A record with size below 12 ends the session and
/// requests release of the rename lock, matching the upstream worker.
pub struct Notifications<'a> {
    remaining: &'a [u8],
    pub unlock: bool,
}
impl<'a> Notifications<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            remaining: data,
            unlock: false,
        }
    }
    pub fn next_record(&mut self) -> Option<Notification<'a>> {
        let b = self.remaining;
        if b.len() < 2 {
            self.remaining = &[];
            return None;
        }
        let n = u16::from_le_bytes([b[0], b[1]]) as usize;
        if n < 12 {
            self.unlock = true;
            self.remaining = &[];
            return None;
        }
        if n > b.len() {
            self.remaining = &[];
            return None;
        }
        let next = n.saturating_add(7) & !7;
        self.remaining = b.get(next..).unwrap_or(&[]);
        Some(Notification {
            filter: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            action: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            name: &b[12..n],
        })
    }
}
/// Validates the explicitly specified delete-reparse header rules before
/// forwarding it. Full set-buffer validation remains a FsRtl kernel operation.
pub fn validate_delete_reparse(input: &[u8], output_len: usize, access: u32) -> Result<(), Status> {
    const BAD_DATA: Status = Status(0xc0000278);
    const BAD_TAG: Status = Status(0xc0000276);
    if input.is_empty() {
        return Err(INVALID_BUFFER_SIZE);
    }
    if output_len != 0 {
        return Err(INVALID_PARAMETER);
    }
    if input.len() != 8 && input.len() != 24 {
        return Err(BAD_DATA);
    }
    let tag = u32::from_le_bytes(input[..4].try_into().unwrap());
    if input[4..6] != [0, 0] {
        return Err(BAD_DATA);
    }
    if tag <= 1 {
        return Err(BAD_TAG);
    }
    if tag & 0x8000_0000 == 0 && input.len() != 24 {
        return Err(BAD_DATA);
    }
    if access & (2 | 4 | 0x100) == 0 {
        return Err(ACCESS_DENIED);
    }
    Ok(())
}
/// Delete points using the uppercase drive symbolic link (MOUNTMGR_MOUNT_POINT).
pub fn mountmgr_delete_drive(point: &[u8], out: &mut [u8]) -> Result<usize, Status> {
    const DOS: &[u8] = &[
        92, 0, 68, 0, 111, 0, 115, 0, 68, 0, 101, 0, 118, 0, 105, 0, 99, 0, 101, 0, 115, 0, 92, 0,
    ];
    if point.len() != 4
        || point[1] != 0
        || point[2] != b':'
        || point[3] != 0
        || !point[0].is_ascii_alphabetic()
    {
        return Err(INVALID_PARAMETER);
    }
    if out.len() < 52 {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..52].fill(0);
    out[..4].copy_from_slice(&24u32.to_le_bytes());
    out[4..6].copy_from_slice(&28u16.to_le_bytes());
    out[24..48].copy_from_slice(DOS);
    out[48..52].copy_from_slice(point);
    out[48] = point[0].to_ascii_uppercase();
    Ok(52)
}

pub const IOCTL_MOUNTDEV_QUERY_UNIQUE_ID: u32 = ctl(0x4d, 0, 0);
pub const IOCTL_MOUNTDEV_QUERY_DEVICE_NAME: u32 = ctl(0x4d, 2, 0);
pub const IOCTL_STORAGE_QUERY_PROPERTY: u32 = ctl(0x2d, 0x500, 0);
/// Dispatch a buffered virtual-disk IOCTL using the IRP's single system buffer.
/// `name` is a UTF-16LE device name without a terminator; `unique_id` is present
/// only after conversion into a Mount Manager device. Unknown requests return
/// STATUS_UNRECOGNIZED_VOLUME, allowing other file systems to continue mounting.
pub fn virtual_device_control(
    code: u32,
    input_len: usize,
    output_len: usize,
    system_buffer: &mut [u8],
    sector: u32,
    name: &[u8],
    unique_id: Option<&[u8; 16]>,
) -> Completion {
    let failure = |status| Completion {
        status,
        information: 0,
    };
    if input_len > system_buffer.len() || output_len > system_buffer.len() {
        return failure(INVALID_PARAMETER);
    }
    if code == IOCTL_STORAGE_QUERY_PROPERTY && input_len >= 12 {
        let property = u32::from_le_bytes(system_buffer[..4].try_into().unwrap());
        if property == 6 {
            let query = u32::from_le_bytes(system_buffer[4..8].try_into().unwrap());
            return storage_alignment(query, sector, &mut system_buffer[..output_len]);
        }
    }
    if let Some(id) = unique_id {
        if code == IOCTL_MOUNTDEV_QUERY_DEVICE_NAME {
            return mountdev_reply(name, &mut system_buffer[..output_len]);
        }
        if code == IOCTL_MOUNTDEV_QUERY_UNIQUE_ID {
            return mountdev_reply(id, &mut system_buffer[..output_len]);
        }
    }
    failure(UNRECOGNIZED_VOLUME)
}
