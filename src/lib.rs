//! `ferros` library crate.
//!
//! Uses `#![cfg_attr(not(test), no_std)]` so pure kernel logic can be unit
//! tested on the host with `cargo test`.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]

pub mod arch;
pub mod config;
pub mod kernel;
