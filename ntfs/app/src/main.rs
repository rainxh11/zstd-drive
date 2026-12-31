#![windows_subsystem = "windows"]
mod blocks;
mod chart;
mod chrome;
mod codec;
mod desktop;
mod driver;
mod engine;
mod gui;
mod offsets;
mod policy;
mod port;
mod shell;
mod storage;
mod tray;
use anyhow::Result;
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        if let Ok(d) = policy::dir() {
            let _ = std::fs::write(d.join("error.txt"), format!("{e:#}"));
        }
        std::process::exit(1)
    }
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [op] if op == "--install-shell" => shell::integration(true),
        [op] if op == "--remove-shell" => shell::integration(false),
        [op, path] if op == "--inspect" => {
            println!("{}", storage::inspect(std::path::Path::new(path))?);
            Ok(())
        }
        [op, path] if op == "--serve" => {
            driver::ensure_loaded()?;
            engine::run(&PathBuf::from(path))
        }
        [op] if op == "--install-filter" => driver::ensure_loaded(),
        [op, path] if op == "--recover" => engine::recover(&PathBuf::from(path)),
        [op, path] if op == "--flag" => gui::show(Some(std::path::Path::new(path))),
        [] => gui::show(None),
        _ => anyhow::bail!("Unexpected arguments"),
    }
}
