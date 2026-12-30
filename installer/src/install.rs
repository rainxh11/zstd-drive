use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{System::Com::*, UI::Shell::*},
    core::{Interface, PCWSTR},
};

const ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
pub const EXE: &str = "ZstdDrive.exe";

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn relative(name: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']) {
        ensure!(
            !part.is_empty() && !part.contains([':', '\0']) && !part.ends_with(['.', ' ']),
            "Invalid package path"
        );
        path.push(part);
    }
    Ok(path)
}

fn extract(bytes: &[u8], expected: &str, root: &Path) -> Result<()> {
    ensure!(
        !bytes.is_empty() && digest(bytes) == expected,
        "Setup archive is missing or damaged"
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let manifest: Vec<HashMap<String, String>> =
        serde_json::from_reader(archive.by_name("manifest.json")?.take(1024 * 1024))?;
    let mut files = HashMap::new();
    for row in manifest {
        let path = relative(row.get("path").context("Missing path")?)?;
        let hash = row
            .get("sha256")
            .context("Missing checksum")?
            .to_ascii_lowercase();
        ensure!(files.insert(path, hash).is_none(), "Duplicate file");
    }
    for file in [
        EXE,
        "zdrive.exe",
        "zd-windows.exe",
        "recovery/zdrive.exe",
        "zd-driver.exe",
        "driver/winfsp-x64.dll",
        "driver/winfsp.sxs",
        "driver/zstddrive.sys",
        "driver/driver.sha256",
        "driver/License.txt",
        "LICENSE",
    ] {
        ensure!(files.contains_key(Path::new(file)), "Missing {file}");
    }
    let mut remaining = 512 * 1024 * 1024u64;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        ensure!(
            file.is_file() && !file.is_symlink(),
            "Unexpected package entry"
        );
        let path = relative(file.name())?;
        remaining = remaining
            .checked_sub(file.size())
            .context("Package too large")?;
        let mut data = Vec::new();
        let length = file.size();
        (&mut file).take(length + 1).read_to_end(&mut data)?;
        ensure!(length == data.len() as u64, "Wrong file length");
        if path != Path::new("manifest.json") {
            ensure!(
                files.remove(&path).context("Unlisted file")? == digest(&data),
                "File verification failed"
            );
        }
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::File::create_new(target)?.write_all(&data)?;
    }
    ensure!(files.is_empty(), "Incomplete package");
    zd_platform::verify_driver_kit(root)?;
    Ok(())
}

pub fn install(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute(),
        "Enter an absolute path on a local NTFS drive."
    );
    let path = zd_platform::plain_path(path)?;
    let parent = path
        .parent()
        .context("Choose a folder below the drive root.")?;
    let exists = path.try_exists()?;
    if exists {
        ensure!(
            path.is_dir() && path.read_dir()?.next().is_none(),
            "Choose a new or empty folder. Existing files are preserved."
        );
    }
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".zdrive-setup-")
        .tempdir_in(parent)?;
    extract(
        ARCHIVE,
        option_env!("ZDRIVE_SETUP_SHA256").unwrap_or_default(),
        stage.path(),
    )?;
    if exists {
        fs::remove_dir(&path)?;
    }
    // Publish the complete tree in a single same-volume move.
    fs::rename(stage.path(), &path)?;
    Ok(path)
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub fn shortcut(dir: &Path, test_folder: Option<&Path>) -> Result<()> {
    // Called on a dedicated worker thread. The shell resolves redirected desktops.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _guard = Com;
        let desktop = if let Some(path) = test_folder {
            path.to_owned()
        } else {
            let value = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)?;
            let path = value.to_string();
            CoTaskMemFree(Some(value.0.cast()));
            PathBuf::from(path?)
        };
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let exe = zd_platform::wide(dir.join(EXE));
        shell.SetPath(PCWSTR(exe.as_ptr()))?;
        shell.SetWorkingDirectory(PCWSTR(zd_platform::wide(dir).as_ptr()))?;
        let scratch = tempfile::tempdir_in(&desktop)?;
        let name = "ZstdDrive.lnk";
        let file = scratch.path().join(name);
        shell
            .cast::<IPersistFile>()?
            .Save(PCWSTR(zd_platform::wide(&file).as_ptr()), true)?;
        tempfile::TempPath::try_from_path(&file)?.persist_noclobber(desktop.join(name))?;
    }
    Ok(())
}

pub fn verify() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = install(&tmp.path().join("Test installation"))?;
    ensure!(install(&dir).is_err(), "Accepted nonempty folder");
    shortcut(&dir, Some(tmp.path()))?;
    ensure!(tmp.path().join("ZstdDrive.lnk").metadata()?.len() > 0);
    ensure!(shortcut(&dir, Some(tmp.path())).is_err());
    tmp.close()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_escape_and_damage() {
        for name in [
            "/test",
            "C:\\test",
            "../test",
            "dir\\..\\test",
            "file:stream",
            "foo.",
        ] {
            assert!(relative(name).is_err());
        }
        assert!(extract(b"damaged", "bad", Path::new(".")).is_err());
    }
}
