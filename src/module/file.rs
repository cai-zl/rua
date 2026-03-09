use std::{fs::File, io::Read, path::Path};

use flate2::read::GzDecoder;
use mlua::prelude::*;
use tokio::fs;

use crate::module::StatelessModule;

pub struct FileModule;

impl FileModule {
    async fn read_string(_lua: Lua, path: String) -> LuaResult<String> {
        Ok(fs::read_to_string(&path).await?)
    }

    async fn read_gz(_lua: Lua, path: String) -> LuaResult<TarUserData> {
        Ok(TarUserData::new(fs::read(&path).await?))
    }

    fn read_zip(_lua: &Lua, path: String) -> LuaResult<ZipUserData> {
        Ok(ZipUserData::new(std::fs::File::open(&path)?)?)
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

impl StatelessModule for FileModule {
    fn registry(lua: &Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<TarUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set(
            "write_string",
            lua.create_async_function(Self::write_string)?,
        )?;
        module.set("read_string", lua.create_async_function(Self::read_string)?)?;
        module.set("read_gz", lua.create_async_function(Self::read_gz)?)?;
        module.set("read_zip", lua.create_function(Self::read_zip)?)?;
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
            let _ = &mut e?;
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
            if let Some(p) = p.as_os_str().to_str() {
                if p.eq(&name) {
                    let mut buf = Vec::with_capacity(1024);
                    e.read_to_end(&mut buf)?;
                    std::fs::write(&path, buf)?;
                    return Ok(());
                }
            }
        }
        Err(anyhow::anyhow!("File not found".to_string()))
    }

    pub fn read_to_string(&self, name: String) -> anyhow::Result<String> {
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            let e = &mut e?;
            let p = e.path()?;
            if let Some(p) = p.as_os_str().to_str() {
                if p.eq(&name) {
                    let mut buf = Vec::with_capacity(1024);
                    e.read_to_end(&mut buf)?;
                    return Ok(String::from_utf8_lossy(&buf).to_string());
                }
            }
        }
        Err(anyhow::anyhow!("File not found".to_string()))
    }

    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        let mut files = vec![];
        let gz = GzDecoder::new(&self.data[..]);
        let mut archive = tar::Archive::new(gz);
        for e in archive.entries()? {
            let e = &mut e?;
            let p = e.path()?;
            if let Some(p) = p.as_os_str().to_str() {
                files.push(p.to_string());
            }
        }
        Ok(files)
    }
}

impl LuaUserData for TarUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("size", |_, this, _: ()| Ok(this.size()));
        methods.add_method("save", |_, this, (name, path): (String, String)| {
            Ok(this.save(name, path)?)
        });
        methods.add_method("read_to_string", |_, this, name: String| {
            Ok(this.read_to_string(name)?)
        });
        methods.add_method("files", |_, this, _: ()| Ok(this.files()?));
    }
}

pub struct ZipUserData {
    archive: zip::ZipArchive<File>,
}

impl ZipUserData {
    pub fn new(f: File) -> anyhow::Result<Self> {
        let archive = zip::ZipArchive::new(f)?;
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

    pub fn read_to_string(&mut self, name: String) -> anyhow::Result<String> {
        let mut f = self.archive.by_name(&name)?;
        let mut buf = String::new();
        f.read_to_string(&mut buf)?;
        Ok(buf)
    }

    pub fn files(&self) -> anyhow::Result<Vec<String>> {
        let mut files = vec![];
        for f in self.archive.file_names() {
            files.push(f.to_string());
        }
        Ok(files)
    }
}

impl LuaUserData for ZipUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("size", |_, this, _: ()| Ok(this.size()));
        methods.add_method_mut("save", |_, this, (name, path): (String, String)| {
            Ok(this.save(name, path)?)
        });
        methods.add_method_mut("read_to_string", |_, this, name: String| {
            Ok(this.read_to_string(name)?)
        });
        methods.add_method("files", |_, this, _: ()| Ok(this.files()?));
    }
}

#[cfg(test)]
mod test {

    use mlua::prelude::*;

    use crate::module::{StatelessModule, file::FileModule};

    #[tokio::test]
    async fn test_read_zip_size() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local zip = file.read_zip([[C:\Users\GDU\Downloads\GDUTrack_20260202155058_qy809.kmz]])
        print(zip:size())
        "#,
        )
        .exec()?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_zip_files() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local zip = file.read_zip([[C:\Users\GDU\Downloads\GDUTrack_20260202155058_qy809.kmz]])
        for key, value in pairs(zip:files()) do
            print(key .. ' = ' .. value)
        end
        "#,
        )
        .exec()?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_zip_string() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local zip = file.read_zip([[C:\Users\GDU\Downloads\GDUTrack_20260202155058_qy809.kmz]])
        local data = zip:read_to_string('wpmz/template.kml')
        print(data)
        "#,
        )
        .exec()?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_zip_save() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local zip = file.read_zip([[C:\Users\GDU\Downloads\GDUTrack_20260202155058_qy809.kmz]])
        zip:save('wpmz/template.kml', [[C:\Users\GDU\Downloads\test.kml]])
        "#,
        )
        .exec()?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_gz_size() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local gz = file.read_gz([[C:\Users\GDU\Downloads\containerd-2.2.1-linux-amd64.tar.gz1]])
        print(gz:size())
        "#,
        )
        .exec_async()
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_gz_files() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local gz = file.read_gz([[C:\Users\GDU\Downloads\containerd-2.2.1-linux-amd64.tar.gz1]])
        for key, value in pairs(gz:files()) do
            print(key .. ' = ' .. value)
        end
        "#,
        )
        .exec_async()
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_tar_string() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local gz = file.read_gz([[C:\Users\GDU\Downloads\containerd-2.2.1-linux-amd64.tar.gz1]])
        local data = gz:read_to_string('bin/containerd-shim-runc-v2')
        print(data)
        "#,
        )
        .exec_async()
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn test_read_tar_save() -> anyhow::Result<()> {
        let lua = Lua::new();
        FileModule::registry(&lua)?;
        lua.load(
            r#"
        local file = require('file')
        local gz = file.read_gz([[C:\Users\GDU\Downloads\containerd-2.2.1-linux-amd64.tar.gz1]])
        gz:save('bin/containerd-shim-runc-v2', [[C:\Users\GDU\Downloads\test.kml]])
        "#,
        )
        .exec_async()
        .await?;
        Ok(())
    }
}
