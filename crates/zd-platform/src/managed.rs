//! Bound process handles and nonblocking, single-request managed pipe client.
use super::*;
use std::{
    os::windows::{ffi::OsStringExt, io::OwnedHandle},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub fn session_number() -> Result<u32> {
    // SAFETY: pseudo-handle for the current process remains valid.
    session(unsafe { GetCurrentProcess() })
}

fn session(process: HANDLE) -> Result<u32> {
    let mut token = null_mut();
    let mut number = 0u32;
    let mut len = 0;
    // SAFETY: the token is owned until the query completes. TokenSessionId is a DWORD.
    unsafe {
        ok(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = OwnedHandle::from_raw_handle(token);
        ok(GetTokenInformation(
            token.as_raw_handle(),
            TokenSessionId,
            (&raw mut number).cast(),
            4,
            &mut len,
        ))?;
    }
    Ok(number)
}

pub struct Process {
    handle: OwnedHandle,
    pub pid: u32,
    pub created: u64,
}

impl Process {
    /// A missing PID or a different creation time rules out the recorded host.
    /// Access errors do not establish that the original process has exited.
    pub fn recorded_exited(pid: u32, created: u64) -> Result<bool> {
        // SAFETY: successful OpenProcess returns one owned handle with query and wait rights.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x100000, 0, pid) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(true);
            }
            return Err(error.into());
        }
        // SAFETY: ownership of the non-null process handle passes to OwnedHandle.
        let process = Self::from_owned(unsafe { OwnedHandle::from_raw_handle(handle) }, pid)?;
        Ok(process.created != created || process.exit()?.is_some())
    }

    pub fn reopen(pid: u32, exe: &Path, created: Option<u64>) -> Result<Self> {
        // SAFETY: OpenProcess returns a new handle on success. No termination rights requested.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x100000, 0, pid);
            if h.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let p = Self::from_owned(OwnedHandle::from_raw_handle(h), pid)?;
            ensure!(
                created.is_none_or(|c| c == p.created),
                "host PID was reused"
            );
            ensure!(
                session(h)? == session_number()?,
                "different Windows session"
            );
            let mut name = vec![0; 32768];
            let mut len = name.len() as u32;
            ok(QueryFullProcessImageNameW(
                h,
                0,
                name.as_mut_ptr(),
                &mut len,
            ))?;
            let path = std::ffi::OsString::from_wide(&name[..len as usize]);
            ensure!(
                Path::new(&path).canonicalize()? == exe.canonicalize()?,
                "unexpected host executable"
            );
            ensure!(p.exit()?.is_none(), "host already exited");
            Ok(p)
        }
    }

    pub fn child(child: std::process::Child) -> Result<Self> {
        let pid = child.id();
        Self::from_owned(child.into(), pid)
    }

    fn from_owned(handle: OwnedHandle, pid: u32) -> Result<Self> {
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: the handle remains owned and all four FILETIMEs are writable.
        unsafe {
            ok(GetProcessTimes(
                handle.as_raw_handle(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user,
            ))?;
        }
        Ok(Self {
            handle,
            pid,
            created: (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime),
        })
    }

    pub fn exit(&self) -> Result<Option<u32>> {
        let mut code = 0;
        // SAFETY: the retained handle is valid for the entire query. A signalled process has exited.
        unsafe {
            match WaitForSingleObject(self.handle.as_raw_handle(), 0) {
                WAIT_TIMEOUT => return Ok(None),
                WAIT_OBJECT_0 => ok(GetExitCodeProcess(self.handle.as_raw_handle(), &mut code))?,
                _ => return Err(io::Error::last_os_error().into()),
            }
        }
        Ok(Some(code))
    }
}

pub struct Client(File, u32);
impl Client {
    pub fn connect(d: &str) -> Result<Self> {
        let d = drive(d)?;
        let name = pipe_name(&d)?;
        // SAFETY: the pipe name is NUL-terminated. Never retry after sending.
        unsafe {
            ok(WaitNamedPipeW(name.as_ptr(), 1000))?;
        }
        let f = File::options()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION | FILE_FLAG_OVERLAPPED)
            .open(format!(
                r"\\.\pipe\50lab-zdrive-{}-{}",
                sid_text()?,
                &d[..1]
            ))?;
        let mut pid = 0;
        let mode = PIPE_READMODE_MESSAGE;
        // SAFETY: f owns the connected pipe. I/O is overlapped for both read and write.
        unsafe {
            ok(GetNamedPipeServerProcessId(f.as_raw_handle(), &mut pid))?;
            ok(SetNamedPipeHandleState(
                f.as_raw_handle(),
                &mode,
                null_mut(),
                null_mut(),
            ))?;
        }
        Ok(Self(f, pid))
    }

    pub fn server(&self) -> u32 {
        self.1
    }

    pub fn exchange(self, process: &Process, message: &str, cancel: &AtomicBool) -> Result<String> {
        ensure!(
            message.len() <= 1024 && !cancel.load(Ordering::Relaxed),
            "invalid or cancelled control request"
        );
        ensure!(
            self.1 == process.pid && process.exit()?.is_none(),
            "pipe server changed"
        );
        use windows_sys::Win32::System::IO::*;
        let until = Instant::now() + Duration::from_secs(3);
        let handle = self.0.as_raw_handle();
        let mut buf = [0u8; 16384];
        // SAFETY: exactly one outstanding operation on this owned pipe at a time.
        // Buffers and OVERLAPPED stay in scope through completion, including cancellation.
        unsafe {
            for writing in [true, false] {
                let mut op = OVERLAPPED::default();
                let mut bytes = 0;
                let ok_now = if writing {
                    WriteFile(
                        handle,
                        message.as_ptr(),
                        message.len() as u32,
                        &mut bytes,
                        &mut op,
                    )
                } else {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut bytes,
                        &mut op,
                    )
                };
                if ok_now == 0 {
                    if GetLastError() != ERROR_IO_PENDING {
                        return Err(io::Error::last_os_error().into());
                    }
                    loop {
                        if GetOverlappedResultEx(handle, &op, &mut bytes, 40, 0) != 0 {
                            break;
                        }
                        if GetLastError() != WAIT_TIMEOUT {
                            return Err(io::Error::last_os_error().into());
                        }
                        if cancel.load(Ordering::Relaxed) || Instant::now() >= until {
                            CancelIoEx(handle, &op);
                            GetOverlappedResult(handle, &op, &mut bytes, 1);
                            anyhow::bail!("host reply timed out or cancelled")
                        }
                    }
                }
                if writing {
                    ensure!(bytes as usize == message.len(), "incomplete control write")
                } else {
                    ensure!(bytes > 0, "control pipe closed");
                    return Ok(String::from_utf8(buf[..bytes as usize].to_vec())?);
                }
            }
        }
        unreachable!()
    }
}
/// Publish a complete record in the same private directory, including on replacement.
pub fn publish_record(temp: &Path, destination: &Path) -> Result<()> {
    ensure!(
        temp.parent() == destination.parent(),
        "different record directories"
    );
    // SAFETY: both NUL-terminated paths live until MoveFileExW returns.
    unsafe {
        ok(MoveFileExW(
            wide(temp).as_ptr(),
            wide(destination).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ))
    }
}
