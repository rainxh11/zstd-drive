//! One read-only mapping per dashboard. Connected refreshes only load memory.
use crate::engine::Stats;
use anyhow::Result;
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::atomic::{AtomicU64, Ordering, fence},
};
use windows_sys::Win32::System::Memory::*;
use zd_wire::{Counters, VIEW_BYTES, VIEW_NAME};
pub struct View {
    addr: MEMORY_MAPPED_VIEW_ADDRESS,
    _handle: OwnedHandle,
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.addr);
        }
    }
}
impl View {
    #[cfg(test)]
    pub fn fixture() -> Self {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                VIEW_BYTES as u32,
                std::ptr::null(),
            );
            assert!(!h.is_null());
            let handle = OwnedHandle::from_raw_handle(h);
            let addr = MapViewOfFile(h, FILE_MAP_READ, 0, 0, VIEW_BYTES);
            assert!(!addr.Value.is_null());
            Self {
                addr,
                _handle: handle,
            }
        }
    }
    #[cfg(test)]
    pub fn simulate_publication(&self, generation: u64, counters: Counters) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            let writer = MapViewOfFile(
                self._handle.as_raw_handle(),
                FILE_MAP_WRITE,
                0,
                0,
                VIEW_BYTES,
            );
            assert!(!writer.Value.is_null());
            let p = writer.Value.cast::<u8>();
            p.add(8).cast::<Counters>().write_volatile(counters);
            (*p.cast::<AtomicU64>()).store(generation, Ordering::Release);
            UnmapViewOfFile(writer);
        }
    }
    pub fn reader() -> Result<Self> {
        let name = VIEW_NAME.encode_utf16().chain([0]).collect::<Vec<_>>();
        unsafe {
            let h = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
            if h.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let handle = OwnedHandle::from_raw_handle(h);
            let addr = MapViewOfFile(h, FILE_MAP_READ, 0, 0, VIEW_BYTES);
            if addr.Value.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self {
                addr,
                _handle: handle,
            })
        }
    }
    pub fn read(&self) -> Option<Stats> {
        let p = self.addr.Value.cast::<u8>();
        unsafe {
            let seq = &*p.cast::<AtomicU64>();
            let before = seq.load(Ordering::Acquire);
            if before == 0 || before & 1 != 0 {
                return None;
            }
            let c = p.add(8).cast::<Counters>().read_volatile();
            fence(Ordering::Acquire);
            if before != seq.load(Ordering::Relaxed) {
                return None;
            }
            Some(Stats {
                policy_id: c.policy_id,
                heartbeat: c.heartbeat,
                cache: c.cache.into(),
                active: c.active as usize,
                packed: c.packed,
                recalled: c.recalled,
                input: c.input,
                stored: c.stored,
                output: c.output,
                pack_secs: c.pack_ticks as f64 / 1e7,
                read_secs: c.read_ticks as f64 / 1e7,
                errors: c.errors,
                last_error: if c.last_status == 0 {
                    String::new()
                } else {
                    format!("NTSTATUS {:#010x}", c.last_status)
                },
                task: match c.task as u32 {
                    zd_wire::SCAN => "Compressing folders",
                    zd_wire::RESTORE => "Restoring files",
                    _ => "",
                }
                .into(),
                benchmark: Vec::new(),
                hints: c.hints,
                reads: c.reads,
                writes: c.writes,
                changed: c.changed,
                file_write_bytes: c.file_write_bytes,
                rejected_files: c.rejected_files,
                scans_finished: c.scans_finished,
                deferred: c.deferred,
                retry_attempts: c.retry_attempts,
                retry_dropped: c.retry_dropped,
            })
        }
    }
}
