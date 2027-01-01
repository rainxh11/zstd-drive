use anyhow::{Result, ensure};
use std::{
    ffi::OsStr,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, OwnedHandle},
    },
    ptr::null,
};
use windows_registry::CURRENT_USER;
use windows_sys::Win32::UI::{
    Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
        SHChangeNotify, SHELLEXECUTEINFOW, ShellExecuteExW,
    },
    WindowsAndMessaging::SW_HIDE,
};

const KEY: &str = r"Software\Classes\Directory\shell\ZstdDrive030";
pub fn installed() -> bool {
    CURRENT_USER.open(format!(r"{KEY}\command")).is_ok()
}
pub fn integration(enable: bool) -> Result<()> {
    if enable {
        let exe = std::env::current_exe()?;
        let verb = CURRENT_USER.create(KEY)?;
        verb.set_string("", "Zstd Compressable")?;
        verb.set_string("Icon", format!(r#""{}",0"#, exe.display()))?;
        verb.create("command")?
            .set_string("", format!(r#""{}" --flag "%1""#, exe.display()))?;
    } else if CURRENT_USER.open(KEY).is_ok() {
        CURRENT_USER.remove_tree(KEY)?;
    }
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }
    Ok(())
}

use crate::engine::{self, Action, Bench};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{
        Memory::*,
        Threading::{INFINITE, WaitForSingleObject},
    },
};

// A one-shot UAC command, never a resident process. A private mapping returns
// the result (including benchmark rows) without command/status files.
type Reply = std::result::Result<Vec<Bench>, String>;
const CAP: usize = 64 * 1024;
struct Exchange {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    _handle: OwnedHandle,
}
impl Drop for Exchange {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view);
        }
    }
}
impl Exchange {
    fn open(id: &str, create: bool) -> Result<Self> {
        ensure!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
        let name = format!(r"Local\ZstdDrive.Command.{id}")
            .encode_utf16()
            .chain([0])
            .collect::<Vec<_>>();
        unsafe {
            let h = if create {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE,
                    0,
                    CAP as u32,
                    name.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_WRITE, 0, name.as_ptr())
            };
            if h.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let handle = OwnedHandle::from_raw_handle(h);
            let view = MapViewOfFile(h, FILE_MAP_WRITE, 0, 0, CAP);
            if view.Value.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self {
                view,
                _handle: handle,
            })
        }
    }
    fn send(&self, value: &impl serde::Serialize) -> Result<()> {
        let b = serde_json::to_vec(value)?;
        ensure!(b.len() <= CAP - 4);
        unsafe {
            let p = self.view.Value.cast::<u8>();
            std::ptr::copy_nonoverlapping(b.as_ptr(), p.add(4), b.len());
            p.cast::<u32>().write_volatile(b.len() as u32);
        }
        Ok(())
    }
    fn read<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        unsafe {
            let p = self.view.Value.cast::<u8>();
            let n = p.cast::<u32>().read_volatile() as usize;
            ensure!(n <= CAP - 4);
            let mut b = vec![0; n];
            std::ptr::copy_nonoverlapping(p.add(4), b.as_mut_ptr(), n);
            Ok(serde_json::from_slice(&b)?)
        }
    }
}
pub fn dispatch(id: &str) -> Result<()> {
    let channel = Exchange::open(id, false)?;
    let reply: Reply =
        engine::execute(&crate::policy::dir()?, channel.read()?).map_err(|e| format!("{e:#}"));
    channel.send(&reply)
}
pub fn command(action: Action) -> Result<Vec<Bench>> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("{e}"))?;
    let id = format!("{:032x}", u128::from_le_bytes(nonce));
    let channel = Exchange::open(&id, true)?;
    channel.send(&action)?;
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<_>>();
    let exe = wide(std::env::current_exe()?.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let args = wide(OsStr::new(&format!("--control {id}")));
    unsafe {
        let mut launch = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: exe.as_ptr(),
            lpParameters: args.as_ptr(),
            nShow: SW_HIDE,
            ..Default::default()
        };
        if ShellExecuteExW(&mut launch) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(!launch.hProcess.is_null());
        let _handle = OwnedHandle::from_raw_handle(launch.hProcess);
        ensure!(WaitForSingleObject(launch.hProcess, INFINITE) == WAIT_OBJECT_0);
    }
    channel.read::<Reply>()?.map_err(anyhow::Error::msg)
}
