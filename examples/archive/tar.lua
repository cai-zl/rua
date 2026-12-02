local tar = require("tar")

-- 读取tar.gz文件 (zip 用 zip.lua, 句柄 API 一致: len/files/read_string/save/extract)
local gz = tar.read_gz("examples/archive/foo/foo.tar.gz1")
-- len = 条目个数
print("gz len: " .. gz:len())
local gz_files = gz:files()
for i, f in ipairs(gz_files) do
    print("gz file: " .. f .. " content: " .. gz:read_string(f))
    -- 单文件提取
    gz:save(f, "gz_" .. f)
    os.remove("gz_" .. f)
end

-- tar.gz 整体解压到目录
-- gz:extract("./out")
