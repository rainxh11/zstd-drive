use std::ffi::c_void;
use windows_sys::Win32::Foundation::*;
use winfsp::{filesystem::*, host::*, *};
const CONTENT: &[u8] = b"50LAB ZDrive\r\n";
struct Probe(Vec<u8>);

fn lookup(name: &U16CStr) -> Result<bool> {
    match name.to_string_lossy().to_ascii_lowercase().as_str() {
        "\\" => Ok(true),
        "\\hello.txt" => Ok(false),
        _ => Err(FspError::NTSTATUS(STATUS_OBJECT_NAME_NOT_FOUND)),
    }
}
fn info(dir: bool, f: &mut FileInfo) {
    f.file_attributes = if dir { 16 } else { 1 };
    f.index_number = if dir { 1 } else { 2 };
    f.file_size = if dir { 0 } else { CONTENT.len() as u64 };
    f.allocation_size = if dir { 0 } else { 4096 };
}
pub fn copy_sd(sd: &[u8], out: Option<&mut [c_void]>) -> Result<u64> {
    if let Some(dst) = out {
        if dst.len() < sd.len() {
            return Err(FspError::NTSTATUS(STATUS_BUFFER_OVERFLOW));
        }
        // SAFETY: WinFsp provides a mutable byte buffer and the size was checked above.
        unsafe { std::ptr::copy_nonoverlapping(sd.as_ptr(), dst.as_mut_ptr().cast(), sd.len()) };
    }
    Ok(sd.len() as u64)
}
impl FileSystemContext for Probe {
    type FileContext = bool;
    fn get_security_by_name(
        &self,
        n: &U16CStr,
        b: Option<&mut [c_void]>,
        _: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> Result<FileSecurity> {
        Ok(FileSecurity {
            reparse: false,
            attributes: if lookup(n)? { 16 } else { 1 },
            sz_security_descriptor: copy_sd(&self.0, b)?,
        })
    }
    fn get_security(&self, _: &bool, b: Option<&mut [c_void]>) -> Result<u64> {
        copy_sd(&self.0, b)
    }
    fn open(&self, n: &U16CStr, _: u32, _: u32, f: &mut OpenFileInfo) -> Result<bool> {
        let dir = lookup(n)?;
        info(dir, f.as_mut());
        Ok(dir)
    }
    fn close(&self, _: bool) {}
    fn get_file_info(&self, d: &bool, f: &mut FileInfo) -> Result<()> {
        info(*d, f);
        Ok(())
    }
    fn read(&self, d: &bool, b: &mut [u8], off: u64) -> Result<u32> {
        if *d {
            return Err(FspError::NTSTATUS(STATUS_FILE_IS_A_DIRECTORY));
        }
        if off >= CONTENT.len() as u64 {
            return Err(FspError::NTSTATUS(STATUS_END_OF_FILE));
        }
        let src = &CONTENT[off as usize..];
        let n = src.len().min(b.len());
        b[..n].copy_from_slice(&src[..n]);
        Ok(n as u32)
    }
    fn read_directory(
        &self,
        _: &bool,
        _: Option<&U16CStr>,
        m: DirMarker,
        b: &mut [u8],
    ) -> Result<u32> {
        let mut n = 0;
        if m.is_none() {
            let mut e = DirInfo::<255>::new();
            info(false, e.file_info_mut());
            e.set_name("hello.txt")?;
            if !e.append_to_buffer(b, &mut n) {
                return Ok(n);
            }
        }
        DirInfo::<255>::finalize_buffer(b, &mut n);
        Ok(n)
    }
    fn get_volume_info(&self, v: &mut VolumeInfo) -> Result<()> {
        v.total_size = 4096;
        v.free_size = 0;
        v.set_volume_label("ZDriveProbe");
        Ok(())
    }
}
pub fn params() -> VolumeParams {
    let mut p = VolumeParams::new();
    p.filesystem_name("ZDrive")
        .sector_size(512)
        .sectors_per_allocation_unit(8)
        .max_component_length(255)
        .unicode_on_disk(true)
        .case_preserved_names(true)
        .case_sensitive_search(false)
        .file_info_timeout(0);
    p
}
pub fn run(d: String) -> anyhow::Result<()> {
    let mut p = params();
    p.read_only_volume(true);
    let mut host = FileSystemHost::<Probe>::new(p, Probe(zd_platform::descriptor(false)?))?;
    host.mount(d)?;
    host.start()?;
    println!("ready");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    host.unmount();
    host.stop();
    Ok(())
}
