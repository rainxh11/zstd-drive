use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zd_core as z;
#[cfg(windows)]
mod bench;

#[derive(Parser)]
#[command(
    name = "zdrive",
    version,
    about = "50LAB ZDrive • experimental single-owner compressed scratch storage",
    after_help = "Session drives have limited native path support. New volumes can opt into Windows metadata. No hard links, streams, EAs or physical reservations. Keep independent originals. WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos https://github.com/winfsp/winfsp"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Format a new file. Its parent must be private or absent.
    Create {
        path: PathBuf,
        /// Enable persistent ACLs and relative symlinks. Requires a compatible reader.
        #[arg(long)]
        windows_metadata: bool,
        #[arg(long,default_value="2GiB",value_parser=size)]
        quota: u64,
        #[arg(long,default_value="64KiB",value_parser=size)]
        chunk: u64,
        #[arg(long, default_value_t = 3)]
        level: i32,
    },
    /// Run in foreground until unmounted or Ctrl+C.
    Mount {
        path: PathBuf,
        /// Use Windows Mount Manager for a system-wide letter. Requires elevation.
        #[arg(long)]
        mount_manager: bool,
        #[arg(long)]
        drive: String,
        #[arg(long)]
        raw: bool,
        #[arg(long,default_value="off",value_parser=["off","shadow","auto"])]
        gpu: String,
        /// Compression threads per volume (0 = automatic, 1–32 = fixed).
        #[arg(long, default_value_t = 0, value_parser=clap::value_parser!(u8).range(0..=32))]
        threads: u8,
        #[arg(long)]
        adaptive: bool,
        #[arg(long, allow_hyphen_values = true)]
        fixed_level: Option<i32>,
        #[arg(long)]
        scratch_root: Vec<String>,
        #[arg(long)]
        cargo_root: Vec<String>,
        #[arg(long)]
        dense_root: Vec<String>,
        #[arg(long, default_value_t = 0)]
        maintenance: u8,
    },
    Stats {
        drive: String,
        #[arg(long)]
        json: bool,
    },
    Unmount {
        drive: String,
        #[arg(long)]
        uuid: Option<String>,
    },
    /// Permanently delete an unmounted container with the specified volume UUID.
    Delete {
        path: PathBuf,
        #[arg(long)]
        uuid: uuid::Uuid,
    },
    /// Correct the Windows owner of a private container created by an elevated build.
    RepairOwner {
        path: PathBuf,
        #[arg(long)]
        uuid: uuid::Uuid,
    },
    /// Pack live data and reclaim holes in a clean, unmounted volume.
    Shrink {
        path: PathBuf,
        #[arg(long)]
        uuid: uuid::Uuid,
    },
    Inspect {
        path: PathBuf,
    },
    Check {
        path: PathBuf,
        #[arg(long)]
        full: bool,
    },
    /// Extract data into a new directory and print a JSON-lines manifest.
    Export {
        path: PathBuf,
        destination: PathBuf,
    },
    Features,
    /// Compare multicore compression and verify CPU and optional GPU decoders on a disposable sparse volume.
    Benchmark {
        #[arg(long)]
        drive: String,
        #[arg(long)]
        qualify: bool,
    },
    Drives,
}
fn size(s: &str) -> Result<u64, String> {
    for (unit, scale) in [
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1024),
        ("B", 1),
        ("", 1),
    ] {
        if let Some(num) = s.strip_suffix(unit) {
            return num
                .parse::<u64>()
                .ok()
                .and_then(|n| n.checked_mul(scale))
                .filter(|n| *n > 0)
                .ok_or("expected positive byte count or KiB, MiB, GiB".into());
        }
    }
    Err("size".into())
}
fn offline(path: &Path) -> Result<z::Store> {
    #[cfg(windows)]
    let path = &zd_platform::recovery_path(path)?;
    Ok(z::Store::open(path, None)?)
}
fn export(s: &z::Store, to: &Path) -> Result<()> {
    let report = s.check(true)?;
    #[cfg(windows)]
    let to = &zd_platform::plain_path(to)?;
    ensure!(!to.try_exists()?, "destination already exists");
    let required = report
        .logical
        .saturating_add(report.nodes.saturating_mul(4096));
    z::require_space(
        std::path::absolute(to)?
            .parent()
            .context("destination parent")?,
        required.saturating_add(16 << 20),
    )?;
    fs::create_dir(to)?;
    if let Some(root) = s.db.windows(z::ROOT) {
        println!("{}", json!({"path":".","dir":true,"windows":root}));
    }
    let mut dirs = vec![(z::ROOT, to.to_path_buf())];
    while let Some((p, dir)) = dirs.pop() {
        let mut marker = String::new();
        loop {
            let page = z::list(&s.db, p, &marker, 128)?;
            if page.is_empty() {
                break;
            }
            for (name, id) in page {
                marker = name.clone();
                let dst = dir.join(&name);
                #[cfg(windows)]
                zd_platform::plain_path(&dst)?;
                ensure!(dst.starts_with(to), "export path outside destination");
                let n = z::node(&s.db, id)?;
                let windows = s.db.windows(id);
                if windows.is_some_and(|m| m.symlink.is_some()) {
                    // Preserve the link in the manifest without following it or
                    // installing a potentially dangling link in the export.
                    println!(
                        "{}",
                        json!({"path":dst.strip_prefix(to)?,"dir":n.dir,"attrs":n.attrs,"times":n.times,"windows":windows,"manifest_only":true})
                    );
                    continue;
                }
                let mut hash = blake3::Hasher::new();
                if n.dir {
                    fs::create_dir(&dst)?;
                    dirs.push((id, dst.clone()))
                } else {
                    let mut f = fs::File::create_new(&dst)?;
                    let mut b = vec![0; 1024 * 1024];
                    let mut off = 0;
                    while off < n.eof {
                        z::require_space(to, 8 << 20)?;
                        let count = z::read(&s.db, &s.volume, id, off, &mut b)?;
                        ensure!(count > 0, "short read");
                        hash.update(&b[..count]);
                        f.write_all(&b[..count])?;
                        off += count as u64;
                    }
                    f.sync_all()?;
                }
                println!(
                    "{}",
                    json!({"path":dst.strip_prefix(to)?,"dir":n.dir,"size":n.eof,"blake3":(!n.dir).then(||hash.finalize().to_hex().to_string()),"attrs":n.attrs,"times":n.times,"windows":windows})
                );
            }
        }
    }
    Ok(())
}
#[cfg(windows)]
fn online(cmd: Cmd) -> Result<()> {
    use zd_platform as os;
    match cmd {
        Cmd::Delete { path, uuid } => z::Store::delete(&path, uuid)?,
        Cmd::RepairOwner { path, uuid } => {
            let path = z::Store::prepare_backing(&path, Some(&uuid.to_string()))?;
            ensure!(
                z::Store::open(&path, Some(&os::owner()?))?.volume.uuid == uuid,
                "Volume changed"
            );
            println!("{}", json!({"uuid":uuid,"owner_verified":true}));
        }
        Cmd::Shrink { path, uuid } => {
            let path = z::Store::prepare_backing(&path, Some(&uuid.to_string()))?;
            let before = os::allocated(&path)?;
            let old_length = fs::metadata(&path)?.len();
            let mut stdout = std::io::stdout().lock();
            z::Store::shrink(&path, &os::owner()?, uuid, |percent| {
                if percent < 100 {
                    // A controller disconnect must not interrupt a root switch.
                    let _ = writeln!(stdout, "{}", json!({"percent":percent}));
                }
            })?;
            let allocated = os::allocated(&path)?;
            let length = fs::metadata(&path)?.len();
            writeln!(
                stdout,
                "{}",
                json!({"percent":100,"before":before,"allocated":allocated,"length":length,"old_length":old_length})
            )?;
        }
        Cmd::Drives => println!("{}", json!(bench::drives())),
        Cmd::Benchmark { drive, qualify } => bench::run(&drive, qualify)?,
        Cmd::Create {
            path,
            windows_metadata,
            quota,
            chunk,
            level,
        } => {
            let path = os::backing(&path, true)?;
            let root = windows_metadata
                .then(os::windows_root_descriptor)
                .transpose()?;
            let v = z::Store::format_with_security(
                &path,
                &os::owner()?,
                quota,
                chunk.try_into()?,
                level,
                root,
            )?;
            let mut info = json!(v);
            info["windows_metadata"] = windows_metadata.into();
            println!("{info}");
        }
        Cmd::Mount {
            path,
            mount_manager,
            drive,
            raw,
            gpu,
            threads,
            adaptive,
            fixed_level,
            scratch_root,
            cargo_root,
            dense_root,
            maintenance,
        } => {
            let drive = os::drive(&drive)?;
            let mut process = std::process::Command::new(
                std::env::current_exe()?.with_file_name("zd-windows.exe"),
            );
            process.arg("mount").arg(path).arg(drive);
            if mount_manager {
                process.arg("--mount-manager");
            }
            process.args(["--threads", &threads.to_string()]);
            process.args(["--gpu", &gpu, "--maintenance", &maintenance.to_string()]);
            if let Some(level) = fixed_level {
                process.args(["--fixed-level", &level.to_string()]);
            }
            if raw {
                process.arg("--raw");
            }
            if adaptive {
                process.arg("--adaptive");
            }
            for (flag, roots) in [
                ("--scratch-root", scratch_root),
                ("--cargo-root", cargo_root),
                ("--dense-root", dense_root),
            ] {
                for root in roots {
                    process.args([flag, &root]);
                }
            }
            let status = process
                .status()
                .context("cannot launch sibling zd-windows.exe")?;
            ensure!(status.success(), "host failed ({status})")
        }
        Cmd::Stats {
            drive,
            json: as_json,
        } => {
            let reply = os::request(&drive, "stats")?;
            let stats: serde_json::Value = serde_json::from_str(&reply)?;
            if as_json {
                println!("{reply}")
            } else {
                println!("{}", serde_json::to_string_pretty(&stats)?)
            }
        }
        Cmd::Unmount { drive, uuid } => {
            os::unmount(&drive, uuid.as_deref().unwrap_or(""))?;
            println!("unmounted");
        }
        _ => unreachable!(),
    }
    Ok(())
}
fn main() -> Result<()> {
    let cmd = Cli::parse().command;
    match cmd {
        Cmd::Features => println!(
            "{}",
            json!({
             "gpu":{"directstorage":z::gpu::Backend::DirectStorage.built(),"compute":z::gpu::Backend::Compute.built(),"default":"off","qualified_live_bins":0},
             "format":2, "container":"zdrive-sparse", "auto_reclaim":true, "offline_shrink":true, "name_rule":z::names::RULE,
             "daily_qualified":false, "direct_execution":"tested with Mount Manager, session drives can return error 1005",
             "windows_metadata":cfg!(windows), "mount_manager":cfg!(windows),
             "unsupported":["hardlinks","open_by_id","sparse_fsctls","junctions","streams","EA","USN","reservation","multi-user"]
            })
        ),
        Cmd::Inspect { path } => {
            let store = offline(&path)?;
            let mut info = json!(store.volume);
            info["windows_metadata"] = store.db.has_windows_metadata().into();
            println!("{info}");
        }
        Cmd::Check { path, full } => {
            println!("{}", json!(offline(&path)?.check(full)?))
        }
        Cmd::Export { path, destination } => {
            let s = offline(&path)?;
            if let Err(err) = export(&s, &destination) {
                println!("{}", json!({"aborted":true,"error":err.to_string()}));
                return Err(err);
            }
        }
        #[cfg(windows)]
        c => online(c)?,
        #[cfg(not(windows))]
        _ => anyhow::bail!("Windows required for this operation"),
    }
    Ok(())
}
