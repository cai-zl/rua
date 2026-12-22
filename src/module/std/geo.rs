use geo::{Bearing, Destination, Distance, Geodesic, Point};
use mlua::prelude::*;

use crate::module::LuaModule;

pub struct GeoModule;

impl GeoModule {
    fn point(_lua: &Lua, (x, y): (f64, f64)) -> LuaResult<PointUserData> {
        Ok(PointUserData { x, y })
    }

    fn distance(
        _lua: &Lua,
        (origin, destination): (PointUserData, PointUserData),
    ) -> LuaResult<f64> {
        Ok(Geodesic.distance(Point::from(origin), Point::from(destination)))
    }

    fn bearing(
        _lua: &Lua,
        (origin, destination): (PointUserData, PointUserData),
    ) -> LuaResult<f64> {
        Ok(Geodesic.bearing(Point::from(origin), Point::from(destination)))
    }

    fn destination(
        _lua: &Lua,
        (origin, bearing, distance): (PointUserData, f64, f64),
    ) -> LuaResult<PointUserData> {
        let destination = Geodesic.destination(Point::from(origin), bearing, distance);
        Ok(PointUserData::from(destination))
    }
}

#[derive(Debug)]
pub struct PointUserData {
    x: f64,
    y: f64,
}

impl LuaUserData for PointUserData {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("x", |_lua, this| Ok(this.x));
        fields.add_field_method_set("x", |_lua, this, x: f64| {
            this.x = x;
            Ok(())
        });

        fields.add_field_method_get("y", |_lua, this| Ok(this.y));
        fields.add_field_method_set("y", |_lua, this, y: f64| {
            this.y = y;
            Ok(())
        });
    }
}

impl From<PointUserData> for Point {
    fn from(value: PointUserData) -> Self {
        Point::new(value.x, value.y)
    }
}

impl From<Point> for PointUserData {
    fn from(value: Point) -> Self {
        PointUserData {
            x: value.x(),
            y: value.y(),
        }
    }
}

impl FromLua for PointUserData {
    fn from_lua(value: LuaValue, _lua: &Lua) -> LuaResult<Self> {
        if let LuaValue::UserData(d) = value {
            let this = d.borrow::<Self>()?;
            return Ok(PointUserData {
                x: this.x,
                y: this.y,
            });
        }
        Err(LuaError::RuntimeError(
            "convert to PointUserData error".to_string(),
        ))
    }
}

impl LuaModule for GeoModule {
    const NAME: &'static str = "geo";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<PointUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set("point", lua.create_function(Self::point)?)?;
        module.set("distance", lua.create_function(Self::distance)?)?;
        module.set("bearing", lua.create_function(Self::bearing)?)?;
        module.set("destination", lua.create_function(Self::destination)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
