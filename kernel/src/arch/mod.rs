//! Architecture selection. Each architecture module exports `Arch` (which
//! implements the HAL traits), `TrapFrame`, `KContext` and a handful of boot
//! hooks used by `main.rs`.

#[cfg(target_arch = "x86_64")]
pub mod x86_64;
#[cfg(target_arch = "x86_64")]
pub use self::x86_64::*;

#[cfg(target_arch = "aarch64")]
pub mod aarch64;
#[cfg(target_arch = "aarch64")]
pub use self::aarch64::*;
