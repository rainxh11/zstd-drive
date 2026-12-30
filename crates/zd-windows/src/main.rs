#[cfg(windows)]
mod adapter;
#[cfg(windows)]
mod metadata;
#[cfg(windows)]
mod probe;
#[cfg(windows)]
struct Managed {
    expected: String,
    mount_id: String,
}

#[cfg(windows)]
fn identifier(value: Option<std::ffi::OsString>) -> anyhow::Result<String> {
    let value = value.and_then(|v| v.into_string().ok()).unwrap_or_default();
    anyhow::ensure!(
        value.len() == 36
            && value.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            }),
        "expected a UUID"
    );
    Ok(value.to_ascii_lowercase())
}
#[cfg(windows)]
fn help() {
    println!(
        r"ZstdDrive {} - Windows filesystem host

    zd-windows.exe mount <file.zdrive> --drive Z:
    zd-windows.exe mount <file.zdrive> Z:
    zd-windows.exe Z:

Mount an existing container in the foreground. Choose an unused letter
such as Z, Z:, or Z:\. A letter alone starts a read-only WinFsp test.
Press Enter to end the test.
Add --threads N to a mount command for compression (0 = automatic, 1-32 = fixed).
Use --mount-manager for a system-wide drive letter from an elevated process.

Use zdrive.exe for create, stats, unmount and other volume commands.
Open ZstdDrive.exe for the desktop app.",
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(windows)]
fn drive_flag(
    arg: &std::ffi::OsStr,
    args: &mut impl Iterator<Item = std::ffi::OsString>,
) -> anyhow::Result<Option<std::ffi::OsString>> {
    if arg == "--drive" {
        return Ok(Some(args.next().ok_or_else(|| {
            anyhow::anyhow!("missing value for --drive, for example Z:")
        })?));
    }
    Ok(arg
        .to_str()
        .and_then(|s| s.strip_prefix("--drive="))
        .map(Into::into))
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().unwrap_or_default();
    let is_help =
        |arg: &std::ffi::OsStr| matches!(arg.to_str(), Some("help" | "--help" | "-h" | "/?"));
    if command.is_empty() || is_help(&command) {
        help();
        return Ok(());
    }
    if command == "--version" || command == "-V" {
        println!("zd-windows {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if command == "mount" || command == "mount-managed" {
        let usage = "usage: zd-windows.exe mount <file.zdrive> --drive Z:";
        let first = args.next().ok_or_else(|| anyhow::anyhow!(usage))?;
        if command == "mount" && is_help(&first) {
            help();
            return Ok(());
        }
        // Keep the desktop's private mount-managed protocol strictly positional.
        let (path, letter) = if command == "mount-managed" {
            (
                first,
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("missing managed drive letter"))?,
            )
        } else if let Some(letter) = drive_flag(&first, &mut args)? {
            (args.next().ok_or_else(|| anyhow::anyhow!(usage))?, letter)
        } else {
            let second = args.next().ok_or_else(|| anyhow::anyhow!(usage))?;
            (first, drive_flag(&second, &mut args)?.unwrap_or(second))
        };
        let path = std::path::PathBuf::from(path);
        let drive = zd_platform::free_drive(&letter.to_string_lossy())?;
        let managed = if command == "mount-managed" {
            anyhow::ensure!(
                args.next().is_some_and(|s| s == "--expect-uuid"),
                "missing --expect-uuid"
            );
            let expected = identifier(args.next())?;
            anyhow::ensure!(
                args.next().is_some_and(|s| s == "--mount-id"),
                "missing --mount-id"
            );
            let mount_id = identifier(args.next())?;

            Some(Managed { expected, mount_id })
        } else {
            None
        };
        let mut options = zd_core::Options::default();
        let mut gpu = String::from("off");
        let mut raw = false;
        let mut mount_manager = false;
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| anyhow::anyhow!("missing value"))
            };
            match flag.to_str() {
                Some("--threads") => {
                    options.threads = value()?.parse()?;
                    anyhow::ensure!(
                        options.threads <= zd_core::MAX_THREADS,
                        "expected --threads 0 through 32"
                    );
                }
                Some("--gpu") => gpu = value()?,
                Some("--raw") => raw = true,
                Some("--mount-manager") => mount_manager = true,
                Some("--adaptive") => options.adaptive = true,
                Some("--maintenance") => options.maintenance = value()?.parse()?,
                Some("--fixed-level") => options.fixed = Some(value()?.parse()?),
                Some("--scratch-root") => options.scratch.push(value()?),
                Some("--cargo-root") => options.cargo.push(value()?),
                Some("--dense-root") => options.dense.push(value()?),
                _ => anyhow::bail!("invalid mount argument"),
            }
        }
        anyhow::ensure!(
            matches!(gpu.as_str(), "off" | "auto" | "shadow")
                && matches!(options.fixed, None | Some(-5 | -3 | -1 | 1..=9))
                && matches!(options.maintenance, 0 | 3 | 5),
            "invalid decoder or policy"
        );
        zd_platform::runtime()?;
        return adapter::run(path, drive, raw, managed, options, &gpu, mount_manager);
    }
    anyhow::ensure!(
        args.next().is_none() && zd_platform::drive(&command.to_string_lossy()).is_ok(),
        "Use zd-windows.exe --help for mount syntax or zdrive.exe --help for volume commands."
    );
    let d = zd_platform::free_drive(&command.to_string_lossy())?;
    zd_platform::runtime()?;
    probe::run(d)
}
#[cfg(not(windows))]
fn main() {
    eprintln!("WinFsp requires Windows");
    std::process::exit(1)
}
#[cfg(all(windows, debug_assertions))]
mod fault;
