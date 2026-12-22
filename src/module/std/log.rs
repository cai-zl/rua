use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};

use chrono::Local;
use colored::{ColoredString, Colorize};
use mlua::prelude::*;

use crate::module::LuaModule;

pub struct LogModule;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Lua 函数名 (级别的小写拼写) 与级别的对应
const LEVELS: [(&str, Level); 5] = [
    ("trace", Level::Trace),
    ("debug", Level::Debug),
    ("info", Level::Info),
    ("warn", Level::Warn),
    ("error", Level::Error),
];

/// 进程级默认级别 (logger 未单独设置时沿用), 初始 trace 即全部输出
static LEVEL: AtomicU8 = AtomicU8::new(0);
/// 文件 sink, 未设置时为 None
static FILE: Mutex<Option<File>> = Mutex::new(None);

/// 默认时间格式 (chrono strftime), 与 time.now() 一致
const DEFAULT_TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
/// 自定义时间格式, None 即默认
static TIME_FORMAT: RwLock<Option<String>> = RwLock::new(None);

impl Level {
    fn parse(s: &str) -> Option<Level> {
        LEVELS
            .iter()
            .find(|(name, _)| *name == s)
            .map(|(_, level)| *level)
    }

    fn current() -> Level {
        LEVELS[usize::from(LEVEL.load(Ordering::Relaxed))].1
    }

    fn name(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }

    /// 级别的小写拼写 (Lua 侧拼写, 见 LEVELS)
    fn key(self) -> &'static str {
        // 与 LEVELS 的拼写一一对应 (Lua 函数名)
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    fn color(self) -> ColoredString {
        match self {
            Self::Trace => "TRACE".purple(),
            Self::Debug => "DEBUG".blue(),
            Self::Info => "INFO".green(),
            Self::Warn => "WARN".yellow(),
            Self::Error => "ERROR".red(),
        }
    }
}

/// 级别名只接受小写精确拼写
fn parse_level(s: &str) -> LuaResult<Level> {
    Level::parse(s).ok_or_else(|| {
        LuaError::RuntimeError(format!(
            "unknown log level `{s}`, expected trace, debug, info, warn, error"
        ))
    })
}

/// table 走 serde.to_json 同一序列化 (循环引用 / 含 function 等报错时退回 tostring), 其余按 tostring 规则
fn value_text(v: &LuaValue) -> String {
    if matches!(v, LuaValue::Table(_))
        && let Ok(json) = serde_json::to_string(v)
    {
        return json;
    }
    v.to_string().unwrap_or_else(|e| e.to_string())
}

/// 文件写失败: 打印一次后关闭 sink, 避免磁盘满时每行刷屏
fn write_file(line: &str) {
    let mut slot = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(file) = slot.as_mut() else { return };
    if let Err(e) = file.write_all(line.as_bytes()) {
        println!("log error: write log file failed: {e}");
        *slot = None;
    }
}

/// 命名 logger: 行内带 [name] 前缀, 可单独设级别
pub struct Logger {
    name: String,
    /// None: 跟随全局级别
    level: Option<Level>,
}

impl LogModule {
    /// 过滤 → 拼接参数 → 写 stdout (彩色) 与文件 (无颜色); threshold 为 logger 的单独级别
    fn emit(level: Level, scope: Option<&str>, threshold: Option<Level>, args: LuaMultiValue) {
        if level < threshold.unwrap_or_else(Level::current) {
            return;
        }
        let msg = args.iter().map(value_text).collect::<Vec<_>>().join(" ");
        let fmt = TIME_FORMAT.read().unwrap_or_else(PoisonError::into_inner);
        // chrono 每次调用读取本地时区, 多线程进程下可靠; time 库在 Linux 多线程会失败并静默退回 UTC
        let ts = Local::now().format(fmt.as_deref().unwrap_or(DEFAULT_TIME_FORMAT));
        let scope = scope.map(|s| format!(" [{s}]")).unwrap_or_default();
        println!("[{ts} {}]{scope} {msg}", level.color());
        write_file(&format!("[{ts} {}]{scope} {msg}\n", level.name()));
    }

    fn set_level(_lua: &Lua, level: String) -> LuaResult<()> {
        LEVEL.store(parse_level(&level)? as u8, Ordering::Relaxed);
        Ok(())
    }

    fn get_level(_lua: &Lua, _: ()) -> LuaResult<&'static str> {
        Ok(Level::current().key())
    }

    /// Some(fmt): chrono strftime 格式, 非法格式符在设置时报错; None: 恢复默认 %Y-%m-%d %H:%M:%S
    fn set_time_format(_lua: &Lua, fmt: Option<String>) -> LuaResult<()> {
        let fmt = match fmt {
            Some(fmt) => {
                if chrono::format::StrftimeItems::new(&fmt)
                    .any(|item| matches!(item, chrono::format::Item::Error))
                {
                    return Err(LuaError::RuntimeError(format!(
                        "invalid time format `{fmt}`"
                    )));
                }
                Some(fmt)
            }
            None => None,
        };
        *TIME_FORMAT.write().unwrap_or_else(PoisonError::into_inner) = fmt;
        Ok(())
    }

    /// Some(path): 打开(不存在则创建)并追加, 替换已有文件, 失败时保留原 sink; None: 关闭文件输出
    fn set_file(_lua: &Lua, path: Option<String>) -> LuaResult<()> {
        let file = match path {
            Some(path) => Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|e| {
                        LuaError::RuntimeError(format!("open log file `{path}` failed: {e}"))
                    })?,
            ),
            None => None,
        };
        *FILE.lock().unwrap_or_else(PoisonError::into_inner) = file;
        Ok(())
    }

    #[allow(
        clippy::new_ret_no_self,
        reason = "Lua-facing constructor: the Self value is wrapped in LuaResult and registered via create_function"
    )]
    fn new(_lua: &Lua, name: String) -> LuaResult<Logger> {
        Ok(Logger { name, level: None })
    }

    /// nil 恢复跟随全局级别
    fn logger_set_level(_lua: &Lua, this: &mut Logger, level: Option<String>) -> LuaResult<()> {
        this.level = match level {
            Some(level) => Some(parse_level(&level)?),
            None => None,
        };
        Ok(())
    }
}

impl LuaUserData for Logger {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        for (name, level) in LEVELS {
            methods.add_method(name, move |_lua, this: &Logger, args: LuaMultiValue| {
                LogModule::emit(level, Some(&this.name), this.level, args);
                Ok(())
            });
        }
        methods.add_method_mut("set_level", LogModule::logger_set_level);
    }
}

impl LuaModule for LogModule {
    const NAME: &'static str = "log";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Logger>(|_| {})?;
        let module = lua.create_table()?;
        for (name, level) in LEVELS {
            module.set(
                name,
                lua.create_function(move |_lua, args: LuaMultiValue| {
                    Self::emit(level, None, None, args);
                    Ok(())
                })?,
            )?;
        }
        module.set("set_level", lua.create_function(Self::set_level)?)?;
        module.set("get_level", lua.create_function(Self::get_level)?)?;
        module.set("set_file", lua.create_function(Self::set_file)?)?;
        module.set(
            "set_time_format",
            lua.create_function(Self::set_time_format)?,
        )?;
        module.set("new", lua.create_function(Self::new)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod log_test {
    use crate::module::std::log::LogModule;
    use crate::module::testing;

    /// 级别 / 时间格式 / 文件 sink 是进程级 static, 只保留这一个测试串行覆盖全部行为; 断言读文件内容 (与 stdout 同一行, 无颜色)
    #[test]
    fn levels_format_file_and_logger() {
        let path = std::env::temp_dir().join(format!("rua-log-{}.log", uuid::Uuid::new_v4()));
        let missing = std::env::temp_dir()
            .join(format!("rua-log-missing-{}", uuid::Uuid::new_v4()))
            .join("run.log");
        let lua = testing::lua_with::<LogModule>();
        lua.globals()
            .set("path", path.to_string_lossy().to_string())
            .unwrap();
        lua.globals()
            .set("missing", missing.to_string_lossy().to_string())
            .unwrap();
        lua.load(
            r#"
            local log = require('log')
            log.set_file(path)
            log.info('info'); log.debug('debug'); log.warn('warn'); log.error('error')
            log.info('user', 1, true, nil, { name = 'x' })
            local t = {}; t.self = t
            log.info('cycle', t)
            log.set_time_format('T')
            local ok, err = pcall(log.set_time_format, '%Q')
            assert(not ok and tostring(err):find('invalid time format `%Q`', 1, true))
            assert(log.get_level() == 'trace')
            log.trace('trace-visible')
            log.set_level('warn')
            assert(log.get_level() == 'warn')
            log.info('FILTERED'); log.trace('FILTERED')
            log.error('kept')
            local http = log.new('http')
            http:info('FILTERED')
            http:set_level('trace')
            http:trace('logger-trace')
            http:set_level(nil)
            http:info('FILTERED')
            local ok, err = pcall(log.set_level, 'nope')
            assert(not ok and tostring(err):find('unknown log level `nope`', 1, true))
            assert(not pcall(log.set_file, missing))
            log.error('after-failed-set')
            log.set_time_format(nil)
            log.error('after-format-reset')
            log.set_file(nil)
            log.set_level('trace')
        "#,
        )
        .exec()
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            !text.contains('\x1b') && !text.contains("FILTERED"),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 11, "{text}");
        // 默认时间格式 yyyy-MM-dd HH:mm:ss (首尾行), 自定义 'T' 对中间行生效, 非法格式不改变已生效格式
        let default_ts = |l: &str| {
            let ts = l.split_once("] ").unwrap().0.strip_prefix('[').unwrap();
            let ts = ts.rsplit_once(' ').unwrap().0;
            assert!(
                chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S").is_ok(),
                "{l}"
            );
        };
        lines[0..6].iter().for_each(|l| default_ts(l));
        default_ts(lines[10]);
        assert!(lines[6..10].iter().all(|l| l.starts_with("[T ")), "{text}");
        let tails: Vec<String> = lines
            .iter()
            .map(|l| l.split_once("] ").unwrap().1.to_string())
            .collect();
        assert_eq!(tails[0..4].join(","), "info,debug,warn,error");
        assert_eq!(tails[4], "user 1 true nil {\"name\":\"x\"}");
        assert!(tails[5].starts_with("cycle table: "), "{:?}", tails[5]);
        assert_eq!(tails[6], "trace-visible");
        assert_eq!(tails[7], "kept");
        assert_eq!(tails[8], "[http] logger-trace");
        assert_eq!(tails[9], "after-failed-set");
        assert_eq!(tails[10], "after-format-reset");
    }
}
