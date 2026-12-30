//! x64 Windows ABI integration for winfsp-driver. No C code is compiled here.
#![no_std]
// WDM cannot unwind a Rust panic through the I/O manager. Follow the
// Microsoft windows-drivers-rs WDM panic convention. This is a last resort
// for broken internal invariants. All ordinary failures return NTSTATUS.
#[cfg(all(feature = "image", not(test)))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    let (file, bytes, line, column) = info.location().map_or((0, 0, 0, 0), |p| {
        (
            p.file().as_ptr().addr() as u64,
            p.file().len() as u64,
            p.line() as u64,
            p.column() as u64,
        )
    });
    // SAFETY: non-returning kernel panic path, valid at any IRQL.
    unsafe { wdk::KeBugCheckEx(u32::from_be_bytes(*b"RPNC"), file, bytes, line, column) }
}
pub mod devices;
pub mod dispatch;
pub mod file;
pub mod memory;
pub mod mount;
pub mod queue;
pub mod resources;
pub mod seh;
#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unused,
    improper_ctypes,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes,
    clippy::all,
    clippy::undocumented_unsafe_blocks
)]
pub mod wdk {
    include!(concat!(env!("OUT_DIR"), "/wdk.rs"));
}

const _: () = {
    assert!(size_of::<wdk::IRP>() == size_of::<winfsp_driver::irp::Irp>());
    assert!(align_of::<wdk::IRP>() == align_of::<winfsp_driver::irp::Irp>());
    assert!(size_of::<wdk::IO_STACK_LOCATION>() == 72);
    assert!(size_of::<wdk::UNICODE_STRING>() == 16);
};
pub mod cache;
pub mod create;
pub mod directory;
pub mod driver;
pub mod ea;
#[cfg(not(test))]
pub mod entry;
pub mod fastopen;
pub mod flush;
pub mod fsctl;
pub mod fsext;
pub mod information;
pub mod metacache;
#[cfg(not(test))]
pub mod metadata;
mod ownership;
pub mod posix;
pub mod readwrite;
pub mod rename;
pub mod reparse;
mod routes;
pub mod timer;
#[cfg(all(not(test), feature = "trace"))]
mod trace;
pub mod transport;
pub mod volinfo;
pub mod volume;
