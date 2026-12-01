use std::path::{Component, Path, PathBuf};

use mlua::prelude::*;

use crate::module::LuaModule;

pub struct PathModule;

impl PathModule {
    /// 拼接路径; b 为绝对路径时结果即 b
    fn join(_: &Lua, (a, b): (String, String)) -> LuaResult<String> {
        Ok(Path::new(&a).join(&b).to_string_lossy().into_owned())
    }

    /// 最后一个组件; `..` / `/` / `.` 等无文件名时返回 nil
    fn basename(_: &Lua, p: String) -> LuaResult<Option<String>> {
        Ok(Path::new(&p)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned()))
    }

    /// 父目录; 无父目录时返回 nil
    fn dirname(_: &Lua, p: String) -> LuaResult<Option<String>> {
        Ok(Path::new(&p)
            .parent()
            .map(|s| s.to_string_lossy().into_owned()))
    }

    /// 扩展名 (不带点, 保留大小写); `.gitignore` 等隐藏文件返回 nil
    fn extname(_: &Lua, p: String) -> LuaResult<Option<String>> {
        Ok(Path::new(&p)
            .extension()
            .map(|s| s.to_string_lossy().into_owned()))
    }

    /// 纯词法规范化: 折叠 `.` 与 `..`, 不触碰文件系统; 相对路径越过顶端时保留 `..`
    fn normalize(_: &Lua, p: String) -> LuaResult<String> {
        let mut out = PathBuf::new();
        for comp in Path::new(&p).components() {
            match comp {
                Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
                Component::CurDir => {}
                Component::Normal(c) => out.push(c),
                Component::ParentDir => {
                    // out 已是根 (`/`、`C:\`) 或为空且相对时不能上溯;
                    // `Path::file_name` 对 `..` 返回 None, 连续多个 `..` 会正确累加
                    if out.file_name().is_some() {
                        out.pop();
                    } else if !out.has_root() {
                        out.push("..");
                    }
                }
            }
        }
        if out.as_os_str().is_empty() {
            return Ok(".".to_string());
        }
        Ok(out.to_string_lossy().into_owned())
    }

    /// 是否绝对路径 (纯词法)
    fn is_abs(_: &Lua, p: String) -> LuaResult<bool> {
        Ok(Path::new(&p).is_absolute())
    }
}

impl LuaModule for PathModule {
    const NAME: &'static str = "path";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("join", lua.create_function(Self::join)?)?;
        module.set("basename", lua.create_function(Self::basename)?)?;
        module.set("dirname", lua.create_function(Self::dirname)?)?;
        module.set("extname", lua.create_function(Self::extname)?)?;
        module.set("normalize", lua.create_function(Self::normalize)?)?;
        module.set("is_abs", lua.create_function(Self::is_abs)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::path::PathModule;
    use crate::module::testing;

    #[test]
    fn lexical_ops() {
        let lua = testing::lua_with::<PathModule>();
        lua.load(
            r#"
        local path = require('path')
        -- 涉及分隔符一律与 path.join 的结果比较, 不写死 '/'
        assert(path.basename(path.join('a', 'b')) == 'b')
        assert(path.dirname(path.join('a', 'b')) == 'a')
        assert(path.normalize('a/./b/../c') == path.join('a', 'c'))
        assert(path.normalize('a/../../b') == path.join('..', 'b'))
        assert(path.normalize('a/..') == '.')
        assert(path.basename('/x/y.tar.gz') == 'y.tar.gz')
        assert(path.extname('/x/y.tar.gz') == 'gz')
        assert(path.extname('/x/y') == nil)
        assert(path.basename('..') == nil)
        assert(path.dirname('x/y') == 'x')
        if package.config:sub(1, 1) == '/' then
            assert(path.is_abs('/x') and not path.is_abs('x/y'))
        end
        "#,
        )
        .exec()
        .unwrap();
    }
}
