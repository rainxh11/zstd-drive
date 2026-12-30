use anyhow::{Result, ensure};
use std::{path::Path, process::Command};
use zd_core::*;
fn step(path: &Path, i: usize) -> Result<()> {
    if i == 0 {
        Store::format(path, b"fixture", 2 << 30, 65536, 3)?;
        return Ok(());
    }
    let mut e = Engine::mount(path, b"fixture")?;
    match i {
        1 => {
            e.create("Sample", false, 0)?;
        }
        2 => {
            let id = lookup(e.db(), "sample")?;
            e.write(id, Some(64512), &[25; 4096], false)?;
        }
        3 => {
            let id = lookup(e.db(), "sample")?;
            e.rename(id, "renamed", false)?;
        }
        4 => {
            let id = lookup(e.db(), "renamed")?;
            e.truncate(id, 65000, None)?;
        }
        5 => {
            let id = lookup(e.db(), "renamed")?;
            e.unlink(id)?;
        }
        _ => {
            ensure!(list(e.db(), ROOT, "", 2)?.is_empty());
        }
    }
    e.store().check(true)?;
    e.shutdown()?;
    Ok(())
}
fn main() -> Result<()> {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() == 3 {
        return step(Path::new(&args[1]), args[2].parse()?);
    }
    let d = tempfile::tempdir()?;
    let path = d.path().join("s.zdrive");
    for i in 0..=6 {
        ensure!(
            Command::new(std::env::current_exe()?)
                .arg(&path)
                .arg(i.to_string())
                .status()?
                .success()
        );
        let s = Store::open(&path, None)?;
        let report = s.check(true)?;
        ensure!(s.volume.clean && report.logical == [0, 0, 68608, 68608, 65000, 0, 0][i]);
        if i == 2 && args.get(1).is_some_and(|s| s == "--freeze") {
            let mut out = std::fs::File::create_new("fixtures/v2.zdrive")?;
            std::io::copy(&mut std::fs::File::open(&path)?, &mut out)?;
        }
    }
    println!(r#"{{"processes":7,"format":2,"verified":true}}"#);
    Ok(())
}
