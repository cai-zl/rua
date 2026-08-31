local file = require("file")

file.write_string("foo.txt", "foo")

print("foo.txt content: " .. file.read_string("foo.txt"))

-- 存在才删除
if file.exists("foo.txt") then
    if file.is_file("foo.txt") then
        file.remove_file("foo.txt")
    end
end

if not file.exists("bar") then
    file.create_dir("bar")
end

file.write_string("bar/bar.txt", "bar")

print("bar/bar.txt content: " .. file.read_string("bar/bar.txt"))
-- 只能删除空文件夹
-- file.remove_dir("bar")
-- 删除整个文件夹
if file.exists("bar") then
    file.remove_dir_all("bar")
end

if not file.exists("bar/foo/d") then
    if file.is_dir("bar/foo/d") then
        file.remove_dir_all("bar/foo/d")
    end
end

file.create_dir_all("bar/foo/d")
file.remove_dir_all("bar")

-- 读取tar.gz文件
local gz = file.read_tar_gz("examples/foo/foo.tar.gz1")
-- size = 2
print("gz size: " .. gz:size())
local gz_files = gz:files()
-- foo.txt
-- bar.txt
for i, f in ipairs(gz_files) do
    print("gz file: " .. f .. " content: " .. gz:read_string(f))
    local new_file = "gz_" .. f
    gz:save(f, "gz_" .. f)
    if file.exists(new_file) then
        file.remove_file(new_file)
    end
end

-- 读取zip文件, 将 read_tar_gz 改为 read_zip, 剩下的和gz一样使用
-- local zip = file.read_zip("")
-- 追加写入
file.append_string("foo.txt", "foo")
-- 列出目录内容
for i, name in ipairs(file.read_dir(".")) do
    print(name)
end
-- 复制/重命名
file.copy("foo.txt", "foo2.txt")
file.rename("foo2.txt", "foo3.txt")
file.remove_file("foo.txt")
file.remove_file("foo3.txt")
-- tar.gz/zip整体解压到目录
-- local gz = file.read_tar_gz("a.tar.gz")
-- gz:extract("./out")
