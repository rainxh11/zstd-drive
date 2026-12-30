use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use zd_core as z;
use zd_platform as os;

fn corpus(i: usize) -> Vec<u8> {
    let mut b = vec![0; (i * 7919) % 32769];
    if i.is_multiple_of(4) {
        blake3::Hasher::new()
            .update(&i.to_le_bytes())
            .finalize_xof()
            .fill(&mut b)
    } else {
        for (j, v) in b.iter_mut().enumerate() {
            *v = ((i + j) % 113) as u8
        }
    }
    b
}
fn empty(path: &Path) -> Result<()> {
    let path = os::plain_path(path)?;
    ensure!(
        path.is_dir() && path.read_dir()?.next().is_none(),
        "test directory must be new"
    );
    Ok(())
}
pub fn run() -> Result<()> {
    let args = std::env::args().collect::<Vec<_>>();
    ensure!(
        args.len() == 6 || (args.len() == 7 && args[6] == "--tiny-sample"),
        "workload CONDITION DIRECTORY BACKING COUNT ID"
    );
    let tiny = args.len() == 7;
    let sample = |i: usize| {
        if tiny && i == 1 {
            vec![0x41]
        } else {
            corpus(i)
        }
    };
    let cond = args[1].as_str();
    let dir = PathBuf::from(&args[2]);
    let backing = PathBuf::from(&args[3]);
    let count = args[4].parse::<usize>()?;
    ensure!((1..=100_000).contains(&count));
    let id = &args[5];
    ensure!(uuid::Uuid::parse_str(id).is_ok());
    let mut direct = None;
    let mounted = matches!(cond, "raw" | "zstd");
    let base = os::plain_path(&backing)?;
    let budget = base.parent().unwrap();
    z::require_space(budget, (count as u64 * 262144) + (128 << 20))?;
    if cond == "direct" {
        os::backing(&base, true)?;
        let owner = os::owner()?;
        z::Store::format(&base, &owner, 2 << 30, 65536, 3)?;
        direct = Some(z::Engine::mount(&base, &owner)?);
    } else if mounted {
        let stats: serde_json::Value = serde_json::from_str(&os::request(&args[2][..2], "stats")?)?;
        ensure!(stats["uuid"] == *id && stats["raw"] == (cond == "raw"));
    } else if cond == "pass" {
        ensure!(fs::read_to_string(dir.join("identity"))? == *id);
    } else {
        ensure!(cond == "ntfs" || cond == "compressed");
        empty(&dir)?;
    }
    let mut hash = blake3::Hasher::new();
    let mut ops = Vec::new();
    let mut logical = 0;
    let mut elapsed = 0;
    let wal = 0;
    let mut peak_allocated = 0;
    let file = |i| format!("item-{i:06}.bin");
    let mut ids = Vec::new();
    for i in 0..count {
        if i % 64 == 0 {
            z::require_space(budget, 128 << 20)?;
            if mounted {
                let s: serde_json::Value =
                    serde_json::from_str(&os::request(&args[2][..2], "stats")?)?;
                ensure!(s["uuid"] == *id)
            }
        }
        let b = sample(i);
        logical += b.len();
        hash.update(&b);
        let n = file(i);
        let start = Instant::now();
        if let Some(e) = &mut direct {
            let id = e.create(&n, false, 0)?;
            e.write(id, None, &b, false)?;
            e.flush()?;
            ids.push(id);
        } else {
            let mut f = File::create_new(dir.join(&n))?;
            f.write_all(&b)?;
            f.sync_all()?;
        }
        let ns = start.elapsed().as_nanos() as u64;
        ops.push(ns);
        elapsed += ns;
        if mounted || direct.is_some() {
            peak_allocated = peak_allocated.max(os::allocated(&base)?);
        }
    }
    let mut stats = Vec::with_capacity(count);
    for i in 0..count {
        let name = file(i);
        let start = Instant::now();
        let len = if let Some(e) = &direct {
            z::node(e.db(), z::lookup(e.db(), &name)?)?.eof
        } else {
            fs::metadata(dir.join(name))?.len()
        };
        stats.push(start.elapsed().as_nanos() as u64);
        ensure!(
            len == if tiny && i == 1 {
                1
            } else {
                ((i * 7919) % 32769) as u64
            },
            "stat size mismatch"
        );
    }
    let start = Instant::now();
    let mut names = Vec::new();
    if let Some(e) = &direct {
        let mut marker = String::new();
        loop {
            let entries = z::list(e.db(), z::ROOT, &marker, 512)?;
            if entries.is_empty() {
                break;
            }
            for (name, _) in entries {
                marker.clone_from(&name);
                names.push(name);
            }
        }
    } else {
        for entry in fs::read_dir(&dir)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid filename"))?;
            if cond != "pass" || name != "identity" {
                names.push(name)
            }
        }
    }
    let enumeration_ms = start.elapsed().as_secs_f64() * 1000.;
    names.sort_unstable();
    ensure!(
        names.into_iter().eq((0..count).map(file)),
        "namespace mismatch"
    );
    let mut allocated = 0;
    for i in 0..count {
        let b = sample(i);
        if let Some(e) = &direct {
            let mut out = vec![0; b.len() + 1];
            let n = z::read(
                e.db(),
                &e.store().volume,
                *ids.get(i).ok_or_else(|| anyhow::anyhow!("missing id"))?,
                0,
                &mut out,
            )?;
            ensure!(out[..n] == b, "direct read mismatch");
        } else {
            let p = dir.join(file(i));
            ensure!(fs::read(&p)? == b, "read mismatch");
            if !mounted {
                allocated += os::allocated(&base.join(file(i)))?
            }
        }
    }
    if let Some(e) = direct {
        e.shutdown()?;
        allocated = os::allocated(&base)?
    }
    stats.sort_unstable();
    let stat = |p: usize| stats[(count * p).div_ceil(100) - 1] as f64 / 1000.;
    let tiny_us = ops.get(1).filter(|_| tiny).map(|&v| v as f64 / 1000.);
    ops.sort_unstable();
    let percentile = |p: usize| ops[(count * p).div_ceil(100) - 1] as f64 / 1000.;
    println!(
        "{}",
        serde_json::json!({"condition":cond,"tiny_us":tiny_us,"dataset":hash.finalize().to_hex().as_str(),"count":count,"initialized":logical,"elapsed_ms":elapsed as f64/1e6,"p50_us":percentile(50),"p95_us":percentile(95),"p99_us":percentile(99),"stat_p50_us":stat(50),"stat_p95_us":stat(95),"stat_p99_us":stat(99),"enumeration_ms":enumeration_ms,"wal_peak_bytes":wal,"peak_allocated_bytes":peak_allocated.max(allocated),"host_allocated_bytes":allocated,"verification":true})
    );
    Ok(())
}
