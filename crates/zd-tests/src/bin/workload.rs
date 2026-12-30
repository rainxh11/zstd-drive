#[cfg(windows)]
#[path = "../workload.rs"]
mod workload;
#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    workload::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows harness only");
    std::process::exit(1)
}
