//! The elevated control command installs only the image embedded at build time.
//! No caller-supplied image, service name, destination or script is used.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
    time::Duration,
};
use windows_registry::LOCAL_MACHINE;
use windows_sys::Win32::{
    Foundation::{
        ERROR_DRIVER_BLOCKED, ERROR_INVALID_IMAGE_HASH, ERROR_SERVICE_ALREADY_RUNNING,
        ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
    },
    System::{Services::*, SystemInformation::GetSystemDirectoryW},
};

const NAME: &str = "ZdFilter";
const INSTANCE: &str = "ZdFilter Instance";
const KEY: &str = r"SYSTEM\CurrentControlSet\Services\ZdFilter";
const IMAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ZdFilter.sys"));
const ACCESS: u32 = SERVICE_QUERY_STATUS | SERVICE_START;
const DELETE_SERVICE: u32 = 0x10000;
const BLOCKED: &str = "Windows blocked the test-signed ZdFilter driver. Use a disposable test VM with Secure Boot off and test signing enabled, then reboot the guest and reconnect. ZstdDrive does not change boot settings.";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
impl Service {
    fn owned(h: SC_HANDLE) -> io::Result<Self> {
        if h.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }
    fn state(&self) -> Result<u32> {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(self.0, &mut status) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            status.dwServiceType == SERVICE_FILE_SYSTEM_DRIVER,
            "A different service already uses the name ZdFilter. Nothing was changed."
        );
        Ok(status.dwCurrentState)
    }
    fn start(&self) -> Result<()> {
        if self.state()? == SERVICE_STOPPED && unsafe { StartServiceW(self.0, 0, null()) } == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error().map(|n| n as u32) {
                Some(ERROR_SERVICE_ALREADY_RUNNING) => {}
                Some(ERROR_INVALID_IMAGE_HASH | ERROR_DRIVER_BLOCKED) => {
                    bail!("{BLOCKED} ({error})")
                }
                _ => return Err(error).context("Windows could not start ZdFilter"),
            }
        }
        for _ in 0..150 {
            match self.state()? {
                SERVICE_RUNNING => return Ok(()),
                SERVICE_START_PENDING => thread::sleep(Duration::from_millis(100)),
                _ => bail!(
                    "ZdFilter stopped during startup. Check Windows Code Integrity and the System event log."
                ),
            }
        }
        bail!("Windows is still starting ZdFilter. Retry Connect filter shortly.")
    }
}

fn image_path() -> Result<PathBuf> {
    let mut system = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    ensure!(
        n > 0 && n < system.len(),
        "Cannot resolve the Windows system directory"
    );
    Ok(PathBuf::from(String::from_utf16(&system[..n])?)
        .join("drivers")
        .join("ZdFilter.sys"))
}
fn native(path: &Path) -> String {
    format!(r"\??\{}", path.display())
}
fn verify(path: &Path) -> Result<()> {
    ensure!(
        !IMAGE.is_empty(),
        "This application build has no embedded filter. Use the complete Windows release."
    );
    ensure!(
        fs::read(path).with_context(|| format!("Cannot read {}", path.display()))? == IMAGE,
        "An unrelated or older ZdFilter.sys is installed. Restore your folders and remove the previous filter before upgrading."
    );
    Ok(())
}
fn copy_new(path: &Path) -> Result<bool> {
    ensure!(
        !IMAGE.is_empty(),
        "No signed driver was bundled. Install the Windows release to enable automatic setup."
    );
    let mut file = match fs::File::create_new(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            verify(path)?;
            return Ok(false);
        }
        Err(e) => {
            return Err(e).context("Cannot install ZdFilter.sys in the Windows drivers directory");
        }
    };
    let written = file.write_all(IMAGE).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(path);
        return Err(e.into());
    }
    Ok(true)
}

fn configure() -> Result<()> {
    let key = LOCAL_MACHINE.create(KEY)?;
    // Windows 11 24H2 and later use Parameters\Instances. Older builds
    // use the service-level Instances key.
    for sub in [r"Parameters\Instances", "Instances"] {
        let instances = key.create(sub)?;
        instances.set_string("DefaultInstance", INSTANCE)?;
        let instance = instances.create(INSTANCE)?;
        instance.set_string("Altitude", "165731")?;
        instance.set_u32("Flags", 1)?; // Only attach on explicit folder selection.
    }
    Ok(())
}

pub fn ensure_loaded() -> Result<()> {
    let scm = Service::owned(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) })
        .context("Cannot open the Windows service manager")?;
    let name = wide(NAME);
    match Service::owned(unsafe { OpenServiceW(scm.0, name.as_ptr(), ACCESS) }) {
        Ok(service) => {
            // A previously installed filter may be running from a manual
            // installation. Use its protocol port without changing it.
            match service.state()? {
                SERVICE_RUNNING => return Ok(()),
                SERVICE_START_PENDING => return service.start(),
                SERVICE_STOPPED => {}
                _ => bail!("ZdFilter is changing state. Retry Connect filter shortly."),
            }
            let path = image_path()?;
            let key = LOCAL_MACHINE.open(KEY)?;
            ensure!(
                key.get_string("ImagePath")?
                    .eq_ignore_ascii_case(&native(&path)),
                "ZdFilter belongs to another installation. Start it with its original tools or remove it before reconnecting."
            );
            let created = copy_new(&path)?;
            let result = service.start();
            if result.is_err() && created && matches!(service.state(), Ok(SERVICE_STOPPED)) {
                let _ = fs::remove_file(&path);
            }
            return result;
        }
        Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => {}
        Err(e) => {
            return Err(e)
                .context("Cannot inspect ZdFilter. Approve the administrator prompt to connect.");
        }
    }
    let scm = Service::owned(unsafe {
        OpenSCManagerW(
            null(),
            null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        )
    })
    .context("Administrator rights are required to install ZdFilter")?;
    let path = image_path()?;
    let created = copy_new(&path)?;
    // CreateServiceW expects a double-NUL terminated dependency list.
    let dependency = wide("FltMgr\0");
    let service = Service::owned(unsafe {
        CreateServiceW(
            scm.0,
            name.as_ptr(),
            wide("ZstdDrive NTFS filter").as_ptr(),
            ACCESS | DELETE_SERVICE,
            SERVICE_FILE_SYSTEM_DRIVER,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            wide(&native(&path)).as_ptr(),
            wide("FSFilter Compression").as_ptr(),
            null_mut(),
            dependency.as_ptr(),
            null(),
            null(),
        )
    });
    let service = match service {
        Ok(s) => s,
        Err(e) => {
            if created && e.raw_os_error() != Some(ERROR_SERVICE_EXISTS as i32) {
                let _ = fs::remove_file(&path);
            }
            return Err(e).context("Cannot register the ZdFilter service");
        }
    };
    let result = configure()
        .context("Cannot configure the NTFS filter instance")
        .and_then(|_| service.start());
    if result.is_err() && matches!(service.state(), Ok(SERVICE_STOPPED)) {
        // Roll back only resources created during this attempt.
        if unsafe { DeleteService(service.0) } != 0 && created {
            let _ = fs::remove_file(&path);
        }
    }
    result
}
