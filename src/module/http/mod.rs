//! HTTP: 客户端 (client, reqwest) + 服务端 (server, hyper); feature http-client / http-server 各带一半, umbrella http = 两者

#![allow(clippy::module_inception)]
#[cfg(feature = "http-client")]
pub(crate) mod client;
pub(crate) mod http;
#[cfg(feature = "http-server")]
pub(crate) mod server;
#[cfg(feature = "http-server")]
pub(crate) mod validate;
