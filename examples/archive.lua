local archive = require("archive")

-- 读取tar.gz文件 (zip 用 read_zip, 其余 API 一致)
local gz = archive.read_tar_gz("examples/foo/foo.tar.gz1")
-- len = 条目个数
print("gz len: " .. gz:len())
local gz_files = gz:files()
for i, f in ipairs(gz_files) do
    print("gz file: " .. f .. " content: " .. gz:read_string(f))
    -- 单文件提取
    gz:save(f, "gz_" .. f)
    os.remove("gz_" .. f)
end

-- tar.gz/zip 整体解压到目录
-- gz:extract("./out")

-- 读取zip文件: API 与 tar.gz 一致 (len/files/read_string/save/extract)
local zip = archive.read_zip("examples/foo/foo.zip")
print("zip len: " .. zip:len())
for i, f in ipairs(zip:files()) do
    print("zip file: " .. f .. " content: " .. zip:read_string(f))
    zip:save(f, "zip_" .. f)
    os.remove("zip_" .. f)
end
