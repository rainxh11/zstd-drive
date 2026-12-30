#[cfg(windows)]
mod adapter;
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
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().ok_or_else(|| anyhow::anyhow!(
        "This is the filesystem host. Open ZstdDrive.exe or run zdrive mount <file.zdrive> --drive Z:"
    ))?;
    if command == "mount" || command == "mount-managed" {
        let path =
            std::path::PathBuf::from(args.next().ok_or_else(|| anyhow::anyhow!("missing path"))?);
        let drive = zd_platform::free_drive(&args.next().unwrap_or_default().to_string_lossy())?;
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
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| anyhow::anyhow!("missing value"))
            };
            match flag.to_str() {
                Some("--gpu") => gpu = value()?,
                Some("--raw") => raw = true,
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
        return adapter::run(path, drive, raw, managed, options, &gpu);
    }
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
