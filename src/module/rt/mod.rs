//! 运行时: 调度、后台执行、扩展加载
#![allow(
    clippy::module_inception,
    reason = "the group's rt.rs file shares the directory name (Module Layout Rules rule 2)"
)]
pub(crate) mod ext;
pub(crate) mod rt;
pub(crate) mod task;
