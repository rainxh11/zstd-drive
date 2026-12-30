use crate::{Metadata, Report, Volume};
use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Debug)]
pub struct Create {
    pub windows_metadata: bool,
    pub path: PathBuf,
    pub quota: u64,
    pub chunk_kib: u16,
    pub level: u8,
}
/// Match Windows' binary sizing while using the short unit names in the picker.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QuotaUnit {
    MB,
    #[default]
    GB,
    TB,
}
impl QuotaUnit {
    pub const ALL: [Self; 3] = [Self::MB, Self::GB, Self::TB];
    pub const MAX: u16 = 1024;
    pub fn bytes(self, amount: u16) -> u64 {
        let shift = match self {
            Self::MB => 20,
            Self::GB => 30,
            Self::TB => 40,
        };
        u64::from(amount.clamp(1, Self::MAX)) << shift
    }
}
pub fn native(exe: &Path) -> Result<Command> {
    ensure!(
        exe.is_absolute() && exe.is_file(),
        "Missing tool {}. Extract the complete portable package.",
        exe.display()
    );
    #[allow(unused_mut)]
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.stdin(Stdio::null());
    Ok(cmd)
}
fn validate_status(success: bool, err: &[u8]) -> Result<()> {
    let text = String::from_utf8_lossy(err);
    let lower = text.to_lowercase();
    let tip = if lower.contains("busy") || lower.contains("lock") {
        "Close the mounted volume before using offline tools."
    } else if lower.contains("format") {
        "Use the matching recovery tool on an independent copy."
    } else if lower.contains("acl") || lower.contains("denied") {
        "Use a new private directory under your own account."
    } else {
        "Keep the original directory intact."
    };
    ensure!(success, "Command failed. {tip} {}", text.trim());
    Ok(())
}
fn decode<T: DeserializeOwned>(ok: bool, bytes: &[u8], err: &[u8]) -> Result<T> {
    validate_status(ok, err)?;
    serde_json::from_slice(bytes).context("Incomplete or incompatible command result")
}
fn run<T: DeserializeOwned>(cmd: &mut Command) -> Result<T> {
    let result = cmd.output().context("Could not run zdrive.exe")?;
    decode(result.status.success(), &result.stdout, &result.stderr)
}
pub fn compatible(cli: &Path) -> Result<()> {
    let feature: serde_json::Value = run(native(cli)?.arg("features"))?;
    ensure!(
        feature["format"] == 2,
        "This desktop requires a matching format 2 zdrive.exe. Extract the complete package."
    );
    Ok(())
}
pub fn inspect(cli: &Path, path: &Path) -> Result<Volume> {
    #[cfg(windows)]
    zd_platform::recovery_path(path)?;
    let info: Metadata = run(native(cli)?.arg("inspect").arg(path))?;
    info.validate()?;
    Ok(Volume {
        path: path.into(),
        info,
    })
}
pub fn create(cli: &Path, v: Create) -> Result<Volume> {
    ensure!(
        v.path.is_absolute()
            && v.path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("zdrive")),
        "Choose a new absolute .zdrive path."
    );
    ensure!(
        v.quota > 0 && [16, 64, 128, 256].contains(&v.chunk_kib) && (1..=9).contains(&v.level),
        "Invalid capacity or compression settings."
    );
    #[cfg(windows)]
    zd_platform::backing(&v.path, true)
        .context("Choose an absent file in a private or new local NTFS folder.")?;
    let mut command = native(cli)?;
    command.arg("create");
    if v.windows_metadata {
        command.arg("--windows-metadata");
    }
    let info: Metadata = run(command
        .arg(&v.path)
        .arg("--quota")
        .arg(v.quota.to_string())
        .arg("--chunk")
        .arg(format!("{}KiB", v.chunk_kib))
        .arg("--level")
        .arg(v.level.to_string()))?;
    info.validate()?;
    ensure!(
        info.windows_metadata == v.windows_metadata
            && info.quota == v.quota
            && info.chunk == u64::from(v.chunk_kib) * 1024
            && info.level == v.level,
        "Created metadata differs from the requested settings. Inspect the result."
    );
    Ok(Volume { path: v.path, info })
}
pub fn delete_container(cli: &Path, target: &crate::VolumeRef) -> Result<()> {
    let output = native(cli)?
        .arg("delete")
        .arg(&target.path)
        .arg("--uuid")
        .arg(target.uuid.to_string())
        .output()?;
    validate_status(output.status.success(), &output.stderr)
}

pub fn check(cli: &Path, path: &Path) -> Result<Report> {
    let r: Report = run(native(cli)?.arg("check").arg(path).arg("--full"))?;
    ensure!(r.full && r.nodes > 0, "Incomplete full check");
    Ok(r)
}

#[derive(serde::Deserialize)]
pub struct ShrinkResult {
    pub before: u64,
    pub allocated: u64,
    pub old_length: u64,
    pub length: u64,
}

#[cfg(windows)]
pub fn shrink(cli: &Path, volume: &Volume, mut progress: impl FnMut(u8)) -> Result<ShrinkResult> {
    let mut child = native(cli)?
        .arg("shrink")
        .arg(&volume.path)
        .arg("--uuid")
        .arg(volume.info.uuid.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut result = None;
    let mut last = 0;
    let out = child.stdout.take().context("Missing shrink stream")?;
    // Always drain the stream and wait for the child before allowing another job.
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if let Some(pct) = msg["percent"].as_u64() {
            if pct == 100 {
                result = serde_json::from_value(msg).ok();
            } else if pct < 100 && pct > last {
                progress(pct as u8);
                last = pct;
            }
        }
    }
    let output = child.wait_with_output()?;
    validate_status(output.status.success(), &output.stderr)?;
    result.context("Shrink result missing. Check the closed volume.")
}

pub fn destination(source: &Path, to: &Path) -> Result<()> {
    ensure!(
        to.is_absolute() && !to.try_exists()?,
        "Choose a new destination folder."
    );
    #[cfg(windows)]
    zd_platform::plain_path(to)?;
    let parent = to
        .parent()
        .context("Choose an output folder name.")?
        .canonicalize()?;
    let src = source
        .parent()
        .context("Invalid source path.")?
        .canonicalize()?;
    ensure!(
        !parent.starts_with(src),
        "Export outside the source directory."
    );
    Ok(())
}
#[derive(serde::Deserialize)]
struct Entry {
    path: PathBuf,
    dir: bool,
    size: u64,
    blake3: Option<String>,
    attrs: u32,
    times: [u64; 4],
}

fn stream(mut input: impl BufRead, mut manifest: impl Write) -> Result<u64> {
    let mut line = vec![];
    let mut count = 0;
    loop {
        line.clear();
        if input.by_ref().take(1 << 20).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        manifest.write_all(&line)?;
        manifest.flush()?;
        ensure!(
            line.ends_with(b"\n"),
            "Truncated or oversized export record"
        );
        let value: serde_json::Value = serde_json::from_slice(&line)?;
        ensure!(
            value["aborted"] != true,
            "Export aborted. {}",
            value["error"]
        );
        if value["path"] == "." && value["dir"] == true && value["windows"]["security"].is_array() {
            continue;
        }
        if value["manifest_only"] == true {
            ensure!(
                value["windows"]["symlink"].is_string()
                    && value["path"].as_str().is_some_and(|path| !path.is_empty()
                        && Path::new(path)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_)))),
                "Invalid link record"
            );
            continue;
        }
        let entry: Entry = serde_json::from_value(value)?;
        let _ = (entry.size, entry.attrs, entry.times);
        ensure!(
            !entry.path.as_os_str().is_empty()
                && entry
                    .path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && (entry.dir
                    || entry.blake3.is_some_and(
                        |hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    )),
            "Invalid export record"
        );
        count += 1;
    }
    Ok(count)
}
pub fn export(cli: &Path, path: &Path, to: &Path, manifest: &Path) -> Result<u64> {
    destination(path, to)?;
    let mut output = File::create_new(manifest).context("Could not create private manifest")?;
    let mut child = native(cli)?
        .arg("export")
        .arg(path)
        .arg(to)
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut err = child.stderr.take().context("missing error stream")?;
    let reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut result = vec![];
        err.by_ref().take(16384).read_to_end(&mut result)?;
        std::io::copy(&mut err, &mut std::io::sink())?;
        Ok(result)
    });
    let lines = stream(
        BufReader::new(child.stdout.take().context("missing manifest stream")?),
        &mut output,
    );
    let status = child.wait()?;
    let stderr = reader
        .join()
        .map_err(|_| anyhow::anyhow!("error stream failed"))??;
    output.sync_all()?;
    validate_status(status.success(), &stderr)?;
    ensure!(to.is_dir(), "Export folder was not created");
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units() {
        assert_eq!(QuotaUnit::default().bytes(2), 2 << 30);
        assert_eq!(QuotaUnit::MB.bytes(0), 1 << 20);
        assert_eq!(QuotaUnit::MB.bytes(1024), QuotaUnit::GB.bytes(1));
        assert_eq!(QuotaUnit::GB.bytes(1024), QuotaUnit::TB.bytes(1));
        assert_eq!(QuotaUnit::TB.bytes(u16::MAX), 1 << 50);
    }
    #[test]
    fn failed_and_incomplete_cli() {
        assert!(
            decode::<Report>(
                false,
                br#"{"full":true,"nodes":1,"logical":0,"orphans":0,"chunks":0}"#,
                b"busy"
            )
            .unwrap_err()
            .to_string()
            .contains("Close")
        );
        assert!(decode::<Metadata>(true, br#"{"quota":42"#, b"").is_err());
        assert!(native(Path::new("zdrive.exe")).is_err());
    }
    #[test]
    fn keep_windows_metadata_without_counting_links_as_exported_files() {
        let input = concat!(
            "{\"path\":\".\",\"dir\":true,\"windows\":{\"security\":[1,2,3]}}\n",
            "{\"path\":\"alias\",\"manifest_only\":true,\"windows\":{\"symlink\":\"folder\"}}\n",
            "{\"path\":\"folder\",\"dir\":true,\"size\":0,\"attrs\":16,\"times\":[0,0,0,0]}\n"
        );
        let mut out = Vec::new();
        assert_eq!(stream(input.as_bytes(), &mut out).unwrap(), 1);
        assert_eq!(out, input.as_bytes());
        assert!(stream(input.replace("alias", "../alias").as_bytes(), &mut out).is_err());
    }
    #[test]
    fn retains_partial_output() {
        let mut out = vec![];
        for row in ["{\"aborted\":true}\n", "{\"path\":", "{}\n"] {
            let old = out.len();
            assert!(stream(row.as_bytes(), &mut out).is_err());
            assert_eq!(&out[old..], row.as_bytes());
        }
        assert!(stream(&b"{}\n"[..], &mut [0u8; 1][..]).is_err());
        let row =
            "{\"path\":\"été day\",\"dir\":true,\"size\":0,\"attrs\":0,\"times\":[0,0,0,0]}\n";
        assert_eq!(stream(row.as_bytes(), &mut out).unwrap(), 1);
    }
    #[test]
    fn export_destination() {
        let t = tempfile::tempdir().unwrap();
        let parent = t.path().join("source");
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("été privé.zdrive");
        assert!(destination(&path, &parent.join("new")).is_err());
        assert!(destination(&path, t.path()).is_err());
        assert!(destination(&path, &t.path().join("résultat 1")).is_ok());
    }
}
#[derive(serde::Deserialize)]
pub struct Disk {
    pub drive: String,
    pub disk: u32,
    pub free: u64,
    pub usable: u64,
}
#[derive(serde::Deserialize)]
pub struct Device {
    pub adapter: String,
    pub execution: String,
}
#[derive(serde::Deserialize)]
pub struct Measurement {
    pub name: String,
    pub device: Option<Device>,
    pub error: Option<String>,
    pub mib_s: Option<f64>,
    pub p99_us: Option<u64>,
    pub readback_us: u64,
}
#[derive(serde::Deserialize)]
pub struct PhysicalRead {
    pub mib_s: Option<f64>,
    pub bytes: Option<u64>,
    pub error: Option<String>,
}
#[derive(serde::Deserialize)]
pub struct WriteMeasurement {
    pub encode_mib_s: f64,
    pub threads: u8,
    pub mib_s: f64,
}
#[derive(serde::Deserialize)]
pub struct Comparison {
    #[serde(default)]
    pub writes: Vec<WriteMeasurement>,
    pub direct: PhysicalRead,
    pub drive: String,
    pub disk: u32,
    pub logical: u64,
    pub allocated: u64,
    pub rows: Vec<Measurement>,
}
#[derive(Default)]
pub struct Bench {
    pub drives: Vec<Disk>,
    pub chosen: Option<char>,
    pub results: std::collections::BTreeMap<char, Comparison>,
    pub message: Option<String>,
    pub busy: bool,
    rx: Option<std::sync::mpsc::Receiver<Result<Outcome>>>,
}
enum Outcome {
    Drives(Vec<Disk>),
    Run(Comparison),
}
impl Bench {
    pub fn launch(&mut self, letter: Option<char>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message = None;
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let execute = || -> Result<Outcome> {
                let mut cmd = native(&std::env::current_exe()?.with_file_name("zdrive.exe"))?;
                if let Some(l) = letter {
                    let drive = format!("{l}:");
                    let r: Comparison = run(cmd.args(["benchmark", "--drive", &drive]))?;
                    ensure!(r.drive == drive, "Unexpected test drive");
                    Ok(Outcome::Run(r))
                } else {
                    Ok(Outcome::Drives(run(cmd.arg("drives"))?))
                }
            };
            let _ = tx.send(execute());
        });
    }
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(Ok(Outcome::Drives(disks))) => {
                self.drives = disks;
                self.chosen = self
                    .chosen
                    .filter(|&l| self.drives.iter().any(|d| d.drive.starts_with(l)))
                    .or_else(|| self.drives.first()?.drive.chars().next());
                if self.drives.is_empty() {
                    self.message = Some("No fixed NTFS drives available.".into());
                }
            }
            Ok(Ok(Outcome::Run(result))) => {
                if let Some(letter) = result.drive.chars().next() {
                    self.results.insert(letter, result);
                }
            }
            Ok(Err(e)) => self.message = Some(format!("{e:#}")),
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(_) => self.message = Some("Benchmark worker stopped.".into()),
        }
        self.busy = false;
        self.rx = None;
        true
    }
}
