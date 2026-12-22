//! WebSocket 客户端: 独立模块 ws (feature ws); 与 http-server 的 r:ws 互不依赖

#![allow(
    clippy::module_inception,
    reason = "the group's ws.rs file shares the directory name (Module Layout Rules rule 2)"
)]
pub(crate) mod ws;
