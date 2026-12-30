//! WinFsp 2.2 x64 kernel components. Derived from WinFsp by Bill Zissimopoulos.
//! See the adjacent license and port map for coverage.
#![no_std]
#![deny(unsafe_code)]

pub mod buffer;
pub mod control;
pub mod device;
pub mod ioq;
pub mod irp;
pub mod name;
pub mod nodes;
pub mod ops;
pub mod statistics;
pub mod status;
pub mod sxs;
pub mod transaction;
pub mod transfer;
pub mod volume;
pub mod wire;
