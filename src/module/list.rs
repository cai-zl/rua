use mlua::prelude::*;

use crate::module::LuaModule;

/// 为Lua提供数组
pub struct ListModule {
    inner: Vec<LuaValue>,
}

impl ListModule {
    fn call(_lua: &Lua, _: ()) -> LuaResult<Self> {
        Ok(ListModule { inner: Vec::new() })
    }

    fn push(_lua: &Lua, this: &mut ListModule, value: LuaValue) -> LuaResult<()> {
        this.inner.push(value);
        Ok(())
    }

    fn pop(_lua: &Lua, this: &mut ListModule, _: ()) -> LuaResult<Option<LuaValue>> {
        Ok(this.inner.pop())
    }

    fn len(_lua: &Lua, this: &ListModule, _: ()) -> LuaResult<usize> {
        Ok(this.inner.len())
    }

    /// 1-based index, consistent with Lua conventions.
    fn get(_lua: &Lua, this: &ListModule, index: usize) -> LuaResult<Option<LuaValue>> {
        Ok(index
            .checked_sub(1)
            .and_then(|i| this.inner.get(i))
            .cloned())
    }

    fn set(_lua: &Lua, this: &mut ListModule, (index, value): (usize, LuaValue)) -> LuaResult<()> {
        let Some(i) = index.checked_sub(1) else {
            return Err(LuaError::RuntimeError("index starts at 1".to_string()));
        };
        if i >= this.inner.len() {
            return Err(LuaError::RuntimeError(format!(
                "index {index} out of range, len is {}",
                this.inner.len()
            )));
        }
        this.inner[i] = value;
        Ok(())
    }

    fn insert(
        _lua: &Lua,
        this: &mut ListModule,
        (index, value): (usize, LuaValue),
    ) -> LuaResult<()> {
        let Some(i) = index.checked_sub(1) else {
            return Err(LuaError::RuntimeError("index starts at 1".to_string()));
        };
        if i > this.inner.len() {
            return Err(LuaError::RuntimeError(format!(
                "index {index} out of range, len is {}",
                this.inner.len()
            )));
        }
        this.inner.insert(i, value);
        Ok(())
    }

    fn remove(_lua: &Lua, this: &mut ListModule, index: usize) -> LuaResult<Option<LuaValue>> {
        let Some(i) = index.checked_sub(1) else {
            return Err(LuaError::RuntimeError("index starts at 1".to_string()));
        };
        if i >= this.inner.len() {
            return Ok(None);
        }
        Ok(Some(this.inner.remove(i)))
    }

    fn clear(_lua: &Lua, this: &mut ListModule, _: ()) -> LuaResult<()> {
        this.inner.clear();
        Ok(())
    }

    fn to_table(lua: &Lua, this: &ListModule, _: ()) -> LuaResult<LuaTable> {
        let result = lua.create_table()?;
        for (i, v) in this.inner.iter().enumerate() {
            result.set(i + 1, v.clone())?;
        }
        Ok(result)
    }
}

impl LuaUserData for ListModule {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("push", Self::push);
        methods.add_method_mut("pop", Self::pop);
        methods.add_method("len", Self::len);
        methods.add_method("get", Self::get);
        methods.add_method_mut("set", Self::set);
        methods.add_method_mut("insert", Self::insert);
        methods.add_method_mut("remove", Self::remove);
        methods.add_method_mut("clear", Self::clear);
        methods.add_method("to_table", Self::to_table);
        methods.add_meta_function(LuaMetaMethod::Call, Self::call);
    }
}

impl LuaModule for ListModule {
    const NAME: &'static str = "list";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Self>(|_| {})?;
        let module = lua.create_table()?;
        module.set("new", lua.create_function(Self::call)?)?;
        lua.register_module("list", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod list_test {
    use mlua::Lua;

    use crate::module::{LuaModule, list::ListModule};

    #[test]
    fn test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        ListModule::registry(lua).unwrap();
        lua.load(
            r#"
            local list = require('list')
            local vec = list.new()
            vec:push({'name', 'lisi'})
            vec:push({'name','zhangsan'})
            vec:push(42)
            assert(vec:len() == 3)
            assert(vec:get(1)[1] == 'name')
            assert(vec:get(2)[2] == 'zhangsan')
            assert(vec:get(3) == 42)
            assert(vec:get(0) == nil)
            vec:insert(2, 'x')
            assert(vec:len() == 4)
            assert(vec:get(2) == 'x')
            vec:set(2, 'y')
            assert(vec:get(2) == 'y')
            assert(vec:remove(2) == 'y')
            assert(vec:len() == 3)
            assert(vec:remove(9) == nil)
            local t = vec:to_table()
            assert(#t == 3)
            assert(vec:pop() == 42)
            vec:clear()
            assert(vec:len() == 0)
        "#,
        )
        .exec()
        .unwrap();
    }
}
