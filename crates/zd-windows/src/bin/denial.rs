#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use windows_sys::Win32::{Security::*, System::Threading::*};
    let path = std::env::args_os().nth(1).expect("test file");
    std::fs::File::open(&path)?;
    let name = path.to_string_lossy();
    let mut buf = [0u16; 32768];
    // SAFETY: the validated drive name is terminated and the output array lives through the call.
    let n = unsafe {
        windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW(
            zd_platform::wide(zd_platform::drive(&name[..2])?).as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    };
    anyhow::ensure!(n > 0, "missing mapping");
    let target = String::from_utf16(buf.split(|&x| x == 0).next().unwrap())?;
    let path = format!(r"\\?\GLOBALROOT{target}{}", &name[2..]);
    std::fs::File::open(&path)?;
    // SAFETY: restrict only this short-lived test thread and revert before checking the result.
    let result = unsafe {
        anyhow::ensure!(
            ImpersonateAnonymousToken(GetCurrentThread()) != 0,
            "anonymous token unavailable"
        );
        let r = std::fs::File::open(path);
        anyhow::ensure!(RevertToSelf() != 0, "cannot revert test token");
        r
    };
    anyhow::ensure!(
        matches!(result,Err(ref e) if e.kind()==std::io::ErrorKind::PermissionDenied),
        "expected access denied, received {result:?}"
    );
    Ok(())
}
#[cfg(not(windows))]
fn main() {}
