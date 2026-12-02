local geo = require("geo")

-- 创建点
local x = geo.point(3, 5)
print(x["x"])
print(x["y"])
local y = geo.point(5, 3)
-- 两点的距离
local d = geo.distance(x, y)
print(d)
-- y点所在x点的方向
local b = geo.bearing(x, y)
print(b)
-- 起点x, 方向b, 距离d
local n = geo.destination(x, b, d)
-- 得到目的地n
print(n["x"])
print(n["y"])
