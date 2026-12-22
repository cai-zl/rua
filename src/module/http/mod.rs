//! HTTP: 客户端 (client, reqwest) + 服务端 (server, hyper) + 反向代理 (proxy, 两者都开); feature http-client / http-server 各带一半, umbrella http = 两者

#![allow(
    clippy::module_inception,
    reason = "the group's http.rs file shares the directory name (Module Layout Rules rule 2)"
)]
#[cfg(feature = "http-client")]
pub(crate) mod client;
pub(crate) mod http;
#[cfg(all(feature = "http-client", feature = "http-server"))]
pub(crate) mod proxy;
#[cfg(feature = "http-server")]
pub(crate) mod server;
#[cfg(feature = "http-server")]
pub(crate) mod validate;
