use std::sync::{Arc, Mutex, MutexGuard};
use std::{io::Cursor, io::Read, path::Path};

use flate2::read::GzDecoder;
use mlua::prelude::*;
use tokio::fs;

use crate::module::LuaModule;

pub struct ArchiveModule;

impl ArchiveModule {
    async fn read_tar_gz(_lua: Lua, path: String) -> LuaResult<TarUserData> {
        Ok(TarUserData::new(fs::read(&path).await?))
    }

    async fn read_zip(_lua: Lua, path: String) -> LuaResult<ZipUserData> {
        Ok(ZipUserData::new(fs::read(&path).await?)?)
    }
}

impl LuaModule for ArchiveModule {
    const NAME: &'static str = "archive";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<TarUserData>(|_| {})?;
        lua.register_userdata_type::<ZipUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set("read_tar_gz", lua.create_async_function(Self::read_tar_gz)?)?;
        module.set("read_zip", lua.create_async_function(Self::read_zip)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

/// 把阻塞的压缩包 IO 放到专用线程执行, 避免卡住 tokio worker (定时器/mqtt 回调等会停摆)
async fn off_thread<T, F>(f: F) -> LuaResult<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(mlua::Error::RuntimeError(e.to_string())),
        Err(e) => Err(mlua::Error::RuntimeError(format!(
            "blocking task failed: {e}"
        ))),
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

#[derive(Clone)]
pub struct ZipUserData {
    archive: Arc<Mutex<zip::ZipArchive<Cursor<Vec<u8>>>>>,
}

impl ZipUserData {
    pub fn new(data: Vec<u8>) -> anyhow::Result<Self> {
        let archive = zip::ZipArchive::new(Cursor::new(data))?;
        Ok(Self {
            archive: Arc::new(Mutex::new(archive)),
        })
    }

    fn lock(&self) -> anyhow::Result<MutexGuard<'_, zip::ZipArchive<Cursor<Vec<u8>>>>> {
        self.archive
            .lock()
            .map_err(|e| anyhow::anyhow!("zip archive lock poisoned: {e}"))
    }

    /// 条目个数
    pub fn len(&self) -> anyhow::Result<usize> {
        Ok(self.lock()?.len())
    }

    pub fn save(&self, name: String, path: String) -> anyhow::Result<()> {
        let mut archive = self.lock()?;
        let mut f = archive.by_name(&name)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        std::fs::write(&path, buf)?;
        Ok(())
    }

    pub fn read_string(&self, name: String) -> anyhow::Result<String> {
        let mut archive = self.lock()?;
        let mut f = archive.by_name(&name)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        // 与 tar 保持一致: 非 UTF-8 内容按替换字符返回而不是报错
        Ok(String::from_utf8_lossy(&buf).to_string())
    }

    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.lock()?.file_names().map(|f| f.to_string()).collect())
    }

    /// Extracts all entries into `dir`; entries with unsafe paths are skipped
    /// and reported as an error (与 tar unpack 的报错行为对齐).
    pub fn extract(&self, dir: String) -> anyhow::Result<()> {
        let mut archive = self.lock()?;
        std::fs::create_dir_all(&dir)?;
        let mut skipped: Vec<String> = vec![];
        for i in 0..archive.len() {
            let mut f = archive.by_index(i)?;
            let Some(name) = f.enclosed_name() else {
                skipped.push(f.name().to_string());
                continue;
            };
            let out = Path::new(&dir).join(name);
            if f.is_dir() {
                std::fs::create_dir_all(&out)?;
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            std::fs::write(&out, buf)?;
        }
        if !skipped.is_empty() {
            return Err(anyhow::anyhow!(
                "zip contains entries with unsafe paths, skipped: {}",
                skipped.join(", ")
            ));
        }
        Ok(())
    }
}

impl LuaUserData for ZipUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method("len", |_, this, _: ()| async move {
            let archive = this.archive.clone();
            off_thread(move || ZipUserData { archive }.len()).await
        });
        methods.add_async_method(
            "save",
            |_, this, (name, path): (String, String)| async move {
                let archive = this.archive.clone();
                off_thread(move || ZipUserData { archive }.save(name, path)).await
            },
        );
        methods.add_async_method("read_string", |_, this, name: String| async move {
            let archive = this.archive.clone();
            off_thread(move || ZipUserData { archive }.read_string(name)).await
        });
        methods.add_async_method("files", |_, this, _: ()| async move {
            let archive = this.archive.clone();
            off_thread(move || ZipUserData { archive }.files()).await
        });
        methods.add_async_method("extract", |_, this, dir: String| async move {
            let archive = this.archive.clone();
            off_thread(move || ZipUserData { archive }.extract(dir)).await
        });
    }
}

#[cfg(test)]
mod test {
    use std::fs::File;
    use std::io::Write as _;
    use std::path::PathBuf;

    use crate::module::archive::archive::ArchiveModule;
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

    fn make_zip(path: &std::path::Path) -> anyhow::Result<()> {
        let f = File::create(path)?;
        let mut w = zip::ZipWriter::new(f);
        w.start_file(
            "wpmz/template.kml",
            zip::write::SimpleFileOptions::default(),
        )?;
        w.write_all(b"<Document></Document>")?;
        w.start_file("other.txt", zip::write::SimpleFileOptions::default())?;
        w.write_all(b"data")?;
        w.finish()?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_zip() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ArchiveModule>();
        let path = temp_path("test.zip");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local archive = require('archive')
        local zip = archive.read_zip([[{p}]])
        assert(zip:len() == 2)
        local names = zip:files()
        assert(names[1] == 'wpmz/template.kml' or names[2] == 'wpmz/template.kml')
        local data = zip:read_string('wpmz/template.kml')
        assert(data == '<Document></Document>')
        "#,
            p = path.to_string_lossy()
        ))
        .exec_async()
        .await?;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn test_read_zip_save() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ArchiveModule>();
        let path = temp_path("save.zip");
        let out = temp_path("out.kml");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local archive = require('archive')
        local zip = archive.read_zip([[{p}]])
        zip:save('wpmz/template.kml', [[{o}]])
        "#,
            p = path.to_string_lossy(),
            o = out.to_string_lossy()
        ))
        .exec_async()
        .await?;
        assert_eq!(std::fs::read_to_string(&out)?, "<Document></Document>");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&out);
        Ok(())
    }

    #[tokio::test]
    async fn test_read_tar_gz() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ArchiveModule>();
        let path = temp_path("gz.tar.gz");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local archive = require('archive')
        local gz = archive.read_tar_gz([[{p}]])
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
    async fn test_read_tar_gz_save() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ArchiveModule>();
        let path = temp_path("gz_save.tar.gz");
        let out = temp_path("out.tool");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local archive = require('archive')
        local gz = archive.read_tar_gz([[{p}]])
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
        let lua = testing::lua_with::<ArchiveModule>();
        let gz_path = temp_path("ex.tar.gz");
        let zip_path = temp_path("ex.zip");
        let gz_dir = temp_path("gz_out");
        let zip_dir = temp_path("zip_out");
        make_gz(&gz_path)?;
        make_zip(&zip_path)?;
        lua.load(format!(
            r#"
        local archive = require('archive')
        archive.read_tar_gz([[{g}]]):extract([[{gd}]])
        archive.read_zip([[{z}]]):extract([[{zd}]])
        "#,
            g = gz_path.to_string_lossy(),
            gd = gz_dir.to_string_lossy(),
            z = zip_path.to_string_lossy(),
            zd = zip_dir.to_string_lossy()
        ))
        .exec_async()
        .await?;
        assert_eq!(
            std::fs::read_to_string(gz_dir.join("hello.txt"))?,
            "hello tar"
        );
        assert_eq!(
            std::fs::read_to_string(zip_dir.join("wpmz/template.kml"))?,
            "<Document></Document>"
        );
        let _ = std::fs::remove_file(&gz_path);
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_dir_all(&gz_dir);
        let _ = std::fs::remove_dir_all(&zip_dir);
        Ok(())
    }
}
