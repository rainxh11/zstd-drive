use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsStr,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{LibraryLoader::*, Threading::*},
};
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn ok(v: i32) -> Result<()> {
    if v == 0 {
        Err(io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

pub fn owner() -> Result<Vec<u8>> {
    // SAFETY: token is closed after the query. Aligned storage holds TOKEN_USER and its inline SID until copied.
    unsafe {
        let mut token = null_mut();
        ok(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let mut data = [0usize; 128];
        let mut size = 0;
        let result = GetTokenInformation(
            token,
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            &mut size,
        );
        let err = ok(result);
        CloseHandle(token);
        err?;
        let sid = (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        Ok(std::slice::from_raw_parts(sid.cast(), GetLengthSid(sid) as usize).to_vec())
    }
}
pub fn sid_text() -> Result<String> {
    let sid = owner()?;
    let mut text = null_mut();
    // SAFETY: SID comes from the current token. Convert allocates a terminated string with LocalAlloc.
    unsafe {
        ok(ConvertSidToStringSidW(sid.as_ptr() as _, &mut text))?;
        let mut n = 0;
        while *text.add(n) != 0 {
            n += 1
        }
        let s = String::from_utf16(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(s?)
    }
}
pub fn descriptor(inherit: bool) -> Result<Vec<u8>> {
    let sid = sid_text()?;
    let flags = if inherit { "OICI" } else { "" };
    from_sddl(format!("O:{sid}G:{sid}D:P(A;{flags};FA;;;{sid})"))
}
/// Only the virtual root grants SYSTEM access. The container and control
/// channel retain their existing current-user-only descriptors.
pub fn windows_root_descriptor() -> Result<Vec<u8>> {
    let sid = sid_text()?;
    from_sddl(format!(
        "O:{sid}G:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"
    ))
}
fn from_sddl(sddl: String) -> Result<Vec<u8>> {
    let sddl = wide(sddl);
    let mut sd = null_mut();
    let mut len = 0;
    // SAFETY: Copy the complete self-relative descriptor before freeing its allocation.
    unsafe {
        ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            &mut len,
        ))?;
        let bytes = std::slice::from_raw_parts(sd.cast(), len as usize).to_vec();
        LocalFree(sd);
        Ok(bytes)
    }
}
pub fn valid_descriptor(bytes: &[u8]) -> bool {
    use windows_sys::Wdk::System::SystemServices::RtlValidRelativeSecurityDescriptor;
    if !(20..=65536).contains(&bytes.len()) || !bytes.as_ptr().cast::<u32>().is_aligned() {
        return false;
    }
    let sd = bytes.as_ptr() as PSECURITY_DESCRIPTOR;
    let mut present = 0;
    let mut acl = null_mut();
    let mut defaulted = 0;
    // SAFETY: validate all offsets against the actual byte count before using
    // the Win32 readers. Refuse absent and NULL DACLs on mounted objects.
    unsafe {
        RtlValidRelativeSecurityDescriptor(
            sd,
            bytes.len() as u32,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
        ) && GetSecurityDescriptorLength(sd) as usize == bytes.len()
            && GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) != 0
            && present != 0
            && !acl.is_null()
    }
}
pub fn drive(s: &str) -> Result<String> {
    match s.trim().as_bytes() {
        [letter] | [letter, b':'] | [letter, b':', b'\\' | b'/']
            if letter.is_ascii_alphabetic() =>
        {
            Ok(format!("{}:", char::from(letter.to_ascii_uppercase())))
        }
        _ => anyhow::bail!(
            "invalid drive {s:?}. Use a drive letter or root (Z, Z: or Z:\\). For a .zdrive file, use zdrive inspect."
        ),
    }
}

#[test]
fn drive_spellings() {
    for input in ["Z", "z", "Z:", "z:", "Z:\\", "z:/", " Z:\\ \t"] {
        assert_eq!(drive(input).unwrap(), "Z:");
    }
    for input in [
        "",
        " ",
        ":",
        "ZZ",
        "8:",
        "é:",
        "Z::",
        "Z\\",
        "Z:dir",
        "Z:\\dir",
        "Z://",
        "\\\\host\\share",
        "sample.zdrive",
    ] {
        assert!(drive(input).is_err(), "accepted {input:?}");
    }
}
pub fn free_drive(s: &str) -> Result<String> {
    let d = drive(s)?;
    let mut buf = [0u16; 32768];
    // SAFETY: input is NUL terminated, output points to the entire mutable buffer.
    unsafe {
        ensure!(
            QueryDosDeviceW(wide(&d).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) == 0
                && GetLastError() == ERROR_FILE_NOT_FOUND,
            "{d} is occupied or inaccessible"
        );
    }
    Ok(d)
}
/// Bind Shell notifications to the exact session mapping created by this host.
pub struct SessionDrive {
    letter: String,
    target: Vec<u16>,
}
impl SessionDrive {
    fn target(letter: &str) -> Result<Vec<u16>> {
        let mut buf = vec![0u16; 32768];
        // SAFETY: the input is terminated and the writable buffer has the stated size.
        let n =
            unsafe { QueryDosDeviceW(wide(letter).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        ensure!(n > 0, "drive mapping unavailable");
        buf.truncate(n as usize);
        Ok(buf)
    }
    pub fn capture(d: &str) -> Result<Self> {
        let letter = drive(d)?;
        Ok(Self {
            target: Self::target(&letter)?,
            letter,
        })
    }
    pub fn matches(&self) -> bool {
        Self::target(&self.letter).is_ok_and(|t| t == self.target)
    }
    pub fn notify_shell(&self, visible: bool) -> Result<()> {
        use windows_sys::Win32::UI::Shell::*;
        ensure!(self.matches(), "drive mapping changed");
        let root = wide(format!("{}\\", self.letter));
        let event = if visible {
            SHCNE_DRIVEADD
        } else {
            SHCNE_DRIVEREMOVED
        };
        // SAFETY: SHCNF_PATHW takes a terminated root path for this call. The
        // notification changes only Shell visibility, never the DOS device link.
        unsafe {
            SHChangeNotify(
                event as i32,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                root.as_ptr().cast(),
                std::ptr::null(),
            )
        }
        Ok(())
    }
}
pub fn shell_process() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let mut pid = 0;
    // SAFETY: query only the current desktop Shell, with valid PID storage.
    unsafe {
        let window = GetShellWindow();
        if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 {
            return None;
        }
    }
    (pid != 0).then_some(pid)
}
fn load(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "absolute runtime path required");
    // SAFETY: use only the absolute registered path and system dependencies. Retain the module for all delayed imports.
    unsafe {
        if LoadLibraryExW(
            wide(path).as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .is_null()
        {
            return Err(io::Error::last_os_error()).context("cannot load WinFsp runtime DLL");
        }
    }
    Ok(())
}
#[path = "managed.rs"]
mod managed;
pub use managed::*;

pub fn runtime_path() -> Result<PathBuf> {
    use windows_registry::LOCAL_MACHINE;
    let dir = [r"SOFTWARE\WOW6432Node\WinFsp", r"SOFTWARE\WinFsp"]
        .iter()
        .find_map(|k| LOCAL_MACHINE.open(k).ok()?.get_string("InstallDir").ok())
        .context("WinFsp runtime missing. Install WinFsp 2026 x64")?;
    let dll = PathBuf::from(dir).join(r"bin\winfsp-x64.dll");
    ensure!(
        dll.is_absolute() && dll.is_file(),
        "WinFsp runtime missing. Install WinFsp 2026 x64"
    );
    Ok(dll)
}
pub fn runtime() -> Result<()> {
    load(&runtime_path()?)
}
pub fn is_elevated() -> bool {
    // SAFETY: checks the current token and takes no arguments.
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

#[test]
fn missing_dll() {
    assert!(load(&std::env::temp_dir().join("missing-zdrive-test.dll")).is_err());
}

pub fn lock(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0_0};
    // Reserve one byte outside the supported container address range.
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous = OVERLAPPED_0_0 {
        Offset: 0,
        OffsetHigh: 0x70000000,
    };
    // SAFETY: synchronous handle owned by File. The lock is released on close.
    unsafe {
        if LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut ov,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

use std::{
    fs::File,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
};
use windows_sys::Win32::System::Pipes::*;

/// Supply both owner and DACL at creation. An elevated token's default
/// owner can be BUILTIN\Administrators even inside our private directory.
pub fn create_container(path: &Path) -> io::Result<File> {
    let path = wide(path);
    if path[..path.len() - 1].contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut sd = descriptor(false).map_err(io::Error::other)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_mut_ptr().cast(),
        bInheritHandle: 0,
    };
    // SAFETY: the descriptor and path live through CreateFileW. File takes
    // sole ownership of a successful synchronous CREATE_NEW handle.
    unsafe {
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle))
    }
}

#[derive(PartialEq, Eq)]
enum FileOwner {
    User,
    Elevated,
}

fn private_owner(file: &File, path: &Path) -> Result<FileOwner> {
    let mut user = null_mut();
    let mut acl = null_mut();
    let mut sd = null_mut();
    let me = owner()?;
    // SAFETY: the queried owner, DACL and ACEs all live inside sd until LocalFree.
    unsafe {
        let code = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut user,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32).into());
        }
        let result = classify_owner(user, acl, &me, path);
        LocalFree(sd);
        result
    }
}

// SAFETY: user and acl must be null or valid pointers into a live security
// descriptor, and me must contain the current token's complete SID.
unsafe fn classify_owner(user: PSID, acl: *mut ACL, me: &[u8], path: &Path) -> Result<FileOwner> {
    unsafe {
        let mut inherited_full = false;
        let valid = !acl.is_null()
            && (*acl).AceCount > 0
            && (0..(*acl).AceCount).all(|i| {
                let mut ace = null_mut();
                if GetAce(acl, i.into(), &mut ace) == 0 || (*ace.cast::<ACE_HEADER>()).AceType != 0
                {
                    return false;
                }
                let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
                inherited_full = (*acl).AceCount == 1
                    && (*allow).Mask == FILE_ALL_ACCESS
                    && u32::from((*allow).Header.AceFlags) == INHERITED_ACE;
                let sid = std::ptr::addr_of!((*allow).SidStart) as PSID;
                EqualSid(sid, me.as_ptr() as _) != 0
            });
        let mine = !user.is_null() && EqualSid(user, me.as_ptr() as _) != 0;
        let elevated = inherited_full
            && !user.is_null()
            && IsWellKnownSid(user, WinBuiltinAdministratorsSid) != 0;
        ensure!(
            valid,
            "expected current-user-only ACL on {}",
            path.display()
        );
        if mine {
            return Ok(FileOwner::User);
        }
        if elevated {
            return Ok(FileOwner::Elevated);
        }
        anyhow::bail!("expected your Windows account to own {}", path.display())
    }
}

fn private(path: &Path) -> Result<()> {
    let file = File::options()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    ensure!(
        private_owner(&file, path)? == FileOwner::User,
        "expected your Windows account to own {}",
        path.display()
    );
    Ok(())
}

/// The desktop may pass this specific legacy case to the host for validation.
/// Only a verified container may have its owner corrected before mounting.
pub fn mount_candidate(path: &Path) -> Result<(PathBuf, bool)> {
    let path = plain_path(path)?;
    private(path.parent().context("missing volume parent")?)?;
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    single_file(&file)?;
    let elevated = private_owner(&file, &path)? == FileOwner::Elevated;
    Ok((path, elevated))
}

fn single_file(file: &File) -> Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file and output struct live for the duration of this call.
    unsafe { ok(GetFileInformationByHandle(file.as_raw_handle(), &mut info))? }
    ensure!(
        info.nNumberOfLinks == 1
            && info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)
                == 0,
        "linked file or directory refused"
    );
    Ok(())
}

pub fn repair_elevated_owner(path: &Path, verify: impl FnOnce(File) -> Result<()>) -> Result<()> {
    let path = plain_path(path)?;
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zdrive")),
        "expected a .zdrive file"
    );
    private(path.parent().context("missing volume parent")?)?;
    let file = File::options()
        .access_mode(GENERIC_READ | WRITE_OWNER)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .context("Close the volume before correcting its owner")?;
    lock(&file)?;
    single_file(&file)?;
    ensure!(
        private_owner(&file, &path)? == FileOwner::Elevated,
        "owner or permissions changed"
    );
    verify(file.try_clone()?)?;
    let me = owner()?;
    // SAFETY: change only the owner on the same exclusive, validated file.
    // No data, ACL, group or parent directory permissions are modified.
    let code = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            me.as_ptr() as PSID,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32).into());
    }
    ensure!(
        private_owner(&file, &path)? == FileOwner::User,
        "file owner verification failed"
    );
    Ok(())
}

pub fn plain_path(path: &Path) -> Result<PathBuf> {
    use std::path::{Component, Prefix};
    let path = std::path::absolute(path)?;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        anyhow::bail!("local absolute path required")
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        anyhow::bail!("local drive required")
    };
    let root = wide(format!("{}:\\", letter as char));
    let mut fs = [0u16; 64];
    // SAFETY: all optional output pointers are null, fs has the advertised capacity.
    unsafe {
        ensure!(
            GetDriveTypeW(root.as_ptr()) == 3,
            "fixed local drive required"
        );
        ok(GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            64,
        ))?;
    }
    ensure!(fs.starts_with(&[78, 84, 70, 83, 0]), "NTFS required");
    for component in path.components() {
        if let Component::Normal(n) = component {
            let name = n.to_str().context("invalid UTF-16 path")?;
            ensure!(
                !name.contains(':') && !name.ends_with(['.', ' ']),
                "ambiguous path or alternate stream"
            )
        }
    }
    for ancestor in path.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(m) => ensure!(
                m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "reparse path refused"
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}
pub fn private_dir(path: &Path) -> Result<()> {
    let path = plain_path(path)?;
    if !path.try_exists()? {
        let mut sd = descriptor(true)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_mut_ptr().cast(),
            bInheritHandle: 0,
        };
        // SAFETY: descriptor and terminated path remain valid for the synchronous call.
        unsafe { ok(CreateDirectoryW(wide(&path).as_ptr(), &sa))? }
    }
    ensure!(path.is_dir(), "volume directory required");
    private(&path)
}
pub fn backing(path: &Path, create: bool) -> Result<PathBuf> {
    let p = plain_path(path)?;
    let parent = p.parent().context("missing volume parent")?;
    if create {
        private_dir(parent)?
    } else {
        private(parent)?
    }
    validate_files(&p, create, true)?;
    Ok(p)
}

/// Deny other opens until the store has checked the exact file being removed.
pub fn open_for_removal(path: &Path) -> Result<File> {
    let path = backing(path, false)?;
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zdrive")),
        "expected a .zdrive file"
    );
    let file = File::options()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .context("Cannot open exclusively. Unmount the volume and close other handles first.")?;
    lock(&file)?;
    single_file(&file)?;
    Ok(file)
}

/// Delete by verified handle. Never resolve the path a second time.
pub fn delete_on_close(file: File) -> Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle remains open until the disposition has been applied.
    unsafe {
        ok(SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        ))
    }
}
/// Recovery can read a transferred copy under a different owner. Keep the
/// local path and link checks, for the single container.
pub fn recovery_path(path: &Path) -> Result<PathBuf> {
    let p = plain_path(path)?;
    validate_files(&p, false, false)?;
    Ok(p)
}
fn validate_files(p: &Path, create: bool, check_owner: bool) -> Result<()> {
    if p.try_exists()? {
        ensure!(!create, "volume exists");
        if check_owner {
            private(p)?;
        }
        single_file(&File::open(p)?)?;
    }
    Ok(())
}
pub fn allocated(path: &Path) -> Result<u64> {
    if !path.try_exists()? {
        return Ok(0);
    }

    let f = File::open(path)?;
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: the owned file handle outlives the call and the class matches the buffer.
    unsafe {
        ok(GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        ))?
    }
    Ok(info.AllocationSize.try_into()?)
}
fn pipe_name(d: &str) -> Result<Vec<u16>> {
    Ok(wide(format!(
        r"\\.\pipe\50lab-zdrive-{}-{}",
        sid_text()?,
        &drive(d)?[..1]
    )))
}
pub struct Control(File, Option<std::time::Instant>);
impl Control {
    pub fn new(d: &str) -> Result<Self> {
        let mut sd = descriptor(false)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_mut_ptr().cast(),
            bInheritHandle: 0,
        };
        // SAFETY: the descriptor is valid during creation and ownership transfers to File exactly once.
        unsafe {
            let handle = CreateNamedPipeW(
                pipe_name(d)?.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_MESSAGE
                    | PIPE_READMODE_MESSAGE
                    | PIPE_NOWAIT
                    | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                16384,
                1024,
                1000,
                &sa,
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error().into());
            }
            Ok(Self(File::from_raw_handle(handle), None))
        }
    }
    pub fn poll(&mut self, handler: impl FnOnce(&str) -> String) -> Result<()> {
        use io::{Read, Write};
        let h = self.0.as_raw_handle();
        // SAFETY: this is a synchronous, nonblocking server handle owned for the whole poll.
        unsafe {
            if ConnectNamedPipe(h, null_mut()) == 0 {
                match GetLastError() {
                    ERROR_PIPE_LISTENING => return Ok(()),
                    ERROR_PIPE_CONNECTED => (),
                    ERROR_NO_DATA => {
                        self.1 = None;
                        DisconnectNamedPipe(h);
                        return Ok(());
                    }
                    _ => return Err(io::Error::last_os_error().into()),
                }
            }
        }
        let since = *self.1.get_or_insert_with(std::time::Instant::now);
        // A connected NOWAIT client may still be querying the server PID
        // before its first WriteFile. Never interpret zero available bytes as EOF.
        let pending = || {
            let mut bytes = 0;
            // SAFETY: h is owned throughout poll. No copy buffer, only the
            // synchronous available-byte count is requested.
            let connected =
                unsafe { PeekNamedPipe(h, null_mut(), 0, null_mut(), &mut bytes, null_mut()) };
            connected != 0 && bytes == 0
        };
        if pending() && since.elapsed() < std::time::Duration::from_millis(500) {
            return Ok(());
        }
        let mut buf = [0; 1024];
        match self.0.read(&mut buf) {
            Ok(n) if n > 0 => {
                let reply = handler(std::str::from_utf8(&buf[..n]).unwrap_or(""));
                // The client closes immediately after reading. Bound the wait even
                // for abandoned requests. FlushFileBuffers could block indefinitely.
                if self.0.write(reply.as_bytes()).ok() == Some(reply.len()) {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(500);
                    while std::time::Instant::now() < deadline {
                        if !pending() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
            }
            Err(e)
                if e.raw_os_error() == Some(ERROR_NO_DATA as i32)
                    && since.elapsed() < std::time::Duration::from_millis(500) =>
            {
                return Ok(());
            }
            _ => {}
        }
        self.1 = None;
        // SAFETY: discard only the current instance on our own server handle.
        unsafe {
            DisconnectNamedPipe(h);
        }
        Ok(())
    }
}
pub fn request(d: &str, msg: &str) -> Result<String> {
    // A previous nonblocking client can disconnect just as the next
    // one opens. Only retry the idempotent stats query on a closed pipe.
    let first = send(d, msg, |_| Ok(()));
    if msg == "stats"
        && first.as_ref().is_err_and(|e| {
            e.downcast_ref::<io::Error>()
                .is_some_and(|e| matches!(e.raw_os_error(), Some(233 | 109)))
        })
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
        return send(d, msg, |_| Ok(()));
    }
    first
}
fn send(d: &str, msg: &str, before: impl FnOnce(&File) -> Result<()>) -> Result<String> {
    use io::{Read, Write};
    let letter = drive(d)?;
    let name = pipe_name(&letter)?;
    // SAFETY: WaitNamedPipe reads the terminated name for at most one second.
    unsafe {
        ok(WaitNamedPipeW(name.as_ptr(), 1000))
            .with_context(|| format!("No ZDrive host answered for {letter} in this Windows session. Check that the volume is mounted."))?
    }
    let mut file = File::options()
        .read(true)
        .write(true)
        .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(format!(
            r"\\.\pipe\50lab-zdrive-{}-{}",
            sid_text()?,
            &letter[..1]
        ))?;
    before(&file)?;
    file.write_all(msg.as_bytes())?;
    let mut buf = [0u8; 16384];
    let n = file.read(&mut buf)?;
    ensure!(n > 0, "control pipe closed");
    Ok(String::from_utf8(buf[..n].to_vec())?)
}

pub fn unmount(d: &str, uuid: &str) -> Result<()> {
    use std::os::windows::io::OwnedHandle;
    let mut server = None;
    let response = send(d, &format!("stop {uuid}"), |file| {
        let mut pid = 0;
        // SAFETY: the live connected pipe identifies this server. Only request wait and query access.
        unsafe {
            ok(GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid))?;
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x100000, 0, pid);
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            server = Some(OwnedHandle::from_raw_handle(handle));
        }
        Ok(())
    })?;
    let process = server.context("cannot identify mount process")?;
    ensure!(response == "draining", "{response}");
    let mut code = 0;
    // SAFETY: the owned process handle is valid through both calls. The exit code is writable.
    unsafe {
        ensure!(
            WaitForSingleObject(process.as_raw_handle(), 15000) == WAIT_OBJECT_0,
            "shutdown timed out"
        );
        ok(GetExitCodeProcess(process.as_raw_handle(), &mut code))?;
    }
    ensure!(
        code == 0,
        "host could not finish cleanly. Inspect the volume and preserve all volume files"
    );
    free_drive(d)?;
    Ok(())
}

/// Enable thin allocation before extending a newly created container.
pub fn make_sparse(file: &File) -> io::Result<()> {
    sparse_control(file, None)
}

/// Release only complete NTFS sparse units. The caller owns this range exclusively.
pub fn release_range(file: &File, start: u64, end: u64) -> io::Result<()> {
    use windows_sys::Win32::System::Ioctl::FILE_ZERO_DATA_INFORMATION;
    if start >= end
        || end > i64::MAX as u64
        || !(start | end).is_multiple_of(65536)
        || end > file.metadata()?.len()
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    sparse_control(
        file,
        Some(FILE_ZERO_DATA_INFORMATION {
            FileOffset: start as i64,
            BeyondFinalZero: end as i64,
        }),
    )
}

fn sparse_control(
    file: &File,
    range: Option<windows_sys::Win32::System::Ioctl::FILE_ZERO_DATA_INFORMATION>,
) -> io::Result<()> {
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_SET_SPARSE, FSCTL_SET_ZERO_DATA},
    };
    let (code, data, len) = match &range {
        None => (FSCTL_SET_SPARSE, std::ptr::null(), 0),
        Some(input) => (
            FSCTL_SET_ZERO_DATA,
            std::ptr::from_ref(input).cast(),
            size_of_val(input) as u32,
        ),
    };
    let mut returned = 0;
    // SAFETY: synchronous handle and optional matching input remain live until return. Neither control has an output buffer.
    if unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            data,
            len,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[test]
fn sparse_reclaim_preserves_capacity_and_neighbors() -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("sparse.bin");
    let mut file = File::create_new(&path)?;
    make_sparse(&file)?;
    let capacity = 100u64 << 30;
    file.set_len(capacity)?;
    file.sync_all()?;
    let empty = allocated(&path)?;
    let base = capacity - (18 << 20);
    file.seek(SeekFrom::Start(base))?;
    let block = [0x71; 65536];
    for _ in 0..258 {
        file.write_all(&block)?;
    }
    file.sync_all()?;
    let used = allocated(&path)?;
    ensure!(empty < 1 << 20 && used >= 16 << 20);
    ensure!(release_range(&file, base + 1, capacity).is_err());
    release_range(&file, base + 65536, base + 257 * 65536)?;
    file.sync_all()?;
    let reclaimed = allocated(&path)?;
    println!("capacity={capacity} empty={empty} written={used} after_release={reclaimed}");
    ensure!(reclaimed + (16 << 20) <= used && file.metadata()?.len() == capacity);
    drop(file);
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(base))?;
    let mut buf = [0u8; 65536];
    for i in 0..258 {
        file.read_exact(&mut buf)?;
        if i == 0 || i == 257 {
            ensure!(buf == block);
        } else {
            ensure!(buf == [0; 65536]);
        }
    }
    Ok(())
}
/// Exclude virtual session drives, SUBST aliases and remote volumes. Letters
/// may share a physical disk but still have separate NTFS allocation budgets.
pub fn physical_disk(letter: char) -> Result<u32> {
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER},
    };
    ensure!(letter.is_ascii_uppercase(), "invalid letter");
    plain_path(Path::new(&format!(r"{letter}:\")))?;
    let mut info = STORAGE_DEVICE_NUMBER::default();
    let mut returned = 0;
    // SAFETY: query-only volume handle with no access rights. The fixed-size
    // result and byte count are valid until the synchronous call returns.
    unsafe {
        let h = CreateFileW(
            wide(format!(r"\\.\{letter}:")).as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        ensure!(h != INVALID_HANDLE_VALUE, "cannot query physical disk");
        let f = File::from_raw_handle(h);
        ok(DeviceIoControl(
            f.as_raw_handle(),
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            std::ptr::null(),
            0,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            &mut returned,
            null_mut(),
        ))?;
    }
    ensure!(
        returned as usize == size_of_val(&info)
            && info.DeviceType == 7
            && info.DeviceNumber != u32::MAX,
        "physical disk required"
    );
    Ok(info.DeviceNumber)
}
/// Read a bounded, sector-aligned prefix of the closed benchmark container.
/// The caller holds a deny-write/delete lease. Keep the read buffer page-aligned
/// even on 4Kn disks and check the data outside the measured interval.
pub fn direct_read(path: &Path) -> Result<(u64, Vec<u64>)> {
    use std::io::Read;
    let mut f = File::open(path)?;
    let len = (f.metadata()?.len().min(16 << 20) as usize / 4096) * 4096;
    ensure!(len > 0, "container too small for direct reads");
    let mut expected = vec![0; len];
    f.read_exact(&mut expected)?;
    let mut backing = vec![0u8; len + 4095];
    let offset = backing.as_ptr().align_offset(4096);
    let buf = &mut backing[offset..offset + len];
    let mut samples = Vec::new();
    for _ in 0..5 {
        let mut file = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING)
            .open(path)?;
        let start = std::time::Instant::now();
        file.read_exact(buf)?;
        samples.push(start.elapsed().as_micros().max(1) as u64);
        ensure!(buf == expected, "unbuffered read mismatch");
    }
    samples.sort_unstable();
    Ok((len as u64, samples))
}

#[test]
fn created_container_is_private_and_unique() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("new.zdrive");
    let file = create_container(&path)?;
    assert!(private_owner(&file, &path)? == FileOwner::User);
    assert_eq!(
        create_container(&path).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    std::fs::hard_link(&path, dir.path().join("link.zdrive"))?;
    assert!(single_file(&file).is_err());
    Ok(())
}

#[test]
fn only_legacy_admin_owner_with_private_inherited_acl_is_repairable() -> Result<()> {
    let me = owner()?;
    let sid = sid_text()?;
    for (owner, entries, repairable) in [
        ("BA", format!("(A;ID;FA;;;{sid})"), true),
        ("BA", format!("(A;;FA;;;{sid})"), false),
        ("BA", format!("(A;ID;FR;;;{sid})"), false),
        ("BA", format!("(A;ID;FA;;;{sid})(A;ID;FR;;;WD)"), false),
        ("BA", "(A;ID;FA;;;WD)".into(), false),
        ("SY", format!("(A;ID;FA;;;{sid})"), false),
    ] {
        let text = wide(format!("O:{owner}D:{entries}"));
        let (mut sd, mut user, mut acl) = (null_mut(), null_mut(), null_mut());
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: Windows parses the fixture and owns all SID and DACL storage
        // until the descriptor is released after classification.
        let result = unsafe {
            ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ))?;
            ok(GetSecurityDescriptorOwner(sd, &mut user, &mut defaulted))?;
            ok(GetSecurityDescriptorDacl(
                sd,
                &mut present,
                &mut acl,
                &mut defaulted,
            ))?;
            let result = classify_owner(user, acl, &me, Path::new("test.zdrive"));
            LocalFree(sd);
            result
        };
        assert_eq!(result.is_ok(), repairable, "{owner} {entries}");
        if repairable {
            assert!(result? == FileOwner::Elevated);
        }
    }
    Ok(())
}
