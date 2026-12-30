#[cfg(all(debug_assertions, windows))]
#[path = "../campaign.rs"]
mod campaign;
#[cfg(all(debug_assertions, windows))]
fn main() -> anyhow::Result<()> {
    campaign::main()
}
#[cfg(not(all(debug_assertions, windows)))]
fn main() {
    eprintln!("debug Windows host required");
    std::process::exit(1)
}
