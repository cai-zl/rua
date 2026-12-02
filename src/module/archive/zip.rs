use std::sync::{Arc, Mutex, MutexGuard};
use std::{io::Cursor, io::Read, path::Path};

use mlua::prelude::*;
use tokio::fs;

use super::off_thread;
use crate::module::LuaModule;

pub struct ZipModule;

impl ZipModule {
    async fn read(_lua: Lua, path: String) -> LuaResult<ZipUserData> {
        Ok(ZipUserData::new(fs::read(&path).await?)?)
    }
}

impl LuaModule for ZipModule {
    const NAME: &'static str = "zip";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<ZipUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set("read", lua.create_async_function(Self::read)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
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

    use crate::module::archive::zip::ZipModule;
    use crate::module::testing;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rua_file_test_{}_{}", std::process::id(), name))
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
    async fn test_read() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ZipModule>();
        let path = temp_path("test.zip");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local archive = require('zip')
        local zip = archive.read([[{p}]])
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
    async fn test_read_save() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ZipModule>();
        let path = temp_path("save.zip");
        let out = temp_path("out.kml");
        make_zip(&path)?;
        lua.load(format!(
            r#"
        local archive = require('zip')
        local zip = archive.read([[{p}]])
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
    async fn test_extract() -> anyhow::Result<()> {
        let lua = testing::lua_with::<ZipModule>();
        let zip_path = temp_path("ex.zip");
        let zip_dir = temp_path("zip_out");
        make_zip(&zip_path)?;
        lua.load(format!(
            r#"
        local archive = require('zip')
        archive.read([[{z}]]):extract([[{zd}]])
        "#,
            z = zip_path.to_string_lossy(),
            zd = zip_dir.to_string_lossy()
        ))
        .exec_async()
        .await?;
        assert_eq!(
            std::fs::read_to_string(zip_dir.join("wpmz/template.kml"))?,
            "<Document></Document>"
        );
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_dir_all(&zip_dir);
        Ok(())
    }
}
