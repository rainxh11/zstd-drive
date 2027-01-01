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
mod telemetry;
mod tray;
use anyhow::Result;
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1)
    }
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [op] if op == "--stats" => {
            if let Ok(view) = telemetry::View::reader()
                && let Some(stats) = view.read()
            {
                println!("{}", serde_json::to_string(&stats)?);
            }
            Ok(())
        }
        [op] if op == "--install-shell" => shell::integration(true),
        [op] if op == "--remove-shell" => shell::integration(false),
        [op, path] if op == "--inspect" => {
            println!("{}", storage::inspect(std::path::Path::new(path))?);
            Ok(())
        }
        [op, id] if op == "--control" => shell::dispatch(&id.to_string_lossy()),
        [op, path, args] if op == "--command" => {
            let action: engine::Action = serde_json::from_str(&args.to_string_lossy())?;
            println!(
                "{}",
                serde_json::to_string(&engine::execute(&PathBuf::from(path), action)?)?
            );
            Ok(())
        }
        [op, path] if op == "--apply" => {
            engine::execute(&PathBuf::from(path), engine::Action::Apply).map(|_| ())
        }
        [op] if op == "--install-filter" => driver::ensure_loaded(),
        [op, path] if op == "--recover" => engine::recover(&PathBuf::from(path)),
        [op, path] if op == "--flag" => gui::show(Some(std::path::Path::new(path))),
        [] => gui::show(None),
        _ => anyhow::bail!("Unexpected arguments"),
    }
}
