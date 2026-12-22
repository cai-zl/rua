#![allow(
    clippy::module_inception,
    reason = "the group's cache.rs file shares the directory name (Module Layout Rules rule 2)"
)]
pub(crate) mod cache;
#[cfg(feature = "redis")]
pub(crate) mod redis;
