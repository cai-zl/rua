//! 消息中间件: mq 入口门面 + mqtt 后端 (后续 kafka 等也放这里)
#![allow(clippy::module_inception)]
pub(crate) mod mq;
pub(crate) mod mqtt;
