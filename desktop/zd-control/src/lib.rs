#![forbid(unsafe_code)]
mod model;
pub use model::*;
pub mod offline;
#[cfg(windows)]
mod service;
#[cfg(windows)]
pub use service::*;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
pub use startup::*;
