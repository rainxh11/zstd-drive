//! Optional kernel debugger diagnostics. Never log paths, user data or addresses.
use crate::{dispatch, wdk::*};
use winfsp_driver::status::*;
unsafe extern "C" {
    fn DbgPrintEx(component: u32, level: u32, format: *const i8, ...) -> u32;
}
/// # Safety
/// Live driver-owned packet immediately before dispatch/completion.
pub(crate) unsafe fn packet(irp: PIRP, status: Option<Status>) {
    const IHVDRIVER: u32 = 77;
    // SAFETY: the WDK stack is resident and this format takes only ULONGs.
    unsafe {
        let sp = dispatch::stack(irp);
        let level = if status.is_some_and(|s| !s.success()) {
            0u32
        } else {
            3u32
        };
        DbgPrintEx(
            IHVDRIVER,
            level,
            c"WinFsp-Rust major=%02x minor=%02x irql=%u flags=%08x completion=%u status=%08x\n"
                .as_ptr(),
            u32::from((*sp).MajorFunction),
            u32::from((*sp).MinorFunction),
            u32::from(KeGetCurrentIrql()),
            (*irp).Flags,
            u32::from(status.is_some()),
            status.unwrap_or(PENDING).0,
        );
        if status == Some(INSUFFICIENT_RESOURCES) {
            let (mut low, mut high) = (0, 0);
            IoGetStackLimits(&mut low, &mut high);
            let pointer = core::ptr::addr_of!(low).addr() as u64;
            let remaining = if (low..high).contains(&pointer) {
                pointer - low
            } else {
                0
            };
            DbgPrintEx(
                IHVDRIVER,
                0,
                c"WinFsp-Rust insufficient resources, stack remaining=%u\n".as_ptr(),
                remaining as u32,
            );
        }
    }
}
