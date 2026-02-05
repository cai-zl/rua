use mlua::prelude::*;

use crate::module::StatelessModule;

/// 为Lua提供数组
pub struct VectorModule {
    inner: Vec<LuaTable>,
}

impl VectorModule {
    fn call(_lua: &Lua, _: ()) -> LuaResult<Self> {
        Ok(VectorModule { inner: Vec::new() })
    }

    fn push(_lua: &Lua, this: &mut VectorModule, value: LuaTable) -> LuaResult<()> {
        this.inner.push(value);
        Ok(())
    }

    fn pop(_lua: &Lua, this: &mut VectorModule, _: ()) -> LuaResult<Option<LuaTable>> {
        Ok(this.inner.pop())
    }

    fn len(_lua: &Lua, this: &VectorModule, _: ()) -> LuaResult<usize> {
        Ok(this.inner.len())
    }

    fn get(_lua: &Lua, this: &VectorModule, index: usize) -> LuaResult<Option<LuaTable>> {
        if let Some(value) = this.inner.get(index) {
            return Ok(Some(value.to_owned()));
        }
        return Ok(None);
    }
}

impl LuaUserData for VectorModule {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("push", Self::push);
        methods.add_method_mut("pop", Self::pop);
        methods.add_method("len", Self::len);
        methods.add_method("get", Self::get);
        methods.add_meta_function(LuaMetaMethod::Call, Self::call);
    }
}

impl StatelessModule for VectorModule {
    fn registry(lua: &Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Self>(|_| {})?;
        let module = lua.create_table()?;
        module.set("new", lua.create_function(Self::call)?)?;
        lua.register_module("vector", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod vertor_test {
    use mlua::Lua;

    use crate::module::{StatelessModule, vector::VectorModule};

    #[test]
    fn test() {
        let lua = Lua::new();
        VectorModule::registry(&lua).unwrap();
        lua.load(
            r#"
            local vector = require('vector')
            local vec = vector.new()
            vec:push({'name', 'lisi'})
            vec:push({'name','zhangsan'})
            print(vec:len())
            print(vec:get(1)[1])
            print(vec:len())
        "#,
        )
        .exec()
        .unwrap();
    }
}
