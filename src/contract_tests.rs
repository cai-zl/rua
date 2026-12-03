use mlua::prelude::*;

use crate::module;

/// examples/ 是模块 API 的唯一参考文档 (按 feature 分目录: std/ rt/ archive/ http/ socket/ mq/ db/ cache/ ws/,
/// feature-less 的 project.lua 留在顶层):
/// 保证每个示例语法可编译, 且 require 的模块都真实存在 (只编译不执行, 示例有真实副作用)。
/// 只扫 examples/<dir>/*.lua 一层: 更深的子目录不是模块示例 (http/handlers 是路由表, rt/ext 是脚本片段, archive/foo 是夹具)
#[test]
fn examples_compile_and_require_known_modules() -> anyhow::Result<()> {
    let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
    module::register_module(lua)?;
    let mut count = 0;
    for entry in std::fs::read_dir("examples")? {
        let path = entry?.path();
        if path.is_dir() {
            // feature 分组目录: 只扫一层 *.lua (更深的是 http/handlers 路由表 / rt/ext 脚本片段 / archive/foo 夹具)
            for entry in std::fs::read_dir(&path)? {
                compile_example(lua, entry?.path(), &mut count)?;
            }
        } else {
            // 顶层 feature-less 示例 (project.lua)
            compile_example(lua, path, &mut count)?;
        }
    }
    // 每个模块示例都在 (防止目录调整时静默丢文件); 36 个模块示例 + project.lua + context_script.lua
    assert!(count >= 38, "expected >= 38 examples, found {count}");
    Ok(())
}

/// 编译单个示例并检查其 require 的模块真实存在
fn compile_example(lua: &Lua, path: std::path::PathBuf, count: &mut usize) -> anyhow::Result<()> {
    if path.extension().and_then(|e| e.to_str()) != Some("lua") {
        return Ok(());
    }
    *count += 1;
    let src = std::fs::read_to_string(&path)?;
    lua.load(path.clone()).into_function()?;
    // 示例可通过 ext.register / ext.load 注册非内置模块后再 require
    let mut known = first_string_args(&src, "ext.register");
    known.extend(first_string_args(&src, "ext.load"));
    let requires = first_string_args(&src, "require");
    // 裁剪构建: 示例依赖的内置模块未编译进本次构建时跳过 (名字在 ALL 里但不在 BUILTIN 里)
    if requires
        .iter()
        .any(|n| module::ALL.contains(&n.as_str()) && !module::is_builtin(n))
    {
        return Ok(());
    }
    for name in requires {
        assert!(
            module::is_builtin(&name) || known.contains(&name),
            "{} requires unknown module `{}`",
            path.display(),
            name
        );
    }
    Ok(())
}

/// 极简 call'x' / call("x") 首个字符串参数提取
fn first_string_args(src: &str, call: &str) -> Vec<String> {
    let mut names = vec![];
    let bytes = src.as_bytes();
    let mut i = 0;
    while let Some(pos) = src[i..].find(call) {
        let mut j = i + pos + call.len();
        while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'(') {
            j += 1;
        }
        if j < bytes.len() && (bytes[j] == b'\'' || bytes[j] == b'"') {
            let start = j + 1;
            if let Some(end) = src[start..].find(bytes[j] as char) {
                names.push(src[start..start + end].to_string());
                i = start + end;
                continue;
            }
        }
        i += pos + call.len();
    }
    names
}
