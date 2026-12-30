#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [cmd] if cmd == "ensure" => std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| zd_platform::ensure_driver(exe.parent().unwrap())),
        [cmd] if cmd == "verify" => std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| zd_platform::verify_driver_kit(exe.parent().unwrap())),
        [cmd] if cmd == "install" || cmd == "remove" => zd_platform::manage_driver(cmd == "remove"),
        [cmd] if cmd == "status" => zd_platform::runtime_path()
            .map(|path| println!("ZstdDrive driver running. {}", path.display())),
        _ => {
            eprintln!("Usage: zd-driver.exe verify | status | ensure | install | remove");
            std::process::exit(87)
        }
    };
    if let Err(e) = result {
        eprintln!("{e:#}");
        std::process::exit(
            e.downcast_ref::<std::io::Error>()
                .and_then(|e| e.raw_os_error())
                .unwrap_or(31),
        );
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Driver management requires Windows x64.");
}
