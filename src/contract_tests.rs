use mlua::prelude::*;

use crate::module;

const KNOWN_MODULES: &[&str] = &[
    "archive", "cache", "mqtt", "mysql", "serde", "util", "log", "task", "list", "runtime", "ext",
    "str", "command", "geo", "file", "http",
];

/// examples/ 是模块 API 的唯一参考文档:
/// 保证每个示例语法可编译, 且 require 的模块都真实存在 (只编译不执行, 示例有真实副作用)
#[test]
fn examples_compile_and_require_known_modules() -> anyhow::Result<()> {
    let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
    module::register_module(lua)?;
    for entry in std::fs::read_dir("examples")? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lua") {
            continue;
        }
        let src = std::fs::read_to_string(&path)?;
        lua.load(path.clone()).into_function()?;
        for name in require_names(&src) {
            assert!(
                KNOWN_MODULES.contains(&name.as_str()),
                "{} requires unknown module `{}`",
                path.display(),
                name
            );
        }
    }
    Ok(())
}

/// 极简 require'x' / require("x") 提取
fn require_names(src: &str) -> Vec<String> {
    let mut names = vec![];
    let bytes = src.as_bytes();
    let mut i = 0;
    while let Some(pos) = src[i..].find("require") {
        let mut j = i + pos + "require".len();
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
        i += pos + "require".len();
    }
    names
}
