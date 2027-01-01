#![no_std]
// All FFI entry points run under Filter Manager's callback lifetime guarantees.
#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    improper_ctypes,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes,
    clippy::all
)]
mod wdk {
    include!(concat!(env!("OUT_DIR"), "/wdk.rs"));
}
use core::{
    mem::{size_of, zeroed},
    ptr::{addr_of_mut, null_mut},
    sync::atomic::{AtomicUsize, Ordering},
};
mod cache;
extern crate alloc;
mod codec;
mod control;
mod disk;
mod index;
mod jobs;
mod retry;
use disk::{BAD, INVALID, KResult, OOM, bytes, reserve};
mod io;
use wdk::*;
use zd_wire::*;

static mut FILTER: PFLT_FILTER = null_mut();
static mut SERVER: PFLT_PORT = null_mut();
static mut CLIENT: PFLT_PORT = null_mut();
unsafe extern "C" {
    fn zd_start() -> i32;
    fn zd_stop();
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { KeBugCheckEx(0xe25a4403, 0, 0, 0, 0) }
}

unsafe extern "C" fn setup(_: PCFLT_RELATED_OBJECTS, flags: u32, device: u32, fs: i32) -> i32 {
    if flags & 2 != 0
        && device == FILE_DEVICE_DISK_FILE_SYSTEM
        && fs == _FLT_FILESYSTEM_TYPE_FLT_FSTYPE_NTFS
    {
        0
    } else {
        0xc01c000fu32 as i32
    } // STATUS_FLT_DO_NOT_ATTACH
}
unsafe extern "C" fn connect(
    port: PFLT_PORT,
    _: PVOID,
    _: PVOID,
    _: u32,
    cookie: *mut PVOID,
) -> i32 {
    // MaxConnections=1, default descriptor grants access to SYSTEM and admins.
    unsafe {
        *cookie = null_mut();
        CLIENT = port;
    }
    0
}
unsafe extern "C" fn disconnect(_: PVOID) {
    unsafe { FltCloseClientPort(FILTER, addr_of_mut!(CLIENT)) }
}
unsafe extern "C" fn unload(_: u32) -> i32 {
    if !io::begin_unload() {
        return 0xc000009eu32 as i32;
    }
    unsafe {
        FltCloseCommunicationPort(SERVER);
        FltCloseClientPort(FILTER, addr_of_mut!(CLIENT));
        control::shutdown();
        zd_stop();
        FltUnregisterFilter(FILTER);
        jobs::release();
    }
    codec::drain();
    cache::shutdown();
    0
}

unsafe extern "C" fn cleanup(
    data: PFLT_CALLBACK_DATA,
    objects: PCFLT_RELATED_OBJECTS,
    _: *mut PVOID,
) -> i32 {
    unsafe {
        let file = (*objects).FileObject;
        if !file.is_null() && KeGetCurrentIrql() == 0 && io::close(objects) {
            return 1;
        }
        if jobs::active()
            && !file.is_null()
            && (*file).DeletePending == 0
            && (*file).Flags & 0x1000 != 0
            && KeGetCurrentIrql() == 0
        {
            let mut name = null_mut();
            if FltGetFileNameInformation(
                data,
                FLT_FILE_NAME_OPENED | FLT_FILE_NAME_QUERY_DEFAULT,
                &mut name,
            ) >= 0
            {
                io::hint(name);
                FltReleaseFileNameInformation(name);
            }
        }
    }
    1 // FLT_PREOP_SUCCESS_NO_CALLBACK
}
unsafe extern "C" fn create(
    data: PFLT_CALLBACK_DATA,
    _: PCFLT_RELATED_OBJECTS,
    ctx: *mut PVOID,
) -> i32 {
    unsafe {
        let opts = (*(*data).Iopb).Parameters.Create.Options;
        if opts & (FILE_OPEN_REPARSE_POINT | FILE_DIRECTORY_FILE | FILE_OPEN_BY_FILE_ID) != 0 {
            return 1;
        }
        let mut name = null_mut();
        if FltGetFileNameInformation(
            data,
            FLT_FILE_NAME_OPENED | FLT_FILE_NAME_QUERY_DEFAULT,
            &mut name,
        ) < 0
        {
            return 1;
        }
        *ctx = name.cast();
    }
    0 // FLT_PREOP_SUCCESS_WITH_CALLBACK
}
unsafe extern "C" fn opened(
    data: PFLT_CALLBACK_DATA,
    objects: PCFLT_RELATED_OBJECTS,
    ctx: PVOID,
    flags: u32,
) -> i32 {
    unsafe {
        let tag = (*data).TagData;
        if flags & 1 == 0
            && (*data).IoStatus.__bindgen_anon_1.Status == 0x104
            && !tag.is_null()
            && (*tag).FileTag == TAG
            && (*tag).UnparsedNameLength == 0
            && (*tag).TagDataLength as usize >= PAYLOAD_BYTES
            && core::ptr::read_unaligned(
                core::ptr::addr_of!((*tag).__bindgen_anon_1.GenericGUIDReparseBuffer.TagGuid)
                    .cast::<[u8; 16]>(),
            ) == GUID
            && KeGetCurrentIrql() == 0
            && (*(*objects).FileObject).Flags & FO_FILE_OPEN_CANCELLED == 0
        {
            io::open(data, objects, ctx.cast());
        }
        FltReleaseFileNameInformation(ctx.cast());
    }
    0
}
const fn op(
    major: u8,
    pre: PFLT_PRE_OPERATION_CALLBACK,
    post: PFLT_POST_OPERATION_CALLBACK,
) -> FLT_OPERATION_REGISTRATION {
    FLT_OPERATION_REGISTRATION {
        MajorFunction: major,
        Flags: 0,
        PreOperation: pre,
        PostOperation: post,
        Reserved1: null_mut(),
    }
}
static mut OPS: [FLT_OPERATION_REGISTRATION; 10] = [
    op(IRP_MJ_CREATE as u8, Some(create), Some(opened)),
    op(IRP_MJ_CLEANUP as u8, Some(cleanup), None),
    op(IRP_MJ_READ as u8, Some(io::dispatch), None),
    op(IRP_MJ_WRITE as u8, Some(io::dispatch), None),
    op(IRP_MJ_SET_INFORMATION as u8, Some(io::dispatch), None),
    op(255, Some(io::dispatch), None), // acquire for section synchronization
    op(241, Some(io::dispatch), None), // MDL read
    op(239, Some(io::dispatch), None), // prepare MDL write
    op(IRP_MJ_FILE_SYSTEM_CONTROL as u8, Some(io::dispatch), None),
    op(0x80, None, None),
];

/// # Safety
/// Invoked once by the x64 Windows kernel with the driver's object and registry path.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DriverEntry(driver: PDRIVER_OBJECT, _path: PUNICODE_STRING) -> i32 {
    unsafe {
        let reg = FLT_REGISTRATION {
            Size: size_of::<FLT_REGISTRATION>() as u16,
            Version: FLT_REGISTRATION_VERSION as u16,
            ContextRegistration: core::ptr::addr_of!(io::CONTEXTS).cast(),
            OperationRegistration: core::ptr::addr_of!(OPS).cast(),
            FilterUnloadCallback: Some(unload),
            InstanceSetupCallback: Some(setup),
            InstanceTeardownStartCallback: Some(cache::detached),
            ..zeroed()
        };
        let mut status = FltRegisterFilter(driver, &reg, addr_of_mut!(FILTER));
        if status < 0 {
            return status;
        }
        status = zd_start();
        if status < 0 {
            FltUnregisterFilter(FILTER);
            return status;
        }
        let mut sd = null_mut();
        status = FltBuildDefaultSecurityDescriptor(&mut sd, FLT_PORT_ALL_ACCESS);
        if status >= 0 {
            let mut buf = [0u16; PORT.len() + 1];
            for (ch, b) in buf.iter_mut().zip(PORT.bytes()) {
                *ch = b as u16
            }
            let mut name = zeroed();
            RtlInitUnicodeString(&mut name, buf.as_ptr());
            let mut attrs = OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                Attributes: OBJ_KERNEL_HANDLE | OBJ_CASE_INSENSITIVE,
                ObjectName: &mut name,
                SecurityDescriptor: sd,
                ..zeroed()
            };
            status = FltCreateCommunicationPort(
                FILTER,
                addr_of_mut!(SERVER),
                &mut attrs,
                null_mut(),
                Some(connect),
                Some(disconnect),
                Some(control::message),
                1,
            );
            FltFreeSecurityDescriptor(sd);
            if status >= 0 {
                status = FltStartFiltering(FILTER);
                if status < 0 {
                    FltCloseCommunicationPort(SERVER)
                }
            }
        }
        if status < 0 {
            zd_stop();
            FltUnregisterFilter(FILTER)
        }

        status
    }
}
