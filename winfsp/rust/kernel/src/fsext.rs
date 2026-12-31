//! Optional kernel extension ABI from opt/fsext/inc/winfsp/fsext.h.
use crate::{devices::Extension, dispatch, wdk::*};
use core::{
    ptr,
    sync::atomic::{AtomicPtr, Ordering},
};
use winfsp_driver::{control::TRANSACT_INTERNAL, status::*, volume::Params};

#[repr(C)]
pub struct Provider {
    version: u32,
    code: u32,
    bytes: u32,
    init: Option<unsafe extern "C" fn(PDEVICE_OBJECT, *mut Params) -> NTSTATUS>,
    fini: Option<unsafe extern "C" fn(PDEVICE_OBJECT)>,
    expire: Option<unsafe extern "C" fn(PDEVICE_OBJECT, u64)>,
    transact: Option<unsafe extern "C" fn(PDEVICE_OBJECT, PIRP) -> NTSTATUS>,
    offset: u32,
}
const _: () = {
    assert!(size_of::<Provider>() == 56);
    assert!(core::mem::offset_of!(Provider, offset) == 48);
    assert!(size_of::<Extension>().is_multiple_of(8));
};
static PROVIDERS: [AtomicPtr<Provider>; 16] = [const { AtomicPtr::new(ptr::null_mut()) }; 16];
const UNKNOWN: Status = Status(0xc0000034);
fn code(params: &Params) -> u32 {
    let b = params.bytes();
    u32::from_le_bytes([b[480], b[481], b[482], b[483]])
}
pub fn enabled(params: &Params) -> bool {
    code(params) != 0
}
fn registered(id: u32) -> Option<&'static Provider> {
    if id == 0 {
        return None;
    }
    PROVIDERS.iter().find_map(|slot| {
        // SAFETY: providers are resident for the importing driver's lifetime.
        let p = unsafe { slot.load(Ordering::Acquire).as_ref() }?;
        (p.code == id).then_some(p)
    })
}
/// # Safety
/// A kernel provider supplies writable pinned storage, immutable after
/// registration. It must keep all callbacks resident until driver unload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FspFsextProviderRegister(provider: *mut Provider) -> NTSTATUS {
    // SAFETY: caller exclusively owns this provider until publication.
    unsafe {
        let Some(p) = provider.as_mut() else {
            return INVALID_PARAMETER.0 as i32;
        };
        if p.code & 0x3000 != 0x3000
            || p.init.is_none()
            || p.fini.is_none()
            || p.expire.is_none()
            || p.transact.is_none()
            || p.bytes.checked_add(size_of::<Extension>() as u32).is_none()
        {
            return INVALID_PARAMETER.0 as i32;
        }
        p.offset = size_of::<Extension>() as u32;
        let id = p.code;
        for slot in &PROVIDERS {
            match slot.compare_exchange(
                ptr::null_mut(),
                provider,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return 0,
                Err(other) if (*other).code == id => return 0xc0000035u32 as i32,
                Err(_) => {}
            }
        }
        0xc0000189u32 as i32
    }
}
/// Called in the volume creator thread at PASSIVE_LEVEL.
pub fn extra_size(params: &Params) -> Result<u32, Status> {
    let id = code(params);
    if id == 0 {
        return Ok(0);
    }
    if id & 0x3000 != 0x3000 {
        return Err(INVALID_PARAMETER);
    }
    if registered(id).is_none() {
        load(id)?;
    }
    registered(id).map(|p| p.bytes).ok_or(UNKNOWN)
}
/// # Safety
/// Live unpublished volume device with the registered trailing allocation.
pub unsafe fn init(device: PDEVICE_OBJECT, params: &Params) -> Result<(), Status> {
    if !enabled(params) {
        return Ok(());
    }
    let call = registered(code(params))
        .and_then(|p| p.init)
        .ok_or(UNKNOWN)?;
    // The C ABI takes a mutable pointer. Pass an aligned private copy of
    // the negotiated input to leave the validated volume geometry intact.
    // SAFETY: Params is an aligned plain byte array with no drop state.
    let mut local = unsafe { ptr::read(params) };
    // SAFETY: registered callback receives a live, unpublished device.
    let s = unsafe { call(device, &mut local) };
    if s < 0 { Err(Status(s as u32)) } else { Ok(()) }
}
/// # Safety
/// Successful init and all transactions and expiration work drained.
pub unsafe fn fini(device: PDEVICE_OBJECT, params: &Params) {
    if let Some(call) = registered(code(params)).and_then(|p| p.fini) {
        // SAFETY: caller owns finalization before device deletion.
        unsafe {
            call(device);
        }
    }
}
/// # Safety
/// Initialized resident device at PASSIVE_LEVEL with teardown excluded.
pub unsafe fn expire(device: PDEVICE_OBJECT, params: &Params, now: u64) {
    if let Some(call) = registered(code(params)).and_then(|p| p.expire) {
        // SAFETY: caller holds the timer barrier.
        unsafe {
            call(device, now);
        }
    }
}
/// # Safety
/// A live referenced volume dispatch with an exclusively owned packet.
pub unsafe fn transact(
    device: PDEVICE_OBJECT,
    params: &Params,
    irp: PIRP,
    id: u32,
) -> Result<usize, Status> {
    if id != code(params) {
        return Err(INVALID_DEVICE_REQUEST);
    }
    let call = registered(id)
        .and_then(|p| p.transact)
        .ok_or(INVALID_DEVICE_REQUEST)?;
    // SAFETY: callback owns processing, completion remains with dispatch.
    let s = unsafe { call(device, irp) };
    if s < 0 || s == PENDING.0 as i32 {
        return Err(Status(s as u32));
    }
    // SAFETY: synchronous callback returned ownership.
    Ok(unsafe { (*irp).IoStatus.Information as usize })
}

fn unicode(s: &mut [u16]) -> UNICODE_STRING {
    UNICODE_STRING {
        Length: (s.len() * 2) as u16,
        MaximumLength: (s.len() * 2) as u16,
        Buffer: s.as_mut_ptr(),
    }
}
fn value_name(mut id: u32) -> [u16; 8] {
    let mut name = [0u16; 8];
    for n in name.iter_mut().rev() {
        *n = b"0123456789abcdef"[(id & 15) as usize] as u16;
        id >>= 4;
    }
    name
}
fn service(value: &[u16], path: &mut [u16]) -> Result<usize, Status> {
    let value = value.strip_suffix(&[0]).unwrap_or(value);
    if value.is_empty()
        || value.iter().any(|&c| matches!(c, 0..=31 | 47 | 92))
        || matches!(value, [46] | [46, 46])
    {
        return Err(UNKNOWN);
    }
    let mut n = 0;
    for unit in r"\Registry\Machine\System\CurrentControlSet\Services\"
        .encode_utf16()
        .chain(value.iter().copied())
    {
        *path.get_mut(n).ok_or(BUFFER_TOO_SMALL)? = unit;
        n += 1;
    }
    Ok(n)
}
fn load(id: u32) -> Result<(), Status> {
    const KEY: &str = if cfg!(feature = "zstddrive") {
        r"\Registry\Machine\Software\WOW6432Node\ZstdDrive\Fsext"
    } else {
        r"\Registry\Machine\Software\WOW6432Node\WinFsp\Fsext"
    };
    let mut path = [0u16; 192];
    for (ch, byte) in path.iter_mut().zip(KEY.bytes()) {
        *ch = byte.into();
    }
    let mut key_name = unicode(&mut path[..KEY.len()]);
    let mut name = value_name(id);
    let mut attr = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: ptr::null_mut(),
        ObjectName: &mut key_name,
        Attributes: 0x240,
        SecurityDescriptor: ptr::null_mut(),
        SecurityQualityOfService: ptr::null_mut(),
    };
    let mut key = ptr::null_mut();
    // SAFETY: read one REG_SZ under the machine provider key. Load only
    // the registered service name, never a path supplied by a volume.
    unsafe {
        let status = ZwOpenKey(&mut key, 1, &mut attr);
        if status < 0 {
            return Err(Status(status as u32));
        }
        #[repr(C)]
        struct Value {
            title: u32,
            kind: u32,
            size: u32,
            data: [u16; 128],
        }
        let mut result: Value = core::mem::zeroed();
        let mut len = 0;
        let status = ZwQueryValueKey(
            key,
            &mut unicode(&mut name),
            _KEY_VALUE_INFORMATION_CLASS_KeyValuePartialInformation,
            ptr::addr_of_mut!(result).cast(),
            size_of::<Value>() as u32,
            &mut len,
        );
        ZwClose(key);
        if status < 0 {
            return Err(Status(status as u32));
        }
        if result.kind != 1 || result.size & 1 != 0 || result.size > len.saturating_sub(12) {
            return Err(UNKNOWN);
        }
        let value = result.data.get(..result.size as usize / 2).ok_or(UNKNOWN)?;
        let n = service(value, &mut path)?;
        let status = ZwLoadDriver(&mut unicode(&mut path[..n]));
        if status < 0 && status as u32 != 0xc000010e {
            return Err(Status(status as u32));
        }
        Ok(())
    }
}
/// # Safety
/// Kernel callers retain the control file and complete response bytes
/// throughout this synchronous transaction. Special kernel APCs are enabled.
#[cfg_attr(not(test), unsafe(no_mangle))]
#[allow(non_snake_case)]
pub unsafe extern "C" fn FspFsextProviderTransact(
    mut device: PDEVICE_OBJECT,
    file: PFILE_OBJECT,
    response: *mut u8,
    request: *mut PVOID,
) -> NTSTATUS {
    if file.is_null() {
        return INVALID_PARAMETER.0 as i32;
    }
    // SAFETY: trusted provider supplies the typed packet and output pointer.
    unsafe {
        if !request.is_null() {
            *request = ptr::null_mut();
        }
        if device.is_null() {
            device = IoGetRelatedDeviceObject(file);
        }
        let input = if response.is_null() {
            0
        } else {
            response.add(2).cast::<u16>().read_unaligned() as u32
        };
        let output = if request.is_null() {
            0
        } else {
            size_of::<PVOID>() as u32
        };
        let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
        let mut event: KEVENT = core::mem::zeroed();
        KeInitializeEvent(&mut event, _EVENT_TYPE_NotificationEvent, 0);
        let irp = IoBuildDeviceIoControlRequest(
            TRANSACT_INTERNAL,
            device,
            response.cast(),
            input,
            request.cast(),
            output,
            0,
            &mut event,
            &mut io,
        );
        if irp.is_null() {
            return INSUFFICIENT_RESOURCES.0 as i32;
        }
        (*irp).Flags |= IRP_SYNCHRONOUS_API;
        let stack = dispatch::stack(irp).sub(1);
        (*stack).MajorFunction = IRP_MJ_FILE_SYSTEM_CONTROL as u8;
        (*stack).MinorFunction = 0;
        (*stack).FileObject = file;
        let status = IofCallDriver(device, irp);
        if status == PENDING.0 as i32 {
            KeWaitForSingleObject(
                ptr::addr_of_mut!(event).cast(),
                _KWAIT_REASON_Executive,
                0,
                0,
                ptr::null_mut(),
            );
            return io.__bindgen_anon_1.Status;
        }
        status
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_name_and_control_code() {
        assert!(
            value_name(0xabcdef12)
                .into_iter()
                .eq("abcdef12".encode_utf16())
        );
        let mut dst = [0; 192];
        for bad in [&[][..], &[0], &[46, 46], &[97, 92, 98], &[97, 0, 98]] {
            assert_eq!(service(bad, &mut dst), Err(UNKNOWN));
        }
        let len = service(&[97, 98, 0], &mut dst).unwrap();
        assert!(
            dst[..len]
                .iter()
                .copied()
                .eq(r"\Registry\Machine\System\CurrentControlSet\Services\ab".encode_utf16())
        );
    }
}
