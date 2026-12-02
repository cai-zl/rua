use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use mlua::prelude::*;

use crate::module::LuaModule;
use crate::module::rt::rt::check_file_path;

/// 已注册的 ext 模块 (名称, 源文件路径); 表注册的模块路径为 None, 不能 reload
type Registry = Arc<Mutex<Vec<(String, Option<String>)>>>;

pub struct ExtModule;

impl ExtModule {
    fn index(reg: &Registry, name: &str) -> Option<usize> {
        reg.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .position(|(n, _)| n == name)
    }

    fn check_new(reg: &Registry, name: &str) -> LuaResult<()> {
        if let Some(msg) = crate::module::missing_builtin(name) {
            return Err(LuaError::RuntimeError(msg));
        }
        if crate::module::is_builtin(name) {
            return Err(LuaError::RuntimeError(format!(
                "module `{name}` is a built-in module"
            )));
        }
        if Self::index(reg, name).is_some() {
            return Err(LuaError::RuntimeError(format!(
                "module `{name}` is already registered"
            )));
        }
        Ok(())
    }

    /// 执行模块文件 (路径规则同 rt.execute: cwd 相对), 文件必须 return 一个 table
    fn eval_file(lua: &Lua, path: &str) -> LuaResult<LuaTable> {
        let file = check_file_path(path).map_err(|e| LuaError::RuntimeError(e.to_string()))?;
        match lua.load(file).eval::<LuaValue>()? {
            LuaValue::Table(table) => Ok(table),
            other => Err(LuaError::RuntimeError(format!(
                "module file `{path}` must return a table, got {}",
                other.type_name()
            ))),
        }
    }

    /// 写 package.loaded[name] 并登记
    fn install(
        lua: &Lua,
        reg: &Registry,
        name: &str,
        path: Option<String>,
        module: LuaTable,
    ) -> LuaResult<()> {
        lua.register_module(name, module)?;
        reg.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name.to_string(), path));
        Ok(())
    }

    /// 校验名字后执行并登记 (ext.load 与 ext/ 自动加载共用)
    fn load_file(lua: &Lua, reg: &Registry, name: &str, path: &str) -> LuaResult<LuaTable> {
        Self::check_new(reg, name)?;
        let table = Self::eval_file(lua, path)?;
        Self::install(lua, reg, name, Some(path.to_string()), table.clone())?;
        Ok(table)
    }

    /// ext/<name>.lua; 名字里的 `.` 视作目录分隔 (同 package.path)
    fn ext_path(name: &str) -> String {
        format!("ext/{}.lua", name.replace('.', "/"))
    }

    fn not_registered(name: &str) -> LuaError {
        LuaError::RuntimeError(format!("module `{name}` is not registered"))
    }
}

impl LuaModule for ExtModule {
    const NAME: &'static str = "ext";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let reg: Registry = Arc::new(Mutex::new(Vec::new()));
        let module = lua.create_table()?;
        let r = reg.clone();
        module.set(
            "register",
            lua.create_function(move |lua, (name, table): (String, LuaTable)| {
                Self::check_new(&r, &name)?;
                Self::install(lua, &r, &name, None, table)
            })?,
        )?;
        let r = reg.clone();
        module.set(
            "load",
            lua.create_function(move |lua, (name, path): (String, String)| {
                Self::load_file(lua, &r, &name, &path).map(|_| ())
            })?,
        )?;
        let r = reg.clone();
        module.set(
            "reload",
            lua.create_function(move |lua, name: String| {
                let i = Self::index(&r, &name).ok_or_else(|| Self::not_registered(&name))?;
                let path = r.lock().unwrap_or_else(PoisonError::into_inner)[i]
                    .1
                    .clone()
                    .ok_or_else(|| {
                        LuaError::RuntimeError(format!(
                            "module `{name}` was not loaded from a file"
                        ))
                    })?;
                // 覆盖 package.loaded[name]; 已拿到旧 table 的代码不受影响
                lua.register_module(&name, Self::eval_file(lua, &path)?)
            })?,
        )?;
        let r = reg.clone();
        module.set(
            "unregister",
            lua.create_function(move |lua, name: String| {
                let i = Self::index(&r, &name).ok_or_else(|| Self::not_registered(&name))?;
                r.lock().unwrap_or_else(PoisonError::into_inner).remove(i);
                let package: LuaTable = lua.globals().get("package")?;
                let loaded: LuaTable = package.get("loaded")?;
                loaded.set(name, LuaValue::Nil)?;
                Ok(())
            })?,
        )?;
        let r = reg.clone();
        module.set(
            "has",
            lua.create_function(move |_, name: String| Ok(Self::index(&r, &name).is_some()))?,
        )?;
        let r = reg.clone();
        module.set(
            "list",
            lua.create_function(move |_, _: ()| {
                Ok(r.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .map(|(n, _)| n.clone())
                    .collect::<Vec<_>>())
            })?,
        )?;
        // ext/<name>.lua 自动加载: 追加到 package.searchers 末尾。searcher 须返回 loader 函数
        // (require 调用之并以返回值作为模块; 非 string/函数结果会被 require 忽略),
        // 文件不存在返回字符串说明, 由 require 汇总 not found
        let package: LuaTable = lua.globals().get("package")?;
        let searchers: LuaTable = package.get("searchers")?;
        let r = reg.clone();
        searchers.raw_set(
            searchers.raw_len() + 1,
            lua.create_function(move |lua, name: String| {
                let path = Self::ext_path(&name);
                if !Path::new(&path).is_file() {
                    return Ok(LuaValue::String(
                        lua.create_string(format!("\n\tno file './{path}'"))?,
                    ));
                }
                let r = r.clone();
                Ok(LuaValue::Function(lua.create_function(
                    move |lua, _: String| {
                        Self::load_file(lua, &r, &name, &path).map(LuaValue::Table)
                    },
                )?))
            })?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod ext_test {
    use crate::module::rt::ext::ExtModule;
    use crate::module::testing;

    #[test]
    fn register_load_reload_list_and_guard() {
        let lua = testing::lua_with::<ExtModule>();
        let dir = std::env::temp_dir().join(format!("rua-ext-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("mod.lua");
        let bad = dir.join("bad.lua");
        let missing = dir.join("missing.lua");
        std::fs::write(&path, "return { n = 1 }").unwrap();
        std::fs::write(&bad, "return 42").unwrap();
        for (k, v) in [
            ("path", path.to_string_lossy().to_string()),
            ("bad", bad.to_string_lossy().to_string()),
            ("missing", missing.to_string_lossy().to_string()),
        ] {
            lua.globals().set(k, v).unwrap();
        }
        lua.load(
            r#"
            local ext = require('ext')
            ext.register('t', { v = 1 })
            assert(require('t').v == 1 and ext.has('t') and not ext.has('nope'))
            ext.load('m', path)
            assert(require('m').n == 1)
            "#,
        )
        .exec()
        .unwrap();
        std::fs::write(&path, "return { n = 2 }").unwrap();
        lua.load(
            r#"
            local ext = require('ext')
            -- reload 重新执行文件并覆盖 package.loaded, 新 require 拿到新表
            ext.reload('m')
            assert(require('m').n == 2)
            assert(table.concat(ext.list(), ',') == 't,m')
            ext.unregister('t')
            assert(package.loaded.t == nil and not ext.has('t'))
            local ok, err = pcall(require, 't')
            assert(not ok and tostring(err):find("module 't' not found", 1, true))
            local ok, err = pcall(ext.register, 'log', {})
            assert(not ok and tostring(err):find('module `log` is a built-in module', 1, true))
            local ok, err = pcall(ext.load, 'm', path)
            assert(not ok and tostring(err):find('module `m` is already registered', 1, true))
            local ok, err = pcall(ext.reload, 'nope')
            assert(not ok and tostring(err):find('module `nope` is not registered', 1, true))
            ext.register('tbl', {})
            local ok, err = pcall(ext.reload, 'tbl')
            assert(not ok and tostring(err):find('module `tbl` was not loaded from a file', 1, true))
            local ok, err = pcall(ext.load, 'bad', bad)
            assert(not ok and tostring(err):find('must return a table, got integer', 1, true))
            local ok, err = pcall(ext.load, 'nf', missing)
            assert(not ok and tostring(err):find('file path does not exist or is not a file', 1, true))
            "#,
        )
        .exec()
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ext_dir_searcher_appended_and_lazy() {
        let lua = testing::lua_with::<ExtModule>();
        // 未命中返回说明字符串, require 汇总 not found
        let err = lua
            .load("require('nope_zzz')")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(err.contains("module 'nope_zzz' not found"), "{err}");
        assert_eq!(ExtModule::ext_path("hello"), "ext/hello.lua");
        assert_eq!(ExtModule::ext_path("util.text"), "ext/util/text.lua");
    }
}
