use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use uuid::Uuid;
use zd_core as z;
use zd_platform as os;
const POINTS: [&str; 12] = [
    "BeforeChunk",
    "AfterChunk",
    "BeforeEof",
    "AfterEof",
    "BeforeRename",
    "AfterRename",
    "BeforeCommit",
    "AfterCommit",
    "BeforeCheckpoint",
    "AfterCheckpoint",
    "BeforeClose",
    "AfterClose",
];
const IO: [&str; 6] = ["full", "write", "sync", "checkpoint", "deny", "cleanup"];
const PUBLISH: [&str; 5] = [
    "DataDurable",
    "RootWritten",
    "RootDurable",
    "BeforeReclaim",
    "AfterReclaim",
];
const RANGE: [&str; 4] = ["shrink", "regrow", "prefix", "replace"];
const WAIT: Duration = Duration::from_secs(12);

fn pattern(seed: u64) -> Vec<u8> {
    let mut b = vec![0; 8192];
    blake3::Hasher::new()
        .update(&seed.to_le_bytes())
        .finalize_xof()
        .fill(&mut b);
    b
}
fn verify(path: &Path, uuid: &str, seed: u64, point: &str) -> Result<()> {
    let s = z::Store::open(&os::backing(path, false)?, None)?;
    ensure!(s.volume.uuid.to_string() == uuid);
    let check = s.check(true)?;
    ensure!(check.nodes == if point == "replace" { 4 } else { 3 } && check.orphans == 0);
    let get = |n: &str| -> Result<Vec<u8>> {
        let id = z::lookup(&s.db, n)?;
        let len = z::node(&s.db, id)?.eof;
        ensure!(len < 1 << 20);
        let mut b = vec![0; len as usize];
        ensure!(z::read(&s.db, &s.volume, id, 0, &mut b)? == b.len());
        Ok(b)
    };
    ensure!(get("sentinel")? == pattern(seed), "lost flushed sentinel");
    let old = vec![33; 131072];
    let mut new = old.clone();
    new[64512..68608].copy_from_slice(&pattern(seed + 1)[..4096]);
    let actual = get("work")?;
    if point == "prefix" {
        let mut expected = old;
        let mut committed = 0;
        for worker in 0..2 {
            let mut gap = false;
            for i in 0..4 {
                let index = worker * 4 + i;
                let start = index * 4096;
                let data = &pattern(seed + index as u64 + 1)[..4096];
                if actual.get(start..start + 4096) == Some(data) {
                    ensure!(!gap, "out of order write");
                    expected[start..start + 4096].copy_from_slice(data);
                    committed += 1;
                } else {
                    gap = true;
                }
            }
        }
        ensure!(
            actual == expected && committed == 5,
            "invalid concurrent commit prefix"
        );
    } else if point == "regrow" {
        let mut expected = old;
        expected[65000..].fill(0);
        ensure!(actual == expected, "truncated bytes resurrected");
    } else if point == "replace" {
        ensure!(
            actual == old && get("moved")? == pattern(seed + 2),
            "partial replacement"
        );
    } else if matches!(
        point,
        "AfterCommit" | "checkpoint" | "RootDurable" | "BeforeReclaim" | "AfterReclaim"
    ) {
        ensure!(actual == new, "commit lost")
    } else if matches!(point, "sync" | "RootWritten") {
        ensure!(actual == old || actual == new, "partial commit")
    } else {
        ensure!(actual == old, "prefix mismatch for {point}")
    }
    Ok(())
}
fn wait(child: &mut Child) -> Result<()> {
    for _ in 0..600 {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20))
    }
    anyhow::bail!("host timeout")
}
fn identity(d: &str, c: &Child, id: &str) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(&os::request(d, "stats")?)?;
    ensure!(v["pid"] == c.id() && v["uuid"] == id, "identity changed");
    Ok(())
}
fn drain(drive: &str, uuid: &str, events: &mut File) -> Result<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let reply = os::request(drive, &format!("stop {uuid}"))?;
        writeln!(events, "{}", json!({"stop":reply}))?;
        if reply == "draining" {
            return Ok(());
        }
        ensure!(
            reply.starts_with("busy:") && std::time::Instant::now() < deadline,
            "stop failed: {reply}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}
fn case(root: &Path, drive: &str, seed: u64, point: &str, log: &mut File) -> Result<()> {
    z::require_space(root, 128 << 20)?;
    let run = Uuid::new_v4().to_string();
    let dir = root.join("runs").join(&run);
    let evidence = root.join("evidence").join(&run);
    ensure!(!dir.try_exists()?);
    os::private_dir(&dir)?;
    fs::create_dir(&evidence)?;
    let path = os::backing(&dir.join("fixture.zdrive"), true)?;
    let uuid = z::Store::format(&path, &os::owner()?, 2 << 30, 65536, 3)?
        .uuid
        .to_string();
    let mut events = File::create_new(evidence.join("events.jsonl"))?;
    let meta = json!({"run":run,"seed":seed,"point":point,"uuid":uuid});
    writeln!(events, "{meta}")?;
    writeln!(log, "{meta}")?;
    log.sync_all()?;
    let host = std::env::current_exe()?.with_file_name("zd-windows.exe");
    let mut child = Command::new(&host)
        .arg("mount")
        .arg(&path)
        .arg(os::free_drive(drive)?)
        .env("ZDRIVE_TEST_RUN", &run)
        .env("ZDRIVE_TEST_UUID", &uuid)
        .stdout(Stdio::piped())
        .stderr(File::create_new(evidence.join("host.log"))?)
        .spawn()?;
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().context("host stdout")?;
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    ensure!(rx.recv_timeout(WAIT)? == format!("mounted {drive} {uuid} pid={}", child.id()));
    identity(drive, &child, &uuid)?;
    let mount = PathBuf::from(format!("{drive}\\"));
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .custom_flags(0x80000000)
        .open(mount.join("work"))?;
    file.write_all(&vec![33; 131072])?;
    file.sync_all()?;
    if point == "replace" {
        let mut target = File::create_new(mount.join("moved"))?;
        target.write_all(&pattern(seed + 2))?;
        target.sync_all()?;
    }
    if point == "regrow" {
        file.set_len(65000)?;
        file.sync_all()?;
    }
    let sentinel = pattern(seed);
    {
        let mut f = File::create_new(mount.join("sentinel"))?;
        f.write_all(&sentinel)?;
        f.sync_all()?;
    }
    writeln!(
        events,
        "{}",
        json!({"flushed":true,"sentinel":blake3::hash(&sentinel).to_hex().as_str(),"pid":child.id()})
    )?;
    events.sync_all()?;
    identity(drive, &child, &uuid)?;
    let io = IO.contains(&point);
    if point == "checkpoint" || point == "full" {
        // Exercise allocation failure or an explicit flush after a committed write.
        file.seek(SeekFrom::Start(64512))?;
        if point == "checkpoint" {
            file.write_all(&pattern(seed + 1)[..4096])?
        }
    }
    if point == "BeforeClose" && seed == 289 {
        // Reproduce a busy stop deterministically, then let Close race the next stop.
        let reply = os::request(drive, &format!("stop {uuid}"))?;
        writeln!(events, "{}", json!({"open_stop":reply}))?;
        ensure!(reply.starts_with("busy:"), "stop accepted with a live file");
    }
    let mut file = Some(file);
    if point.contains("Close") || point.contains("Rename") || matches!(point, "cleanup" | "replace")
    {
        drop(file.take());
    }
    let (hook, count) = match point {
        "cleanup" => ("write", 1),
        "shrink" => ("AfterEof", 1),
        "regrow" => ("AfterCommit", 1),
        "replace" => ("AfterRename", 1),
        "prefix" => ("AfterCommit", 5),
        _ => (point, 1),
    };
    let second = if point == "prefix" {
        Some(
            File::options()
                .write(true)
                .custom_flags(0x80000000)
                .open(mount.join("work"))?,
        )
    } else {
        None
    };
    writeln!(events, "{}", json!({"hook":hook,"count":count}))?;
    events.sync_all()?;
    ensure!(os::request(drive, &format!("arm {run} {uuid} {hook} {count}"))? == "armed");
    // Control failures must reach the supervisor before it waits for a hook.
    if point.contains("Close") {
        drain(drive, &uuid, &mut events)?;
    }
    let action = point.to_owned();
    let task = thread::spawn(move || -> Result<()> {
        if action == "prefix" {
            let one = file.context("work handle")?;
            let two = second.context("second work handle")?;
            let start = std::sync::Barrier::new(2);
            thread::scope(|scope| {
                for (worker, mut stream) in [one, two].into_iter().enumerate() {
                    let gate = &start;
                    scope.spawn(move || -> Result<()> {
                        gate.wait();
                        for i in 0..4 {
                            let index = (worker * 4 + i) as u64;
                            stream.seek(SeekFrom::Start(index * 4096))?;
                            stream.write_all(&pattern(seed + index + 1)[..4096])?;
                        }
                        Ok(())
                    });
                }
            });
        } else if action == "cleanup" {
            fs::remove_file(mount.join("work"))?;
        } else if action == "shrink" || action == "regrow" {
            file.context("work handle")?
                .set_len(if action == "shrink" { 65000 } else { 131072 })?;
        } else if action.contains("Close") {
            return Ok(());
        } else if action.contains("Rename") || action == "replace" {
            fs::rename(mount.join("work"), mount.join("moved"))?;
        } else {
            let mut f = file.context("work handle")?;
            if !action.to_lowercase().contains("checkpoint") {
                f.seek(SeekFrom::Start(64512))?;
                f.write_all(&pattern(seed + 1)[..4096])?;
            }
            f.sync_all()?;
        }
        Ok(())
    });
    if io {
        let result = task
            .join()
            .map_err(|_| anyhow::anyhow!("client panicked"))?;
        let hit = os::request(drive, "hit")?;
        writeln!(
            events,
            "{}",
            json!({"hit":hit,"error":result.as_ref().err().map(|e|e.to_string())})
        )?;
        identity(drive, &child, &uuid)?;
        if point == "cleanup" {
            let stats: serde_json::Value = serde_json::from_str(&os::request(drive, "stats")?)?;
            ensure!(stats["latched"] == true, "cleanup failed without a latch");
            ensure!(
                File::create_new(format!(r"{drive}\forbidden")).is_err(),
                "write after cleanup failure"
            );
        }
        drain(drive, &uuid, &mut events)?;
        wait(&mut child)?;
        ensure!(
            hit != "0" && (point == "cleanup" || result.is_err()),
            "fault {point} hit={hit} result={result:?}"
        );
        if point == "cleanup" {
            ensure!(!child.wait()?.success(), "latched shutdown claimed success");
            ensure!(
                fs::read_to_string(evidence.join("host.log"))?.contains("cleanup node "),
                "missing cleanup diagnostic"
            );
        }
        if point == "full" {
            ensure!(
                result
                    .unwrap_err()
                    .downcast_ref::<std::io::Error>()
                    .and_then(|e| e.raw_os_error())
                    == Some(112),
                "expected ERROR_DISK_FULL"
            )
        }
    } else {
        let marker = match rx.recv_timeout(WAIT) {
            Ok(marker) => marker,
            Err(error) => {
                let status = child.try_wait()?;
                let response = if task.is_finished() {
                    format!("{:?}", task.join())
                } else {
                    "pending".to_owned()
                };
                writeln!(
                    events,
                    "{}",
                    json!({"error":error.to_string(),"status":format!("{status:?}"),"client":response})
                )?;
                events.sync_all()?;
                anyhow::bail!("hook {hook} not reached, child {status:?}, client {response}");
            }
        };
        ensure!(
            marker == format!("paused {run} {uuid} {hook}"),
            "unexpected hook {marker}"
        );
        ensure!(
            os::plain_path(&path)? == path && child.try_wait()?.is_none(),
            "fixture changed"
        );
        writeln!(events, "{}", json!({"paused":point}))?;
        events.sync_all()?;
        child.kill()?;
        wait(&mut child)?;
        task.join()
            .map_err(|_| anyhow::anyhow!("client panicked"))?
            .ok();
    }
    for _ in 0..200 {
        if os::free_drive(drive).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(25))
    }
    os::free_drive(drive)?;
    ensure!(
        Command::new(std::env::current_exe()?)
            .arg("verify")
            .arg(&path)
            .arg(&uuid)
            .arg(seed.to_string())
            .arg(point)
            .status()?
            .success(),
        "verification failed"
    );
    writeln!(events, "{}", json!({"verified":true}))?;
    writeln!(
        log,
        "{}",
        json!({"verified":true,"point":point,"seed":seed})
    )?;
    Ok(())
}
pub fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 6 && args[1] == "verify" {
        return verify(Path::new(&args[2]), &args[3], args[4].parse()?, &args[5]);
    }
    let root = os::plain_path(
        &PathBuf::from(std::env::var_os("LOCALAPPDATA").context("local app data")?)
            .join("ZDriveTests"),
    )?;
    fs::create_dir_all(root.join("runs"))?;
    fs::create_dir_all(root.join("evidence"))?;
    os::plain_path(&root.join("runs"))?;
    os::plain_path(&root.join("evidence"))?;
    let drive = os::free_drive(args.get(2).map(String::as_str).unwrap_or("Z:"))?;
    let log_path = root
        .join("evidence")
        .join(format!("campaign-{}.jsonl", Uuid::new_v4()));
    println!("{}", log_path.display());
    let mut log = File::create_new(log_path)?;
    let points = match args.get(1).map(String::as_str) {
        Some("io") => IO.to_vec(),
        Some("publish") => PUBLISH.into_iter().cycle().take(20).collect(),
        Some("ranges") => RANGE.into_iter().cycle().take(20).collect(),
        Some("kills") => POINTS.into_iter().cycle().take(100).collect(),
        Some(p)
            if IO.contains(&p)
                || POINTS.contains(&p)
                || PUBLISH.contains(&p)
                || RANGE.contains(&p) =>
        {
            vec![p]
        }
        _ => anyhow::bail!("specify io, kills, publish, ranges or a point"),
    };
    for (i, p) in points.iter().enumerate() {
        case(&root, &drive, 231 + i as u64, p, &mut log)
            .with_context(|| format!("case {i} {p}"))?;
        println!("{} {p} verified", i + 1);
    }
    Ok(())
}
