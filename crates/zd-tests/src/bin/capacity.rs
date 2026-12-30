//! One direct-engine capacity exercise. Keep input hashes outside the volume.
//! No drive mappings, raw host reference copy, host file deletion or daily paths.
#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use std::{
        fs::{self, File},
        io::Write,
        path::PathBuf,
        time::Instant,
    };
    use zd_core as z;
    use zd_platform as os;
    let args: Vec<_> = std::env::args().collect();
    let kind = args
        .get(1)
        .context("capacity text|random|archive 64|8192")?
        .as_str();
    let mib: u64 = args.get(2).context("missing MiB")?.parse()?;
    ensure!(
        args.len() == 3
            && matches!(kind, "text" | "random" | "archive")
            && matches!(mib, 64 | 8192)
    );
    const BATCH: usize = 16 << 20;
    let batches = mib / 16;
    let root = os::plain_path(
        &PathBuf::from(std::env::var_os("LOCALAPPDATA").context("profile")?).join("ZDriveTests"),
    )?;
    let run = uuid::Uuid::new_v4().to_string();
    for name in ["runs", "evidence"] {
        fs::create_dir_all(os::plain_path(&root.join(name))?)?;
    }
    let evidence = os::plain_path(&root.join("evidence").join(&run))?;
    fs::create_dir(&evidence)?;
    let mut manifest = File::create_new(evidence.join("inputs.jsonl"))?;
    let mut events = File::create_new(evidence.join("capacity.jsonl"))?;
    println!("Evidence {}", evidence.display());
    let budget = (mib << 20) * 5 / 4 + (1 << 30);
    let headroom = z::space(&root)?.1;
    writeln!(
        events,
        "{}",
        serde_json::json!({"kind":kind,"mib":mib,"budget":budget,"headroom":headroom,"seed":231,"run":run})
    )?;
    ensure!(headroom >= budget, "capacity trial exceeds reserve");
    let dir = os::plain_path(&root.join("runs").join(&run))?;
    ensure!(!dir.try_exists()?);
    os::private_dir(&dir)?;
    let file = os::backing(&dir.join("fixture.zdrive"), true)?;
    let owner = os::owner()?;
    let volume = z::Store::format(&file, &owner, 100 << 30, 65536, 3)?;
    let uuid = volume.uuid.to_string();
    let mut engine = z::Engine::mount_checked(&file, &owner, &uuid)?;
    let node = engine.create("payload", false, 0)?;
    let mut buf = vec![0; BATCH];
    let mut hashes = Vec::new();
    let mut logical = 0u64;
    let mut peak = 0;
    let mut elapsed = std::time::Duration::ZERO;
    for i in 0..batches {
        ensure!(os::plain_path(&file)? == file && engine.store().volume.uuid == volume.uuid);
        z::require_space(&file, 256 << 20)?;
        if kind == "text" {
            for line in buf.as_chunks_mut::<32>().0 {
                line.copy_from_slice(b"1234567890 repeating text line!\n");
            }
        } else {
            blake3::Hasher::new()
                .update(&(231 + i).to_le_bytes())
                .finalize_xof()
                .fill(&mut buf);
        }
        // Concatenated complete Zstd frames, including the last frame.
        let frame;
        let bytes = if kind == "archive" {
            frame = zstd::bulk::compress(&buf, 3)?;
            ensure!(zstd::bulk::decompress(&frame, BATCH)? == buf);
            &frame
        } else {
            &buf
        };
        let expected = blake3::hash(bytes);
        writeln!(
            manifest,
            "{}",
            serde_json::json!({"offset":logical,"length":bytes.len(),"blake3":expected.to_hex().as_str()})
        )?;
        manifest.sync_all()?;
        let start = Instant::now();
        ensure!(engine.write(node, Some(logical), bytes, false)? == bytes.len());
        elapsed += start.elapsed();
        hashes.push((logical, bytes.len(), expected));
        logical += bytes.len() as u64;
        peak = peak.max(os::allocated(&file)?);
        if (i + 1) % 64 == 0 {
            println!("{} MiB written", 16 * (i + 1));
        }
    }
    engine.flush()?;
    engine.shutdown()?;
    let allocated = os::allocated(&file)?;
    peak = peak.max(allocated);
    let mut engine = z::Engine::mount_checked(&file, &owner, &uuid)?;
    ensure!(
        z::lookup(engine.db(), "payload")? == node && z::node(engine.db(), node)?.eof == logical
    );
    for (offset, len, digest) in hashes {
        z::require_space(&file, 128 << 20)?;
        buf.resize(len, 0);
        ensure!(
            z::read(engine.db(), &volume, node, offset, &mut buf)? == len
                && blake3::hash(&buf) == digest,
            "mismatch at {offset}"
        );
    }
    ensure!(engine.store().check(true)?.logical == logical);
    writeln!(
        events,
        "{}",
        serde_json::json!({"verified":true,"logical":logical,"uuid":uuid,"allocated":allocated})
    )?;
    events.sync_all()?;
    ensure!(
        os::backing(&file, false)? == file
            && engine.store().volume.uuid == volume.uuid
            && z::lookup(engine.db(), "payload")? == node
    );
    engine.unlink(node)?;
    ensure!(engine.used() == 0 && engine.healthy().is_ok());
    let after_delete = os::allocated(&file)?;
    engine.shutdown()?;
    let store = z::Store::open(&file, None)?;
    let report = store.check(true)?;
    ensure!(
        store.volume.uuid == volume.uuid
            && store.volume.clean
            && report.nodes == 1
            && report.logical == 0
            && report.chunks == 0
    );
    let closed = os::allocated(&file)?;
    let result = serde_json::json!({"kind":kind,"run":run,"logical":logical,"allocated":allocated,"peak":peak,
        "after_delete":after_delete,"after_close":closed,"write_ms":elapsed.as_millis(),"verified":true});
    println!("{result}");
    writeln!(events, "{result}")?;
    events.sync_all()?;
    ensure!(
        closed <= 1 << 20 && after_delete <= 1 << 20 && after_delete < allocated,
        "reclaim threshold"
    );
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows harness only");
}
