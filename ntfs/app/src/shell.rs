use anyhow::{Result, ensure};
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path, ptr::null};
use windows_registry::CURRENT_USER;
use windows_sys::Win32::UI::{
    Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellExecuteW},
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
pub fn start(dir: &Path) -> Result<()> {
    let w = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<_>>();
    let exe = std::env::current_exe()?;
    let args = format!(r#"--serve "{}""#, dir.display());
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w("runas".as_ref()).as_ptr(),
            w(exe.as_os_str()).as_ptr(),
            w(args.as_ref()).as_ptr(),
            null(),
            SW_HIDE,
        )
    };
    ensure!(
        result as usize > 32,
        "Administrator approval is required to install or start ZdFilter and connect."
    );
    Ok(())
}
