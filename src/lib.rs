pub mod apply;
pub mod build;
pub mod bundle;
pub mod config;
pub mod daemon;
mod packages;
#[doc(hidden)]
pub mod resources;
pub mod secrets;
pub mod state;
pub mod sync;
pub mod target;
pub mod transport;

#[cfg(test)]
extern crate self as dotm;

#[cfg(test)]
#[path = "target/sensitive_tests.rs"]
mod target_sensitive_tests;
