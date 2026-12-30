//! Direct-engine comparison with already available independent requests.
//! Do not queue WinFsp callbacks here. The mounted path remains the baseline.
#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use std::{path::PathBuf, time::Instant};
    use zd_core as z;
    use zd_platform as os;
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        args.len() == 3 && matches!(args[1].as_str(), "raw" | "zstd"),
        "group raw|zstd 1|8"
    );
    let width = args[2].parse::<usize>()?;
    ensure!(matches!(width, 1 | 8));
    let root = os::plain_path(
        &PathBuf::from(std::env::var_os("LOCALAPPDATA").context("local app data")?)
            .join("ZDriveTests")
            .join("runs"),
    )?;
    z::require_space(&root, 256 << 20)?;
    let run = uuid::Uuid::new_v4();
    let dir = root.join(run.to_string());
    ensure!(!dir.try_exists()?);
    let path = os::backing(&dir.join("fixture.zdrive"), true)?;
    let owner = os::owner()?;
    let v = z::Store::format(&path, &owner, 2 << 30, 65536, 3)?;
    let mut engine = z::Engine::mount(&path, &owner)?;
    engine.raw = args[1] == "raw";
    let mut inputs = Vec::new();
    let mut hash = blake3::Hasher::new();
    let mut ids = Vec::new();
    for i in 0..64u64 {
        let mut bytes = vec![i as u8 + 1; 65536];
        if i % 4 == 0 {
            blake3::Hasher::new()
                .update(&(231 + i).to_le_bytes())
                .finalize_xof()
                .fill(&mut bytes);
        }
        hash.update(&bytes);
        inputs.push(bytes);
        ids.push(engine.create(&format!("sample-{i}"), false, 0)?);
    }
    engine.flush()?;
    let requests = ids
        .iter()
        .zip(&inputs)
        .map(|(&id, data)| z::WriteRequest {
            id,
            offset: Some(0),
            data,
            constrained: false,
        })
        .collect::<Vec<_>>();
    let mut samples = Vec::new();
    let wal = 0;
    for group in requests.chunks(width) {
        z::require_space(&dir, 64 << 20)?;
        let now = Instant::now();
        if width == 1 {
            let r = group[0];
            ensure!(engine.write(r.id, r.offset, r.data, false)? == r.data.len());
        } else {
            let counts = engine.write_group(group)?;
            ensure!(counts.len() == group.len() && counts.iter().all(|&n| n == 65536));
        }
        samples.push(now.elapsed().as_secs_f64() * 1e6);
    }
    let now = Instant::now();
    engine.flush()?;
    let flush_ms = now.elapsed().as_secs_f64() * 1000.;
    engine.shutdown()?;
    let allocated = os::allocated(&path)?;
    let store = z::Store::open(&os::recovery_path(&path)?, None)?;
    ensure!(
        store.volume.uuid == v.uuid && store.volume.clean && store.check(true)?.logical == 4 << 20
    );
    let mut out = vec![0; 65536];
    for (i, b) in inputs.iter().enumerate() {
        let id = z::lookup(&store.db, &format!("sample-{i}"))?;
        ensure!(
            z::read(&store.db, &store.volume, id, 0, &mut out)? == b.len() && out == *b,
            "read mismatch"
        );
    }
    store.close()?;
    samples.sort_by(f64::total_cmp);
    let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    println!(
        "{}",
        serde_json::json!({
            "run":run,"dataset":hash.finalize().to_hex().as_str(),"seed":231,
            "condition":format!("{}-{width}",args[1]),"initialized":4<<20,
            "elapsed_ms":samples.iter().sum::<f64>()/1000.+flush_ms,
            "flush_ms":flush_ms,"p50_us":percentile(50),"p95_us":percentile(95),"p99_us":percentile(99),
            "commits":samples.len(),"host_allocated_bytes":allocated,"wal_peak_bytes":wal,"verification":true
        })
    );
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows harness only");
}
