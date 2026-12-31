//! The only elevated operation is installing or removing this build's fixed
//! driver. No filename, registry key or service name comes from the caller.
use super::{from_sddl, is_elevated, ok, wide};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs, io,
    path::{Path, PathBuf},
    ptr::null,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::DACL_SECURITY_INFORMATION,
    System::{Services::*, SystemInformation::GetSystemDirectoryW, Threading::*},
    UI::Shell::*,
};
#[path = "kit.rs"]
mod kit;
const SERVICE: &str = "ZstdDrive";
const BUNDLED: &str = env!("ZDRIVE_BUNDLED");
const IMAGE_HASH: &str = env!("ZDRIVE_IMAGE_HASH");
const POLICY: &str = "Windows blocked the test-signed ZstdDrive driver. To use it in a dedicated test VM, disable Secure Boot in that VM and enable Windows test signing, then restart and reopen ZstdDrive. These settings weaken boot protection and may trigger BitLocker recovery. For normal use, leave Secure Boot on and test signing off. Offline recovery still works. ZstdDrive never changes boot settings.";
const NO_KIT: &str = "This build has no bundled driver. Use the complete x64 release.";
const ACCESS: u32 = SERVICE_QUERY_STATUS | SERVICE_START;
const REMOVE: u32 = 0x10000;
const WRITE_ACL: u32 = 0x40000;

struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns a non-null SCM handle.
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
impl Service {
    fn new(h: SC_HANDLE) -> io::Result<Self> {
        if h.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }
    fn manager(create: bool) -> Result<Self> {
        // SAFETY: null selects the local database.
        Ok(Self::new(unsafe {
            OpenSCManagerW(
                null(),
                null(),
                if create {
                    SC_MANAGER_CREATE_SERVICE | SC_MANAGER_CONNECT
                } else {
                    SC_MANAGER_CONNECT
                },
            )
        })?)
    }
    fn find(&self, rights: u32) -> Result<Option<Self>> {
        ensure!(BUNDLED == "true", NO_KIT);
        // SAFETY: the terminated service name is alive during the call.
        match Self::new(unsafe { OpenServiceW(self.0, wide(SERVICE).as_ptr(), rights) }) {
            Ok(service) => Ok(Some(service)),
            Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn status(&self) -> Result<u32> {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: valid service handle and writable output.
        unsafe {
            ok(QueryServiceStatus(self.0, &mut status))?;
        }
        ensure!(
            status.dwServiceType == SERVICE_FILE_SYSTEM_DRIVER,
            "Unexpected driver service type"
        );
        Ok(status.dwCurrentState)
    }
    fn start(&self) -> Result<()> {
        if self.status()? == SERVICE_STOPPED {
            // SAFETY: this service needs no startup arguments.
            if unsafe { StartServiceW(self.0, 0, null()) } == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
                    return Err(err.into());
                }
            }
        }
        for _ in 0..100 {
            match self.status()? {
                SERVICE_RUNNING => return Ok(()),
                SERVICE_START_PENDING => std::thread::sleep(Duration::from_millis(100)),
                _ => bail!("The ZstdDrive filesystem driver stopped during startup."),
            }
        }
        bail!("The ZstdDrive filesystem driver did not start within ten seconds.")
    }
}

fn image_path() -> Result<PathBuf> {
    ensure!(BUNDLED == "true", NO_KIT);
    let mut dir = [0u16; 512];
    // SAFETY: Windows supplies a trusted system directory, no user environment expansion.
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    ensure!(
        n > 0 && n < dir.len(),
        "Cannot locate Windows system directory"
    );
    Ok(PathBuf::from(String::from_utf16(&dir[..n])?)
        .join("drivers")
        .join("ZstdDrive.sys"))
}
fn native_path(path: &Path) -> String {
    format!(r"\??\{}", path.display())
}
fn verify_image(path: &Path) -> Result<()> {
    let data = fs::read(path).context("Cannot read the installed ZstdDrive driver")?;
    ensure!(
        kit::digest(&data) == IMAGE_HASH,
        "Driver checksum mismatch. Remove the stopped driver with its original package before upgrading."
    );
    Ok(())
}
fn verify_service() -> Result<()> {
    let path = image_path()?;
    let key = windows_registry::LOCAL_MACHINE
        .open(format!(r"SYSTEM\CurrentControlSet\Services\{}", SERVICE))?;
    ensure!(
        key.get_string("ImagePath")?
            .eq_ignore_ascii_case(&native_path(&path)),
        "Unexpected driver service path. Refusing to change another installation."
    );
    verify_image(&path)
}
fn runtime_files(dir: &Path) -> Result<PathBuf> {
    ensure!(BUNDLED == "true", NO_KIT);
    let dll = dir.join(r"driver\winfsp-x64.dll");
    ensure!(
        kit::digest(&fs::read(&dll).context("Missing bundled user-mode library")?)
            == env!("ZDRIVE_RUNTIME_HASH"),
        "Bundled user-mode library checksum mismatch"
    );
    Ok(dll)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverStatus {
    Missing,
    Stopped,
    Running,
}

pub fn driver_status() -> Result<DriverStatus> {
    query_driver(false)
}

fn running(start: bool) -> Result<bool> {
    Ok(query_driver(start)? == DriverStatus::Running)
}

fn query_driver(start: bool) -> Result<DriverStatus> {
    let Some(service) =
        Service::manager(false)?.find(if start { ACCESS } else { SERVICE_QUERY_STATUS })?
    else {
        return Ok(DriverStatus::Missing);
    };
    verify_service()?;
    if start {
        service.start()?;
    }
    match service.status()? {
        SERVICE_RUNNING => Ok(DriverStatus::Running),
        SERVICE_STOPPED => Ok(DriverStatus::Stopped),
        _ => bail!("Driver service is changing state. Refresh in a moment."),
    }
}
pub fn verify_driver_kit(dir: &Path) -> Result<()> {
    let dll = runtime_files(dir)?;
    let path = dll.with_file_name("zstddrive.sys");
    verify_image(&path)?;
    ensure!(
        fs::read_to_string(path.with_file_name("driver.sha256"))? == IMAGE_HASH,
        "This application and driver kit are from different builds."
    );
    Ok(())
}
pub fn driver_installed() -> bool {
    running(false).unwrap_or(false)
}
pub fn runtime_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dll = runtime_files(exe.parent().context("Missing application directory")?)?;
    ensure!(
        running(true).map_err(describe_error)?,
        "Install the Rust filesystem driver in ZstdDrive Settings. Offline tools remain available."
    );
    Ok(dll)
}
fn describe_error(err: anyhow::Error) -> anyhow::Error {
    match err
        .downcast_ref::<io::Error>()
        .and_then(|e| e.raw_os_error())
        .map(|n| n as u32)
    {
        Some(ERROR_INVALID_IMAGE_HASH | ERROR_DRIVER_BLOCKED) => err.context(POLICY),
        Some(ERROR_CANCELLED) => {
            err.context("Driver installation was canceled. Retry in Settings.")
        }
        Some(ERROR_ACCESS_DENIED) => {
            err.context("Administrator permission is required to install the filesystem driver.")
        }
        _ => err,
    }
}

/// Called only by the small, separately elevated maintenance executable.
pub fn manage_driver(remove: bool) -> Result<()> {
    use std::io::Write;
    let image = include_bytes!(concat!(env!("OUT_DIR"), "/driver.sys"));
    ensure!(BUNDLED == "true" && !image.is_empty(), NO_KIT);
    ensure!(is_elevated(), "Administrator permission is required.");
    let manager = Service::manager(true)?;
    let path = image_path()?;
    if let Some(service) = manager.find(if remove {
        SERVICE_QUERY_STATUS | REMOVE
    } else {
        ACCESS
    })? {
        verify_service()?;
        if !remove {
            return service.start();
        }
        ensure!(
            service.status()? == SERVICE_STOPPED,
            "Close ZstdDrive, restart Windows with app auto-start off, then remove the stopped driver."
        );
        // SAFETY: we matched the exact registered image and its digest above.
        unsafe {
            ok(DeleteService(service.0))?;
        }
        drop(service);
        fs::remove_file(path)?;
        return Ok(());
    }
    if remove {
        return Ok(());
    }
    let fresh = match fs::File::create_new(&path) {
        Ok(mut out) => {
            let result = out.write_all(image).and_then(|_| out.sync_all());
            drop(out);
            if let Err(e) = result {
                let _ = fs::remove_file(&path);
                return Err(e.into());
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            verify_image(&path)?;
            false
        }
        Err(e) => return Err(e.into()),
    };
    let result = (|| {
        // Only administrators and SYSTEM can modify the service. The user DLL
        // opens it with START and QUERY_STATUS even while it is running.
        let sd = from_sddl("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;LCRP;;;AU)".to_owned())?;
        // SAFETY: fixed NUL-terminated names and a demand-start kernel path.
        let service = Service::new(unsafe {
            CreateServiceW(
                manager.0,
                wide(SERVICE).as_ptr(),
                wide(SERVICE).as_ptr(),
                ACCESS | WRITE_ACL | REMOVE,
                SERVICE_FILE_SYSTEM_DRIVER,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                wide(native_path(&path)).as_ptr(),
                null(),
                std::ptr::null_mut(),
                null(),
                null(),
                null(),
            )
        })?;
        // SAFETY: self-relative descriptor returned by Windows, valid for the call.
        let start = unsafe {
            ok(SetServiceObjectSecurity(
                service.0,
                DACL_SECURITY_INFORMATION,
                sd.as_ptr().cast_mut().cast(),
            ))
        }
        .and_then(|_| service.start());
        if start.is_err() && service.status().ok() == Some(SERVICE_STOPPED) {
            // SAFETY: only undo a new service that never started.
            unsafe {
                DeleteService(service.0);
            }
        }
        start
    })();
    if result.is_err() && fresh && matches!(manager.find(SERVICE_QUERY_STATUS), Ok(None)) {
        let _ = fs::remove_file(path);
    }
    result
}

/// Setup and desktop startup call this once. Never elevate the desktop or its
/// filesystem host. The helper accepts no user-selected image or destination.
pub fn ensure_driver(dir: &Path) -> Result<()> {
    verify_driver_kit(dir)?;
    if running(true).map_err(describe_error)? {
        return Ok(());
    }
    let helper = dir.join("zd-driver.exe");
    ensure!(
        helper.is_absolute() && helper.is_file(),
        "Missing zd-driver.exe. Extract the complete package."
    );
    let file = wide(&helper);
    let verb = wide("runas");
    let args = wide("install");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: 0,
        ..Default::default()
    };
    // SAFETY: argument buffers live for the synchronous shell call. Close
    // the returned process handle on every wait outcome.
    let mut code = 0;
    unsafe {
        ok(ShellExecuteExW(&mut info)).map_err(describe_error)?;
        ensure!(
            !info.hProcess.is_null(),
            "Windows did not start driver setup"
        );
        let wait = WaitForSingleObject(info.hProcess, 60000);
        let exit = ok(GetExitCodeProcess(info.hProcess, &mut code));
        CloseHandle(info.hProcess);
        ensure!(
            wait == WAIT_OBJECT_0,
            "Driver setup did not finish within one minute. Check its status before retrying."
        );
        exit?;
    }
    if code != 0 {
        return Err(describe_error(
            io::Error::from_raw_os_error(code as i32).into(),
        ));
    }
    ensure!(
        running(false)?,
        "Driver installation ended without a running service."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_guidance_is_specific_to_load_errors() {
        for code in [577, 1275, 5, 1223, 2, 1058] {
            let e = describe_error(io::Error::from_raw_os_error(code).into()).to_string();
            assert_eq!(e.contains("Secure Boot"), matches!(code, 577 | 1275));
        }
    }
    #[test]
    fn no_fallback_for_a_missing_or_foreign_bundle() {
        let dir = tempfile::tempdir().unwrap();
        assert!(runtime_files(dir.path()).is_err());
        fs::create_dir(dir.path().join("driver")).unwrap();
        fs::write(dir.path().join(r"driver\winfsp-x64.dll"), b"bad").unwrap();
        assert!(runtime_files(dir.path()).is_err());
    }
}
