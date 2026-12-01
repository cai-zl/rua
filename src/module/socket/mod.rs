pub(crate) mod tcp;
pub(crate) mod udp;

use std::time::Duration;

use anyhow::anyhow;

/// 可选超时包装 (同 wait(timeout_ms?) 约定: 超时报错); what 为完整动作描述, 如 "tcp read"
pub(crate) async fn timed<T>(
    ms: Option<u64>,
    what: &str,
    fut: impl Future<Output = std::io::Result<T>>,
) -> anyhow::Result<T> {
    match ms {
        Some(ms) => tokio::time::timeout(Duration::from_millis(ms), fut)
            .await
            .map_err(|_| anyhow!("{what} timed out after {ms}ms"))?,
        None => fut.await,
    }
    .map_err(Into::into)
}
