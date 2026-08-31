use std::{io::Cursor, io::Read, path::Path};

use flate2::read::GzDecoder;
use mlua::prelude::*;
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::module::LuaModule;

pub struct FileModule;

impl FileModule {
    async fn read_string(_lua: Lua, path: String) -> LuaResult<String> {
        Ok(fs::read_to_string(&path).await?)
    }

    async fn read_tar_gz(_lua: Lua, path: String) -> LuaResult<TarUserData> {
        Ok(TarUserData::new(fs::read(&path).await?))
    }

    async fn read_zip(_lua: Lua, path: String) -> LuaResult<ZipUserData> {
        Ok(ZipUserData::new(fs::read(&path).await?)?)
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

    fn is_file(_lua: &Lua, path: String) -> LuaResult<bool> {
        let path = Path::new(&path);
        Ok(path.is_file())
    }

    fn is_dir(_lua: &Lua, path: String) -> LuaResult<bool> {
        let path = Path::new(&path);
        Ok(path.is_dir())
    }

    fn exists(_lua: &Lua, path: String) -> LuaResult<bool> {
        let path = Path::new(&path);
        Ok(path.exists())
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
        lua.register_userdata_type::<TarUserData>(|_| {})?;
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
        module.set("read_tar_gz", lua.create_async_function(Self::read_tar_gz)?)?;
        module.set("read_zip", lua.create_async_function(Self::read_zip)?)?;
        module.set("remove_file", lua.create_async_function(Self::remove_file)?)?;
        module.set("remove_dir", lua.create_async_function(Self::remove_dir)?)?;
        module.set(
            "remove_dir_all",
            lua.create_async_function(Self::remove_dir_all)?,
        )?;
        module.set("is_file", lua.create_function(Self::is_file)?)?;
        module.set("is_dir", lua.create_function(Self::is_dir)?)?;
        module.set("exists", lua.create_function(Self::exists)?)?;
        module.set("create_dir", lua.create_async_function(Self::create_dir)?)?;
        module.set(
            "create_dir_all",
            lua.create_async_function(Self::create_dir_all)?,
        )?;
        lua.register_module("file", module)?;
        Ok(())
    }
}

pub struct TarUserData {
    data: Vec<u8>,
}

impl TarUserData {
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    pub fn size(&self) -> anyhow::Result<usize> {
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
        methods.add_method("size", |_, this, _: ()| Ok(this.size()));
        methods.add_method("save", |_, this, (name, path): (String, String)| {
            Ok(this.save(name, path)?)
        });
        methods.add_method("read_string", |_, this, name: String| {
            Ok(this.read_string(name)?)
        });
        methods.add_method("files", |_, this, _: ()| Ok(this.files()?));
        methods.add_method("extract", |_, this, dir: String| Ok(this.extract(dir)?));
    }
}

pub struct ZipUserData {
    archive: zip::ZipArchive<Cursor<Vec<u8>>>,
}

impl ZipUserData {
    pub fn new(data: Vec<u8>) -> anyhow::Result<Self> {
        let archive = zip::ZipArchive::new(Cursor::new(data))?;
        Ok(Self { archive })
    }

    pub fn size(&self) -> anyhow::Result<usize> {
        Ok(self.archive.len())
    }

    pub fn save(&mut self, name: String, path: String) -> anyhow::Result<()> {
        let mut f = self.archive.by_name(&name)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        std::fs::write(&path, buf)?;
        Ok(())
    }

    pub fn read_string(&mut self, name: String) -> anyhow::Result<String> {
        let mut f = self.archive.by_name(&name)?;
        let mut buf = String::new();
        f.read_to_string(&mut buf)?;
        Ok(buf)
    }

    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.archive.file_names().map(|f| f.to_string()).collect())
    }

    /// Extracts all entries into `dir` (skips entries with unsafe paths).
    pub fn extract(&mut self, dir: String) -> anyhow::Result<()> {
        std::fs::create_dir_all(&dir)?;
        for i in 0..self.archive.len() {
            let mut f = self.archive.by_index(i)?;
            let Some(name) = f.enclosed_name() else {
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
        Ok(())
    }
}

impl LuaUserData for ZipUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("size", |_, this, _: ()| Ok(this.size()));
        methods.add_method_mut("save", |_, this, (name, path): (String, String)| {
            Ok(this.save(name, path)?)
        });
        methods.add_method_mut("read_string", |_, this, name: String| {
            Ok(this.read_string(name)?)
        });
        methods.add_method("files", |_, this, _: ()| Ok(this.files()?));
        methods.add_method_mut("extract", |_, this, dir: String| Ok(this.extract(dir)?));
    }
}

#[cfg(test)]
mod test {
    use std::fs::File;
    use std::io::Write as _;
    use std::path::PathBuf;

    use mlua::prelude::*;

    use crate::module::{LuaModule, file::FileModule};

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
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        FileModule::registry(lua)?;
        let path = temp_path("test.zip");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local file = require('file')
        local zip = file.read_zip([[{p}]])
        assert(zip:size() == 2)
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
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        FileModule::registry(lua)?;
        let path = temp_path("save.zip");
        let out = temp_path("out.kml");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local file = require('file')
        local zip = file.read_zip([[{p}]])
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
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        FileModule::registry(lua)?;
        let path = temp_path("gz.tar.gz");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local file = require('file')
        local gz = file.read_tar_gz([[{p}]])
        assert(gz:size() == 2)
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
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        FileModule::registry(lua)?;
        let path = temp_path("gz_save.tar.gz");
        let out = temp_path("out.tool");
        make_gz(&path)?;
        lua.load(format!(
            r#"
        local file = require('file')
        local gz = file.read_tar_gz([[{p}]])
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
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        FileModule::registry(lua)?;
        let gz_path = temp_path("ex.tar.gz");
        let zip_path = temp_path("ex.zip");
        let gz_dir = temp_path("gz_out");
        let zip_dir = temp_path("zip_out");
        make_gz(&gz_path)?;
        make_zip(&zip_path)?;
        lua.load(format!(
            r#"
        local file = require('file')
        file.read_tar_gz([[{g}]]):extract([[{gd}]])
        file.read_zip([[{z}]]):extract([[{zd}]])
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
