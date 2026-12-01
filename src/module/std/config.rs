use std::sync::{Arc, Mutex, PoisonError};

use config::{Config, File, FileFormat};
use mlua::prelude::*;

use crate::module::LuaModule;

/// 当前配置 (config.load 替换, config.get 读取)
type State = Arc<Mutex<Option<LuaTable>>>;

pub struct ConfigModule;

impl ConfigModule {
    /// 格式名 (toml / yaml / ini / json) → FileFormat; 调用方先转小写, 不认识返回 None
    fn format_from_name(name: &str) -> Option<FileFormat> {
        match name {
            "toml" => Some(FileFormat::Toml),
            "yaml" => Some(FileFormat::Yaml),
            "ini" => Some(FileFormat::Ini),
            "json" => Some(FileFormat::Json),
            _ => None,
        }
    }

    /// 按扩展名识别格式 (yml 视作 yaml), 识别不出返回 None
    fn infer_format(path: &str) -> Option<FileFormat> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        match ext.as_str() {
            "yml" => Some(FileFormat::Yaml),
            _ => Self::format_from_name(&ext),
        }
    }

    /// text 按格式解析为 table (config-rs; 语法错误或根不是 table 统一报 cannot parse config)
    fn parse(lua: &Lua, text: &str, format: FileFormat, path: &str) -> LuaResult<LuaTable> {
        let value: serde_json::Value = Config::builder()
            .add_source(File::from_str(text, format))
            .build()
            .and_then(|c| c.try_deserialize())
            .map_err(|e| LuaError::RuntimeError(format!("cannot parse config `{path}`: {e}")))?;
        // 值映射同 serde.from_json: JSON null → serde.null (lightuserdata), TOML datetime → 字符串
        match lua.to_value(&value) {
            // config-rs 的根恒为 map, 非 table 分支兜底
            Ok(LuaValue::Table(t)) => Ok(t),
            _ => Err(LuaError::RuntimeError(format!(
                "cannot parse config `{path}`: root is not a table"
            ))),
        }
    }

    /// 读文件并解析 (格式按扩展名, 或显式 format), 记为当前配置并返回
    async fn load(
        lua: Lua,
        state: State,
        (path, format): (String, Option<String>),
    ) -> LuaResult<LuaTable> {
        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| LuaError::RuntimeError(format!("cannot read config `{path}`: {e}")))?;
        let format = match format.map(|f| f.to_ascii_lowercase()) {
            Some(f) => Self::format_from_name(&f).ok_or_else(|| {
                LuaError::RuntimeError(format!(
                    "unknown config format `{f}`; expected toml | yaml | ini | json"
                ))
            })?,
            None => Self::infer_format(&path).ok_or_else(|| {
                LuaError::RuntimeError(format!(
                    "cannot infer config format from `{path}`; pass format: toml | yaml | ini | json"
                ))
            })?,
        };
        let table = Self::parse(&lua, &text, format, &path)?;
        *state.lock().unwrap_or_else(PoisonError::into_inner) = Some(table.clone());
        Ok(table)
    }

    /// 点分路径取值; 路径中断或缺键返回 default (无则 nil)
    fn get(
        _lua: &Lua,
        state: &State,
        (key, default): (String, Option<LuaValue>),
    ) -> LuaResult<LuaValue> {
        // 先 clone 出 table 再释放锁, 后续取值不持锁
        let current = state.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut cur = LuaValue::Table(current.ok_or_else(|| {
            LuaError::RuntimeError("no config loaded; call config.load(path) first".to_string())
        })?);
        for part in key.split('.') {
            let LuaValue::Table(t) = cur else {
                return Ok(default.unwrap_or(LuaValue::Nil));
            };
            cur = t.get(part)?;
        }
        Ok(if cur.is_nil() {
            default.unwrap_or(LuaValue::Nil)
        } else {
            cur
        })
    }
}

impl LuaModule for ConfigModule {
    const NAME: &'static str = "config";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let state: State = Arc::new(Mutex::new(None));
        let module = lua.create_table()?;
        // 状态用 Arc 克隆进闭包 (同 ext.rs 的 Registry); Lua 按值传入 future (同 file.rs 的 async 关联函数)
        let s = state.clone();
        module.set(
            "load",
            lua.create_async_function(move |lua: Lua, args: (String, Option<String>)| {
                let s = s.clone();
                async move { Self::load(lua, s, args).await }
            })?,
        )?;
        module.set(
            "get",
            lua.create_function(move |lua, args| Self::get(lua, &state, args))?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use crate::module::std::config::ConfigModule;
    use crate::module::testing;

    #[tokio::test]
    async fn load_formats_and_dotted_get() {
        let lua = testing::lua_with::<ConfigModule>();
        let dir = std::env::temp_dir().join(format!("rua-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let files = [
            (
                "a.toml",
                "name = 'tom'\nt = 1979-05-27T07:32:00Z\n[server]\nhost = 'localhost'\nport = 8080\n",
            ),
            ("a.yaml", "name: yaml\nserver:\n  port: 1\n"),
            (
                "a.json",
                r#"{"name": "json", "server": {"port": 2}, "n": null}"#,
            ),
            (
                "a.ini",
                "top = x\n; comment\n# another\n[server]\nhost = 'quoted host'\nport = 3\nwin = C:\\Windows\n",
            ),
            ("a.yml", "name: yml\n"),
            ("noext", "name = 'toml by format'\n"),
            ("bad.conf", "name = 'toml'\n"),
            ("bad.toml", "name = \n"),
            ("bad.ini", "= novalue\n"),
            ("arr.json", "[1, 2]\n"),
        ];
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let p = |n: &str| dir.join(n).to_string_lossy().to_string();
        for (k, v) in [
            ("TOML", p("a.toml")),
            ("YAML", p("a.yaml")),
            ("JSON", p("a.json")),
            ("INI", p("a.ini")),
            ("YML", p("a.yml")),
            ("NOEXT", p("noext")),
            ("CONF", p("bad.conf")),
            ("BADTOML", p("bad.toml")),
            ("BADINI", p("bad.ini")),
            ("ARR", p("arr.json")),
        ] {
            lua.globals().set(k, v).unwrap();
        }
        lua.load(
            r#"
            local config = require('config')
            local ok, err = pcall(config.get, 'a')
            assert(not ok and tostring(err):find('no config loaded', 1, true))
            local t = config.load(TOML)
            assert(t.name == 'tom' and config.get('server.port') == 8080 and config.get('server.host') == 'localhost')
            assert(type(config.get('t')) == 'string') -- TOML datetime → 字符串
            assert(config.get('nope') == nil and config.get('nope', 'd') == 'd' and config.get('server.nope', 7) == 7)
            assert(config.get('server.port.nope', 9) == 9) -- 路径中断回退 default
            assert(config.load(YAML).name == 'yaml' and config.get('name') == 'yaml' and config.get('server.port') == 1)
            config.load(JSON); assert(config.get('name') == 'json' and config.get('server.port') == 2)
            assert(type(config.get('n')) == 'userdata') -- JSON null → serde.null (lightuserdata)
            config.load(INI); assert(config.get('top') == 'x' and config.get('server.host') == 'quoted host' and config.get('server.port') == '3')
            assert(config.get('server.win') == 'C:Windows') -- INI: 成对引号去掉, 反斜杠为转义
            config.load(YML); assert(config.get('name') == 'yml')
            config.load(NOEXT, 'TOML'); assert(config.get('name') == 'toml by format') -- 显式格式不分大小写
            local ok, err = pcall(config.load, CONF)
            assert(not ok and tostring(err):find('cannot infer config format', 1, true))
            local ok, err = pcall(config.load, TOML, 'xml')
            assert(not ok and tostring(err):find('unknown config format `xml`', 1, true))
            local ok, err = pcall(config.load, BADTOML)
            assert(not ok and tostring(err):find('cannot parse config', 1, true))
            local ok, err = pcall(config.load, BADINI)
            assert(not ok and tostring(err):find('cannot parse config', 1, true) and tostring(err):find('missing key', 1, true))
            local ok, err = pcall(config.load, ARR)
            assert(not ok and tostring(err):find('expected a map', 1, true)) -- 根不是 table
            local ok, err = pcall(config.load, TOML .. '.missing')
            assert(not ok and tostring(err):find('cannot read config', 1, true))
            "#,
        )
        .exec_async()
        .await
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
