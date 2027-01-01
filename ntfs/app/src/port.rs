//! Short-lived administrator control connection. No file traffic crosses it.
use crate::{
    policy::{Rule, Settings},
    storage,
};
use anyhow::{Result, ensure};
use std::{
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::Storage::InstallableFileSystems::*;
use zd_wire::*;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn attach(path: &Path) -> Result<()> {
    let drive = wide(&path.to_str().unwrap()[..2]);
    let filter = wide("ZdFilter");
    let mut instance = Default::default();
    unsafe {
        if FilterInstanceCreate(filter.as_ptr(), drive.as_ptr(), null(), &mut instance) >= 0 {
            FilterInstanceClose(instance);
            return Ok(());
        }
        let hr = FilterAttach(filter.as_ptr(), drive.as_ptr(), null(), 0, null_mut());
        ensure!(
            hr >= 0,
            "Attach ZdFilter to {} failed ({hr:#x})",
            path.display()
        );
    }
    Ok(())
}

pub struct Control(OwnedHandle);
fn string(packet: &mut Vec<u8>, value: impl Iterator<Item = u16>) -> Result<()> {
    let v = value.collect::<Vec<_>>();
    ensure!(v.len() <= MAX_NAME, "Path or rule too long");
    packet.extend((v.len() as u32).to_le_bytes());
    for c in v {
        packet.extend(c.to_le_bytes())
    }
    Ok(())
}
impl Control {
    pub fn open() -> Result<Self> {
        let mut h = null_mut();
        let hr = unsafe {
            FilterConnectCommunicationPort(
                wide(PORT).as_ptr(),
                FLT_PORT_FLAG_SYNC_HANDLE,
                null(),
                0,
                null(),
                &mut h,
            )
        };
        ensure!(
            hr >= 0,
            "Cannot open ZdFilter control port ({hr:#x}). Check the installed driver version and administrator rights."
        );
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(h) }))
    }
    pub fn send(&self, msg: &[u8]) -> Result<u64> {
        ensure!(msg.len() <= MAX_CONFIG, "Folder policy is too large");
        let mut used = 0;
        let mut reply = 0u64;
        let hr = unsafe {
            FilterSendMessage(
                self.0.as_raw_handle(),
                msg.as_ptr().cast(),
                msg.len() as u32,
                std::ptr::addr_of_mut!(reply).cast(),
                8,
                &mut used,
            )
        };
        ensure!(
            hr >= 0 && used == 8,
            "ZdFilter rejected the request ({hr:#x})"
        );
        if reply >> 63 != 0 {
            let stage = match (reply >> 32) as u32 & 0x7fff_ffff {
                1 => "Read the configuring account",
                2 => "Set access to the statistics page",
                3 => "Create the statistics page",
                4 => "Reference the statistics page",
                5 => "Map the statistics page",
                _ => "Execute filter command",
            };
            anyhow::bail!("{stage} failed (NTSTATUS {:#010x})", reply as u32);
        }
        Ok(reply)
    }
    pub fn apply(&self, settings: &Settings) -> Result<()> {
        let mut msg = CONFIGURE.to_le_bytes().to_vec();
        msg.extend((settings.compression_threads() as u32).to_le_bytes());
        msg.extend(settings.cache_limit().to_le_bytes());
        msg.extend((settings.folders.len() as u32).to_le_bytes());
        msg.extend(&blake3::hash(&serde_json::to_vec(settings)?).as_bytes()[..8]);
        for p in &settings.folders {
            let (dos, nt) = storage::root(p)?;
            attach(&dos)?;
            string(&mut msg, nt.as_os_str().encode_wide())?;
            let rule = settings.rules.get(p).unwrap_or(&settings.rule);
            msg.extend((matches!(rule, Rule::Include(_)) as u32).to_le_bytes());
            let extensions = crate::policy::extensions(rule.list())
                .collect::<Vec<_>>()
                .join("\0");
            string(&mut msg, extensions.encode_utf16())?;
        }
        self.send(&msg)?;
        Ok(())
    }
    pub fn restore(&self, path: &Path) -> Result<()> {
        let mut msg = RESTORE.to_le_bytes().to_vec();
        string(&mut msg, storage::root(path)?.1.as_os_str().encode_wide())?;
        self.send(&msg)?;
        Ok(())
    }
    pub fn fixture(&self, path: &Path, threads: usize) -> Result<u64> {
        let nt = storage::final_name(
            &std::fs::File::open(path)?,
            windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_NT,
        )?;
        let mut msg = PACK_FIXTURE.to_le_bytes().to_vec();
        msg.extend((threads as u32).to_le_bytes());
        string(&mut msg, nt.as_os_str().encode_wide())?;
        let stored = self.send(&msg)?;
        ensure!(stored != 0, "Benchmark file was skipped");
        Ok(stored)
    }
}
