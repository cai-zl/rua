use std::io::Read;
use std::sync::Arc;

use flate2::read::GzDecoder;
use mlua::prelude::*;
use tokio::fs;

use super::off_thread;
use crate::module::LuaModule;

pub struct TarModule;

impl TarModule {
    async fn read_gz(_lua: Lua, path: String) -> LuaResult<TarUserData> {
        Ok(TarUserData::new(fs::read(&path).await?))
    }
}

impl LuaModule for TarModule {
    const NAME: &'static str = "tar";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<TarUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set("read_gz", lua.create_async_function(Self::read_gz)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct TarUserData {
    data: Arc<Vec<u8>>,
}

impl TarUserData {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data: Arc::new(data),
        }
    }

    /// 条目个数
    pub fn len(&self) -> anyhow::Result<usize> {
        let mut size = 0;
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            e?;
            size += 1;
        }
        Ok(size)
    }

    pub fn save(&self, name: String, path: String) -> anyhow::Result<()> {
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            let e = &mut e?;
            let p = e.path()?;
            if let Some(p) = p.as_os_str().to_str()
                && p.eq(&name)
            {
                let mut buf = Vec::with_capacity(1024);
                e.read_to_end(&mut buf)?;
                std::fs::write(&path, buf)?;
                return Ok(());
            }
        }
        Err(anyhow::anyhow!("File not found"))
    }

    pub fn read_string(&self, name: String) -> anyhow::Result<String> {
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            let e = &mut e?;
            let p = e.path()?;
            if let Some(p) = p.as_os_str().to_str()
                && p.eq(&name)
            {
                let mut buf = Vec::with_capacity(1024);
                e.read_to_end(&mut buf)?;
                return Ok(String::from_utf8_lossy(&buf).to_string());
            }
        }
        Err(anyhow::anyhow!("File not found"))
    }

    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        let mut files = vec![];
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            let e = e?;
            let p = e.path()?;
            if let Some(p) = p.as_os_str().to_str() {
                files.push(p.to_string());
            }
        }
        Ok(files)
    }

    /// Extracts all entries into `dir` (rejects path traversal entries).
    pub fn extract(&self, dir: String) -> anyhow::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        archive.unpack(&dir)?;
        Ok(())
    }
}

impl LuaUserData for TarUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method("len", |_, this, _: ()| async move {
            let data = this.data.clone();
            off_thread(move || TarUserData { data }.len()).await
        });
        methods.add_async_method(
            "save",
            |_, this, (name, path): (String, String)| async move {
                let data = this.data.clone();
                off_thread(move || TarUserData { data }.save(name, path)).await
            },
        );
        methods.add_async_method("read_string", |_, this, name: String| async move {
            let data = this.data.clone();
            off_thread(move || TarUserData { data }.read_string(name)).await
        });
        methods.add_async_method("files", |_, this, _: ()| async move {
            let data = this.data.clone();
            off_thread(move || TarUserData { data }.files()).await
        });
        methods.add_async_method("extract", |_, this, dir: String| async move {
            let data = this.data.clone();
            off_thread(move || TarUserData { data }.extract(dir)).await
        });
    }
}

#[cfg(test)]
mod test {
    use std::path::PathBuf;

    use crate::module::archive::tar::TarModule;
    use crate::module::testing;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rua_file_test_{}_{}", std::process::id(), name))
    }

    fn make_gz(path: &std::path::Path) -> anyhow::Result<()> {
        let mut buf = vec![];
        {
            let enc = flate2::write::GzEncoder::new(&mut buf, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(9);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, "hello.txt", b"hello tar".as_slice())?;
            let mut header = tar::Header::new_gnu();
            header.set_size(6);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, "bin/tool", b"binary".as_slice())?;
            builder.into_inner()?.finish()?;
        }
        std::fs::write(path, buf)?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_gz() -> anyhow::Result<()> {
        let lua = testing::lua_with::<TarModule>();
        let path = temp_path("gz.tar.gz");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local archive = require('tar')
        local gz = archive.read_gz([[{p}]])
        assert(gz:len() == 2)
        local data = gz:read_string('hello.txt')
        assert(data == 'hello tar')
        "#,
            p = path.to_string_lossy()
        ))
        .exec_async()
        .await?;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn test_read_gz_save() -> anyhow::Result<()> {
        let lua = testing::lua_with::<TarModule>();
        let path = temp_path("gz_save.tar.gz");
        let out = temp_path("out.tool");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local archive = require('tar')
        local gz = archive.read_gz([[{p}]])
        gz:save('bin/tool', [[{o}]])
        "#,
            p = path.to_string_lossy(),
            o = out.to_string_lossy()
        ))
        .exec_async()
        .await?;
        assert_eq!(std::fs::read(&out)?, b"binary");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&out);
        Ok(())
    }

    #[tokio::test]
    async fn test_extract() -> anyhow::Result<()> {
        let lua = testing::lua_with::<TarModule>();
        let gz_path = temp_path("ex.tar.gz");
        let gz_dir = temp_path("gz_out");
        make_gz(&gz_path)?;
        lua.load(format!(
            r#"
        local archive = require('tar')
        archive.read_gz([[{g}]]):extract([[{gd}]])
        "#,
            g = gz_path.to_string_lossy(),
            gd = gz_dir.to_string_lossy()
        ))
        .exec_async()
        .await?;
        assert_eq!(
            std::fs::read_to_string(gz_dir.join("hello.txt"))?,
            "hello tar"
        );
        let _ = std::fs::remove_file(&gz_path);
        let _ = std::fs::remove_dir_all(&gz_dir);
        Ok(())
    }
}
