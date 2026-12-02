//! HTTP: 客户端 (client, reqwest) + 服务端 (server, hyper)

#![allow(clippy::module_inception)]
pub(crate) mod client;
pub(crate) mod http;
pub(crate) mod server;
pub(crate) mod validate;
