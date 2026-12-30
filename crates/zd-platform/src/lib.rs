#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
pub fn owner() -> anyhow::Result<Vec<u8>> {
    anyhow::bail!("Creating or mounting Windows volumes requires a Windows SID")
}
