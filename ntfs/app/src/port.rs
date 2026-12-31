use anyhow::{Result, ensure};
use std::{
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::Storage::InstallableFileSystems::*;
use windows_sys::Win32::System::{
    IO::{GetOverlappedResult, OVERLAPPED},
    Threading::CreateEventW,
};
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

// Use aligned heap buffers. Filter Manager prepends its own message/reply
// headers and passes only the payload back to the minifilter.
pub fn listen(
    handler: impl Fn(&Path, &Request, &[u8]) -> Result<(u64, Vec<u8>)> + Send + Sync + 'static,
) -> Result<Arc<OwnedHandle>> {
    let mut handle = null_mut();
    let hr = unsafe {
        FilterConnectCommunicationPort(wide(PORT).as_ptr(), 0, null(), 0, null(), &mut handle)
    };
    ensure!(
        hr >= 0,
        "ZdFilter port {hr:#x}. Close any other worker. If the installed filter is from another version, restore your folders before upgrading."
    );
    let port = Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) });
    let handler = Arc::new(handler);
    for _ in 0..4 {
        let port = port.clone();
        let callback = handler.clone();
        std::thread::spawn(move || {
            let h = port.as_raw_handle();
            let event = unsafe { CreateEventW(null(), 1, 0, null()) };
            if event.is_null() {
                std::process::exit(2)
            }
            let _event = unsafe { OwnedHandle::from_raw_handle(event) };
            let mut inbox =
                vec![0u64; (size_of::<FILTER_MESSAGE_HEADER>() + MAX_PACKET).div_ceil(8)];
            let mut out =
                vec![0u64; (size_of::<FILTER_REPLY_HEADER>() + RESPONSE + MAX_IO).div_ceil(8)];
            loop {
                let header = inbox.as_mut_ptr().cast::<FILTER_MESSAGE_HEADER>();
                // A NULL OVERLAPPED on a shared asynchronous port can wake a
                // different receiver. Give every in-flight receive its own event.
                let mut ov = OVERLAPPED {
                    hEvent: event,
                    ..Default::default()
                };
                let hr = unsafe { FilterGetMessage(h, header, (inbox.len() * 8) as u32, &mut ov) };
                let mut received = 0;
                if (hr < 0 && hr != 0x800703e5u32 as i32)
                    || unsafe { GetOverlappedResult(h, &ov, &mut received, 1) } == 0
                    || received < (size_of::<FILTER_MESSAGE_HEADER>() + HEADER) as u32
                {
                    eprintln!("Filter disconnected {hr:#x}");
                    std::process::exit(2)
                }
                let msg = unsafe { *header };
                let pkt = unsafe { header.add(1).cast::<u8>() };
                let req = unsafe { pkt.cast::<Request>().read_unaligned() };
                let n = req.namesize as usize;
                let count = req.count as usize;
                let mut result = Err(anyhow::anyhow!("Bad filter request"));
                if received as usize
                    == size_of::<FILTER_MESSAGE_HEADER>()
                        + HEADER
                        + n
                        + if req.op == WRITE { count } else { 0 }
                    && n > 0
                    && n <= MAX_NAME * 2
                    && n.is_multiple_of(2)
                    && count <= MAX_IO
                {
                    let name =
                        unsafe { std::slice::from_raw_parts(pkt.add(HEADER).cast::<u16>(), n / 2) };
                    let name = PathBuf::from(std::ffi::OsString::from_wide(name));
                    let bytes = unsafe {
                        std::slice::from_raw_parts(
                            pkt.add(HEADER + n),
                            if req.op == WRITE { count } else { 0 },
                        )
                    };
                    result = callback(&name, &req, bytes);
                }
                if msg.ReplyLength == 0 {
                    continue;
                }
                let reply = out.as_mut_ptr().cast::<FILTER_REPLY_HEADER>();
                let mut len = size_of::<FILTER_REPLY_HEADER>();
                let status = match result {
                    Ok((size, data)) if data.len() <= count => {
                        out[2] = size;
                        out[3] = if req.op == WRITE {
                            req.count as u64
                        } else {
                            data.len() as u64
                        };
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                data.as_ptr(),
                                out.as_mut_ptr().add(4).cast(),
                                data.len(),
                            );
                        }
                        len += RESPONSE + data.len();
                        0
                    }
                    Err(e) => {
                        eprintln!("Block request failed: {e:#}");
                        0xc000003eu32 as i32
                    }
                    _ => 0xc000000du32 as i32,
                };
                unsafe {
                    *reply = FILTER_REPLY_HEADER {
                        Status: status,
                        MessageId: msg.MessageId,
                    };
                }
                let hr = unsafe { FilterReplyMessage(h, reply, len as u32) };
                if hr < 0 {
                    eprintln!(
                        "Reply failed {hr:#x} id={} op={} offset={} len={len}",
                        msg.MessageId, req.op, req.offset
                    )
                }
            }
        });
    }
    Ok(port)
}
const _: () =
    assert!(size_of::<FILTER_REPLY_HEADER>() == 16 && size_of::<FILTER_MESSAGE_HEADER>() == 16);

pub fn cache(port: &OwnedHandle, op: u32, mib: u32) -> Result<CacheStats> {
    let cmd = [op, mib];
    let mut stats = CacheStats::default();
    let mut used = 0;
    let size = size_of::<CacheStats>() as u32;
    let hr = unsafe {
        FilterSendMessage(
            port.as_raw_handle(),
            cmd.as_ptr().cast(),
            8,
            std::ptr::addr_of_mut!(stats).cast(),
            size,
            &mut used,
        )
    };
    ensure!(
        hr >= 0 && used == size,
        "Driver cache control failed ({hr:#x}, {used} bytes)"
    );
    Ok(stats)
}
