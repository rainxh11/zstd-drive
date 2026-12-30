//! Optional process boundary. No driver, DLL or shader is loaded in the mount process.
use super::Frame;
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub enum Backend {
    DirectStorage,
    RuntimeCpu,
    Compute,
}
impl Backend {
    pub fn built(self) -> bool {
        match self {
            Self::Compute => cfg!(feature = "compute"),
            Self::DirectStorage | Self::RuntimeCpu => cfg!(feature = "directstorage"),
        }
    }
}
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct Device {
    pub adapter: String,
    pub luid: u64,
    pub flags: u32,
    pub execution: String,
    pub pid: u32,
}
#[derive(Default)]
pub struct Times {
    pub decode_us: u64,
    pub readback_us: u64,
}
pub type Verified = (Frame, Arc<[u8]>);
pub struct Worker {
    input: Option<ChildStdin>,
    output: ChildStdout,
    deadline: Arc<Mutex<Option<Instant>>>,
    supervisor: Option<thread::JoinHandle<()>>,
    file: bool,
    pub device: Device,
}
fn fail(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
fn word(r: &mut ChildStdout) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn status(r: &mut ChildStdout) -> io::Result<()> {
    let code = word(r)?;
    if code != 0 {
        return Err(fail(format!("device error 0x{code:08x}")));
    }
    Ok(())
}
impl Worker {
    pub fn open(backend: Backend, path: Option<&Path>) -> io::Result<Self> {
        if !backend.built() {
            return Err(fail("backend excluded from build"));
        }
        let dir = std::env::current_exe()?.with_file_name("gpu");
        let exe = match backend {
            Backend::DirectStorage | Backend::RuntimeCpu => "directstorage.exe",
            Backend::Compute => "compute.exe",
        };
        if !matches!(backend, Backend::Compute)
            && ["dstorage.dll", "dstoragecore.dll"]
                .iter()
                .any(|p| !dir.join(p).is_file())
        {
            return Err(fail("optional DirectStorage runtime missing"));
        }
        let mut cmd = Command::new(dir.join(exe));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if matches!(backend, Backend::RuntimeCpu) {
            cmd.arg("--cpu");
        }
        if let Some(p) = path {
            cmd.arg(p);
        }
        let mut child = cmd
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let output = child.stdout.take().ok_or_else(|| fail("missing output"))?;
        let input = child.stdin.take();
        let deadline = Arc::new(Mutex::new(Some(Instant::now() + Duration::from_secs(15))));
        let stop = deadline.clone();
        let supervisor = thread::Builder::new()
            .name("gpu-watchdog".into())
            .spawn(move || {
                loop {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    if stop
                        .lock()
                        .map_or(true, |v| v.is_some_and(|t| Instant::now() >= t))
                    {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    thread::park_timeout(Duration::from_millis(50));
                }
            })?;
        let mut w = Self {
            input,
            output,
            deadline,
            supervisor: Some(supervisor),
            file: path.is_some(),
            device: Device::default(),
        };
        status(&mut w.output)?;
        let flags = word(&mut w.output)?;
        let luid = u64::from(word(&mut w.output)?) | (u64::from(word(&mut w.output)?) << 32);
        let mut name = [0; 256];
        w.output.read_exact(&mut name)?;
        let utf16: Vec<_> = name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes(*x))
            .take_while(|x| *x != 0)
            .collect();
        if matches!(backend, Backend::RuntimeCpu) && flags & 4 == 0 {
            return Err(fail("Runtime did not confirm CPU fallback"));
        }
        let execution = if flags & 4 != 0 {
            "Runtime CPU fallback"
        } else if flags == 256 {
            "D3D12 compute shader"
        } else if flags & 3 != 0 {
            "GPU reported / trace pending"
        } else {
            return Err(fail("unsupported queue"));
        };
        w.device = Device {
            adapter: String::from_utf16_lossy(&utf16),
            flags,
            luid,
            execution: execution.into(),
            pid,
        };
        w.arm(None)?;
        Ok(w)
    }
    fn arm(&self, t: Option<Instant>) -> io::Result<()> {
        *self.deadline.lock().map_err(|_| fail("watchdog"))? = t;
        Ok(())
    }
    pub fn compare(&mut self, batch: &[Verified]) -> io::Result<Times> {
        let total = batch
            .iter()
            .try_fold(0usize, |n, b| n.checked_add(b.1.len()))
            .unwrap_or(usize::MAX);
        if batch.is_empty()
            || batch.len() > 256
            || total > 16 << 20
            || batch.iter().any(|(f, b)| {
                f.codec != 1
                    || f.payload.is_empty()
                    || f.payload.len() > b.len()
                    || b.len() > 1 << 20
            })
        {
            return Err(fail("unsupported batch"));
        }
        self.arm(Some(Instant::now() + Duration::from_secs(10)))?;
        let mut w = io::BufWriter::new(self.input.as_mut().ok_or_else(|| fail("closed"))?);
        w.write_all(&(batch.len() as u32).to_le_bytes())?;
        for (f, b) in batch {
            w.write_all(&(f.payload.len() as u32).to_le_bytes())?;
            w.write_all(&(b.len() as u32).to_le_bytes())?;
            w.write_all(&f.offset.to_le_bytes())?;
            if !self.file {
                w.write_all(&f.payload)?;
            }
        }
        w.flush()?;
        drop(w);
        status(&mut self.output)?;
        let t = Times {
            decode_us: word(&mut self.output)?.into(),
            readback_us: word(&mut self.output)?.into(),
        };
        let mut out = vec![0; total];
        self.output.read_exact(&mut out)?;
        verify(batch, &out)?;
        self.arm(None)?;
        Ok(t)
    }
}
fn verify(batch: &[Verified], mut out: &[u8]) -> io::Result<()> {
    for (_, expected) in batch {
        if !out.starts_with(expected) {
            return Err(fail("GPU mismatch, backend disabled"));
        }
        out = &out[expected.len()..];
    }
    if !out.is_empty() {
        return Err(fail("extra output"));
    }
    Ok(())
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.arm(Some(Instant::now() + Duration::from_secs(2)));
        if let Some(h) = self.supervisor.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}
#[derive(serde::Serialize, Default, Clone)]
pub struct Report {
    pub requested: String,
    pub active: String,
    pub reason: String,
    pub device: Option<Device>,
    pub batches: u64,
    pub frames: u64,
    pub skipped: u64,
    pub decode_us: u64,
    pub readback_us: u64,
}
// The callback is the sole completion owner. This queue can only publish
// diagnostics. Dropping its receiver retires queued work on any error.
fn drain(
    rx: mpsc::Receiver<Vec<Verified>>,
    report: &Mutex<Report>,
    cancelled: &std::sync::atomic::AtomicBool,
    mut execute: impl FnMut(&[Verified]) -> io::Result<Times>,
) -> io::Result<()> {
    use std::sync::atomic::Ordering::Acquire;
    while let Ok(batch) = rx.recv() {
        if cancelled.load(Acquire) {
            break;
        }
        let t = execute(&batch)?;
        if cancelled.load(Acquire) {
            break;
        }
        if let Ok(mut r) = report.lock() {
            r.batches += 1;
            r.frames += batch.len() as u64;
            r.decode_us += t.decode_us;
            r.readback_us += t.readback_us;
        }
    }
    Ok(())
}
pub struct Shadow {
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    sender: Option<mpsc::SyncSender<Vec<Verified>>>,
    pub report: Arc<Mutex<Report>>,
}
impl Drop for Shadow {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
impl Shadow {
    pub fn new(mode: &str) -> Self {
        let report = Arc::new(Mutex::new(Report {
            requested: mode.into(),
            active: if mode == "off" { "cpu" } else { "probing" }.into(),
            reason: if mode == "off" {
                "disabled"
            } else {
                "no qualified live bins, CPU output only"
            }
            .into(),
            ..Default::default()
        }));
        if mode == "off" {
            return Self {
                cancelled: Default::default(),
                sender: None,
                report,
            };
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<Verified>>(1);
        let state = report.clone();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancelled.clone();
        let spawned = thread::Builder::new()
            .name("zdrive-shadow".into())
            .spawn(move || {
                let run = || -> io::Result<()> {
                    let mut worker = Worker::open(Backend::DirectStorage, None)?;
                    if worker.device.flags & 4 != 0 {
                        return Err(fail("DirectStorage selected CPU fallback"));
                    }
                    if let Ok(mut r) = state.lock() {
                        r.device = Some(worker.device.clone());
                        r.active = "shadow".into();
                    }
                    drain(rx, &state, &stop, |batch| worker.compare(batch))
                };
                if let Err(e) = run()
                    && let Ok(mut r) = state.lock()
                {
                    r.active = "cpu".into();
                    r.reason = e.to_string();
                }
            });
        if let Err(error) = spawned
            && let Ok(mut r) = report.lock()
        {
            r.active = "cpu".into();
            r.reason = error.to_string();
        }
        Self {
            cancelled,
            sender: Some(tx),
            report,
        }
    }
    pub fn eligible(&self, len: usize) -> bool {
        len >= 4 << 20
            && self.sender.is_some()
            && self.report.try_lock().is_ok_and(|r| r.active != "cpu")
    }
    pub fn submit(&self, b: Vec<Verified>) {
        if let Some(tx) = &self.sender
            && (b.len() < 16
                || b.iter().map(|p| p.1.len()).sum::<usize>() < 4 << 20
                || tx.try_send(b).is_err())
            && let Ok(mut r) = self.report.lock()
        {
            r.skipped += 1;
        }
    }
}
#[test]
fn independent_output_only() {
    let batch = vec![(
        Frame {
            codec: 1,
            digest: [0; 32],
            offset: 0,
            payload: vec![1],
        },
        Arc::<[u8]>::from([1, 2]),
    )];
    for data in [&[0, 0][..], &[1], &[1, 2, 3]] {
        assert!(verify(&batch, data).is_err());
    }
    assert!(verify(&batch, &[1, 2]).is_ok());
    assert!(!Shadow::new("off").eligible(16 << 20));
}
#[test]
fn failure_retires_queue_and_cancel_suppresses_late_completion() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for fault in ["timeout", "device removed", "mismatch", "cancel"] {
        let (tx, rx) = mpsc::sync_channel(2);
        let report = Mutex::new(Report::default());
        let cancelled = AtomicBool::default();
        let plain: Arc<[u8]> = Arc::from([1, 2, 3]);
        for _ in 0..2 {
            tx.send(vec![(
                Frame {
                    codec: 1,
                    digest: [0; 32],
                    offset: 0,
                    payload: vec![1],
                },
                plain.clone(),
            )])
            .unwrap();
        }
        let mut starts = 0;
        let result = drain(rx, &report, &cancelled, |b| {
            starts += 1;
            assert_eq!(b[0].1[..], plain[..]);
            match fault {
                "cancel" => {
                    cancelled.store(true, Ordering::Release);
                    Ok(Times::default())
                }
                "mismatch" => verify(b, &[9, 2, 3]).map(|_| Times::default()),
                _ => Err(fail(fault)),
            }
        });
        assert_eq!(result.is_ok(), fault == "cancel");
        assert_eq!(starts, 1);
        assert_eq!(report.lock().unwrap().batches, 0);
        assert_eq!(Arc::strong_count(&plain), 1);
        assert!(tx.try_send(vec![]).is_err());
    }
}
