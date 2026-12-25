pub(crate) mod tar;
pub(crate) mod zip;

use mlua::prelude::*;

use crate::core::rt_err;

/// 把阻塞的压缩包 IO 放到专用线程执行, 避免卡住 tokio worker (定时器/mqtt 回调等会停摆)
pub(crate) async fn off_thread<T, F>(f: F) -> LuaResult<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(rt_err(e)),
        Err(e) => Err(mlua::Error::RuntimeError(format!(
            "blocking task failed: {e}"
        ))),
    }
}
