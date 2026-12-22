//! 消息中间件: mq 入口门面 + mqtt 后端 (后续 kafka 等也放这里)
#![allow(
    clippy::module_inception,
    reason = "the group's mq.rs file shares the directory name (Module Layout Rules rule 2)"
)]
pub(crate) mod mq;
pub(crate) mod mqtt;
