use crate::blocks::Index;
use crate::codec::{self, Record};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{self, Seek},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*},
};
use zd_wire::{GUID, PAYLOAD_BYTES, TAG};

const HEADER: usize = 24;
fn checked(ok: i32) -> Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
fn ioctl(f: &File, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize> {
    let mut used = 0;
    unsafe {
        checked(DeviceIoControl(
            f.as_raw_handle(),
            code,
            if input.is_empty() {
                null()
            } else {
                input.as_ptr().cast()
            },
            input.len() as u32,
            if output.is_empty() {
                null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            output.len() as u32,
            &mut used,
            null_mut(),
        ))?;
    }
    Ok(used as usize)
}
fn info(f: &File) -> Result<BY_HANDLE_FILE_INFORMATION> {
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        checked(GetFileInformationByHandle(f.as_raw_handle(), &mut i))?;
    }
    Ok(i)
}
pub fn final_name(f: &File, flags: u32) -> Result<PathBuf> {
    let mut b = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(f.as_raw_handle(), b.as_mut_ptr(), b.len() as u32, flags)
    } as usize;
    ensure!(len > 0 && len < b.len(), "Could not resolve file identity");
    Ok(std::ffi::OsString::from_wide(&b[..len]).into())
}
pub fn root(path: &Path) -> Result<(PathBuf, PathBuf)> {
    ensure!(path.is_absolute(), "Select an absolute local folder");
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let attr = info(&dir)?.dwFileAttributes;
    ensure!(
        attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            == FILE_ATTRIBUTE_DIRECTORY,
        "Select a regular directory"
    );
    let mut fs = [0u16; 32];
    unsafe {
        checked(GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            32,
        ))?;
    }
    ensure!(
        fs.starts_with(&[78, 84, 70, 83, 0]),
        "Only NTFS is supported"
    );
    let dos = final_name(&dir, VOLUME_NAME_DOS)?;
    let name = dos
        .to_str()
        .context("Folder is not Unicode")?
        .strip_prefix(r"\\?\")
        .context("Local folders only")?;
    ensure!(
        name.as_bytes().get(1) == Some(&b':') && name.len() > 3,
        "Choose a directory below a local drive root"
    );
    Ok((PathBuf::from(name), final_name(&dir, VOLUME_NAME_NT)?))
}
fn raw(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?)
}
fn tag(record: Option<Record>) -> Vec<u8> {
    let mut b = Vec::from(TAG.to_le_bytes());
    b.extend(
        if record.is_some() {
            PAYLOAD_BYTES as u32
        } else {
            0
        }
        .to_le_bytes(),
    );
    b.extend(GUID);
    if let Some(r) = record {
        b.extend(r.encode())
    }
    b
}
fn read_tag(f: &File) -> Result<Option<Record>> {
    let mut buf = [0u8; 16384];
    let n = ioctl(f, FSCTL_GET_REPARSE_POINT, &[], &mut buf)?;
    if n < HEADER || buf[..4] != TAG.to_le_bytes() || buf[8..HEADER] != GUID {
        return Ok(None);
    }
    ensure!(
        n == HEADER + PAYLOAD_BYTES && buf[4..6] == (PAYLOAD_BYTES as u16).to_le_bytes(),
        "Bad ZstdDrive tag"
    );
    Ok(Some(Record::parse(&buf[HEADER..n])?))
}
fn stream(path: &Path, base: &BY_HANDLE_FILE_INFORMATION, new: bool) -> Result<(File, PathBuf)> {
    let mut name = path.as_os_str().to_owned();
    name.push(":ZstdDrive.030");
    let path = PathBuf::from(name);
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .create_new(new)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .context("Open ZstdDrive data stream")?;
    let ads = info(&f)?;
    ensure!(
        ads.dwVolumeSerialNumber == base.dwVolumeSerialNumber
            && ads.nFileIndexHigh == base.nFileIndexHigh
            && ads.nFileIndexLow == base.nFileIndexLow,
        "File identity changed"
    );
    Ok((f, path))
}
fn stamp(file: &File, base: &BY_HANDLE_FILE_INFORMATION) -> Result<()> {
    unsafe {
        checked(SetFileTime(
            file.as_raw_handle(),
            null(),
            &base.ftLastAccessTime,
            &base.ftLastWriteTime,
        ))
    }
}
fn check_path(f: &File, root: &Path) -> Result<()> {
    let actual = final_name(f, VOLUME_NAME_NT)?;
    ensure!(
        actual.starts_with(root) && actual != root,
        "Outside selected folder"
    );
    Ok(())
}

// Query each stream separately. EOF stays at the original logical length.
fn allocation(f: &File, sparse: bool) -> Result<u64> {
    // FileCompressionInfo reports EOF for ordinary streams, whereas the
    // standard allocation includes the last partially filled cluster.
    if !sparse {
        let mut info = FILE_STANDARD_INFO::default();
        unsafe {
            checked(GetFileInformationByHandleEx(
                f.as_raw_handle(),
                FileStandardInfo,
                std::ptr::addr_of_mut!(info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            ))?;
        }
        return Ok(info.AllocationSize.try_into()?);
    }
    let mut info = FILE_COMPRESSION_INFO::default();
    unsafe {
        checked(GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileCompressionInfo,
            std::ptr::addr_of_mut!(info).cast(),
            size_of::<FILE_COMPRESSION_INFO>() as u32,
        ))?;
    }
    Ok(info.CompressedFileSize.try_into()?)
}
pub fn inspect(path: &Path) -> Result<serde_json::Value> {
    let f = raw(path)?;
    let base = info(&f)?;
    let data = allocation(&f, base.dwFileAttributes & FILE_ATTRIBUTE_SPARSE_FILE != 0)?;
    let record = if base.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        read_tag(&f)?
    } else {
        None
    };
    let payload = if let Some(r) = record {
        let (mut ads, _) = stream(path, &base, false)?;
        if r.indexed {
            let index = Index::load(&mut ads, r.digest)?;
            ensure!(
                index.size == f.metadata()?.len(),
                "Logical length differs from placeholder"
            );
            index.extract(&mut ads, io::sink())?;
        } else {
            codec::decode(&mut ads, io::sink(), r)?;
        }
        allocation(&ads, false)?
    } else {
        0
    };
    Ok(
        serde_json::json!({"logical":f.metadata()?.len(),"tagged":record.is_some(),
        "data_allocated":data,"stream_allocated":payload,"allocated":data+payload}),
    )
}

pub fn pack(path: &Path, root: &Path, pool: &rayon::ThreadPool) -> Result<Option<Record>> {
    let mut file = raw(path)?;
    let base = info(&file)?;
    let size = file.metadata()?.len();
    let skip = FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_SPARSE_FILE
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_READONLY;
    if base.nNumberOfLinks != 1
        || base.dwFileAttributes & skip != 0
        || !(64 * 1024..=codec::LIMIT).contains(&size)
    {
        return Ok(None);
    }
    check_path(&file, root)?;
    let (mut ads, name) = stream(path, &base, true)?;
    // Never punch a hole until the verified alternate stream AND its recovery
    // tag have reached NTFS. Once tagged, any failure leaves both intact.
    let mut committed = false;
    let result = (|| -> Result<Option<Record>> {
        let r = Index::create(&mut file, &mut ads, size, pool)?;
        if r.stored + 8192 >= size {
            return Ok(None);
        }
        let index = Index::load(&mut ads, r.digest)?;
        let digest = index.extract(&mut ads, io::sink())?;
        file.rewind()?;
        let mut source = blake3::Hasher::new();
        io::copy(&mut file, &mut source)?;
        ensure!(
            &digest == source.finalize().as_bytes(),
            "Source changed during compression"
        );
        ensure!(file.metadata()?.len() == size, "Source size changed");
        ioctl(&file, FSCTL_SET_REPARSE_POINT, &tag(Some(r)), &mut [])
            .context("Set recovery tag")?;
        committed = true;
        file.sync_all()?;
        ioctl(&file, FSCTL_SET_SPARSE, &[], &mut []).context("Mark sparse")?;
        let mut range = [0u8; 16];
        range[8..].copy_from_slice(&size.to_le_bytes());
        ioctl(&file, FSCTL_SET_ZERO_DATA, &range, &mut []).context("Deallocate sparse range")?;
        file.sync_all()?;
        Ok(Some(r))
    })();
    drop(ads);
    if !committed {
        let _ = std::fs::remove_file(name);
    }
    stamp(&file, &base)?;
    result
}
pub fn restore(path: &Path, root: &Path) -> Result<Option<Record>> {
    let mut file = raw(path)?;
    check_path(&file, root)?;
    let base = info(&file)?;
    if base.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(None);
    }
    let Some(mut r) = read_tag(&file)? else {
        return Ok(None);
    };
    ensure!(
        base.nNumberOfLinks == 1 && (r.indexed || file.metadata()?.len() == r.size),
        "Placeholder changed"
    );
    let (mut ads, name) = stream(path, &base, false)?;
    let expected = if r.indexed {
        let index = Index::load(&mut ads, r.digest)?;
        r.size = index.size;
        r.stored = ads.metadata()?.len();
        let hash = index.extract(&mut ads, &mut file)?;
        file.set_len(index.size)?;
        hash
    } else {
        ensure!(ads.metadata()?.len() == r.stored, "Stored size mismatch");
        codec::decode(&mut ads, &mut file, r)?;
        r.digest
    };
    file.sync_all()?;
    file.rewind()?;
    let mut hash = blake3::Hasher::new();
    io::copy(&mut file, &mut hash)?;
    ensure!(
        hash.finalize().as_bytes() == &expected,
        "Restored data failed verification"
    );
    if base.dwFileAttributes & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
        ioctl(&file, FSCTL_SET_SPARSE, &[0], &mut []).context("Clear sparse flag")?;
    }
    ioctl(&file, FSCTL_DELETE_REPARSE_POINT, &tag(None), &mut []).context("Remove recovery tag")?;
    file.sync_all()?;
    drop(ads);
    std::fs::remove_file(name).context("Retire verified stream")?;
    stamp(&file, &base)?;
    Ok(Some(r))
}
// One validated read stream per shard. Keep the ADS handle open with write
// sharing denied, so the cached table cannot change beneath the decoder.
// Writes and explicit restores close it before acquiring an exclusive stream.
struct Reader {
    path: PathBuf,
    id: [u8; 32],
    stream: File,
    index: Index,
}
#[derive(Default)]
pub struct Slot(Option<Reader>);
impl Slot {
    pub fn forget(&mut self, id: [u8; 32]) {
        if self.0.as_ref().is_some_and(|r| r.id == id) {
            self.0 = None;
        }
    }
    pub fn transfer(
        &mut self,
        path: &Path,
        root: &Path,
        req: &zd_wire::Request,
        bytes: &[u8],
    ) -> Result<(u64, Vec<u8>)> {
        let read = req.op == zd_wire::READ;
        if read
            && let Some(r) = &mut self.0
            && r.id == req.id
            && r.path == path
        {
            return Ok((
                r.index.size,
                r.index
                    .read_at(&mut r.stream, req.offset, req.count as usize)?,
            ));
        }
        self.0 = None;
        let mut name = path.as_os_str().to_owned();
        name.push(":ZstdDrive.030");
        let mut f = OpenOptions::new()
            .read(true)
            .write(!read)
            .share_mode(if read {
                FILE_SHARE_READ | FILE_SHARE_DELETE
            } else {
                0
            })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(name)
            .context("Open block stream")?;
        check_path(&f, root)?;
        let idx = Index::load(&mut f, req.id)?;
        match req.op {
            zd_wire::READ => {
                let data = idx.read_at(&mut f, req.offset, req.count as usize)?;
                let size = idx.size;
                self.0 = Some(Reader {
                    path: path.to_owned(),
                    id: req.id,
                    stream: f,
                    index: idx,
                });
                Ok((size, data))
            }
            zd_wire::WRITE | zd_wire::RESIZE | zd_wire::ALLOCATION => {
                // Allocation requests may shorten EOF, never extend it.
                if (req.op == zd_wire::ALLOCATION && req.offset >= idx.size)
                    || (req.op == zd_wire::RESIZE && req.offset == idx.size)
                {
                    return Ok((idx.size, vec![]));
                }
                let next = idx.change(
                    &mut f,
                    req.offset,
                    (req.op == zd_wire::WRITE).then_some(bytes),
                )?;
                Ok((next.size, vec![]))
            }
            _ => anyhow::bail!("Unexpected block operation"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guid_tag_layout() {
        assert_eq!(tag(None).len(), 24);
        let r = Record {
            size: 90000,
            stored: 158,
            digest: [5; 32],
            indexed: true,
        };
        let b = tag(Some(r));
        assert_eq!(&b[4..8], &[56, 0, 0, 0]);
        assert_eq!(Record::parse(&b[24..]).unwrap(), r);
    }
}
