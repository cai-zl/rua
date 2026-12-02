local zip = require("zip")

-- 读取zip文件: 句柄 API 与 tar.gz 一致 (len/files/read_string/save/extract)
local z = zip.read("examples/archive/foo/foo.zip")
print("zip len: " .. z:len())
for i, f in ipairs(z:files()) do
    print("zip file: " .. f .. " content: " .. z:read_string(f))
    z:save(f, "zip_" .. f)
    os.remove("zip_" .. f)
end

-- zip 整体解压到目录
-- z:extract("./out")
