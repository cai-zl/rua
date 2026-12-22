use std::path::Path;

use mlua::prelude::*;
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::module::LuaModule;

pub struct FileModule;

impl FileModule {
    async fn read_string(_lua: Lua, path: String) -> LuaResult<String> {
        Ok(fs::read_to_string(&path).await?)
    }

    /// 二进制读取, 返回字节串
    async fn read_bytes(lua: Lua, path: String) -> LuaResult<LuaString> {
        lua.create_string(fs::read(&path).await?)
    }

    async fn write_bytes(_lua: Lua, (path, bytes): (String, LuaString)) -> LuaResult<()> {
        Ok(fs::write(path, bytes.as_bytes()).await?)
    }

    /// 元信息 { size, is_file, is_dir, modified_ms }; 路径不存在原样报错
    async fn metadata(_lua: Lua, path: String) -> LuaResult<LuaTable> {
        let m = fs::metadata(&path).await?;
        let t = _lua.create_table()?;
        t.set("size", m.len() as i64)?;
        t.set("is_file", m.is_file())?;
        t.set("is_dir", m.is_dir())?;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "milliseconds since the Unix epoch of a filesystem timestamp fit in i64"
        )]
        let modified_ms = m
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| LuaError::RuntimeError("modified time not available".to_string()))?
            .as_millis() as i64;
        t.set("modified_ms", modified_ms)?;
        Ok(t)
    }

    async fn remove_file(_lua: Lua, file: String) -> LuaResult<()> {
        Ok(fs::remove_file(file).await?)
    }

    async fn remove_dir(_lua: Lua, dir: String) -> LuaResult<()> {
        Ok(fs::remove_dir(dir).await?)
    }

    async fn remove_dir_all(_lua: Lua, dir: String) -> LuaResult<()> {
        Ok(fs::remove_dir_all(dir).await?)
    }

    async fn write_string(_lua: Lua, (path, contents): (String, String)) -> LuaResult<()> {
        Ok(fs::write(path, contents).await?)
    }

    async fn append_string(_lua: Lua, (path, contents): (String, String)) -> LuaResult<()> {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        f.write_all(contents.as_bytes()).await?;
        Ok(())
    }

    async fn read_dir(_lua: Lua, path: String) -> LuaResult<Vec<String>> {
        let mut entries = fs::read_dir(&path).await?;
        let mut names = vec![];
        while let Some(e) = entries.next_entry().await? {
            names.push(e.file_name().to_string_lossy().to_string());
        }
        Ok(names)
    }

    async fn copy(_lua: Lua, (from, to): (String, String)) -> LuaResult<u64> {
        Ok(fs::copy(&from, &to).await?)
    }

    async fn rename(_lua: Lua, (from, to): (String, String)) -> LuaResult<()> {
        Ok(fs::rename(&from, &to).await?)
    }

    async fn is_file(_lua: Lua, path: String) -> LuaResult<bool> {
        Ok(fs::metadata(&path)
            .await
            .map(|m| m.is_file())
            .unwrap_or(false))
    }

    async fn is_dir(_lua: Lua, path: String) -> LuaResult<bool> {
        Ok(fs::metadata(&path)
            .await
            .map(|m| m.is_dir())
            .unwrap_or(false))
    }

    async fn exists(_lua: Lua, path: String) -> LuaResult<bool> {
        Ok(fs::try_exists(&path).await.unwrap_or(false))
    }

    async fn create_dir(_lua: Lua, path: String) -> LuaResult<()> {
        let path = Path::new(&path);
        if !path.exists() {
            fs::create_dir(path).await?;
        }
        Ok(())
    }

    async fn create_dir_all(_lua: Lua, path: String) -> LuaResult<()> {
        let path = Path::new(&path);
        if !path.exists() {
            fs::create_dir_all(path).await?;
        }
        Ok(())
    }
}

impl LuaModule for FileModule {
    const NAME: &'static str = "file";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "write_string",
            lua.create_async_function(Self::write_string)?,
        )?;
        module.set(
            "append_string",
            lua.create_async_function(Self::append_string)?,
        )?;
        module.set("read_dir", lua.create_async_function(Self::read_dir)?)?;
        module.set("copy", lua.create_async_function(Self::copy)?)?;
        module.set("rename", lua.create_async_function(Self::rename)?)?;
        module.set("read_string", lua.create_async_function(Self::read_string)?)?;
        module.set("read_bytes", lua.create_async_function(Self::read_bytes)?)?;
        module.set("write_bytes", lua.create_async_function(Self::write_bytes)?)?;
        module.set("metadata", lua.create_async_function(Self::metadata)?)?;
        module.set("remove_file", lua.create_async_function(Self::remove_file)?)?;
        module.set("remove_dir", lua.create_async_function(Self::remove_dir)?)?;
        module.set(
            "remove_dir_all",
            lua.create_async_function(Self::remove_dir_all)?,
        )?;
        module.set("is_file", lua.create_async_function(Self::is_file)?)?;
        module.set("is_dir", lua.create_async_function(Self::is_dir)?)?;
        module.set("exists", lua.create_async_function(Self::exists)?)?;
        module.set("create_dir", lua.create_async_function(Self::create_dir)?)?;
        module.set(
            "create_dir_all",
            lua.create_async_function(Self::create_dir_all)?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
