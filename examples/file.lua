local file = require("file")

file.write_string("foo.txt", "foo")
-- 二进制读取, 返回字节串
print(file.read_bytes("foo.txt"))

-- 二进制写入 (字节串)
file.write_bytes("foo.bin", "raw")
print(file.read_bytes("foo.bin"))  -- raw
file.remove_file("foo.bin")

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
-- 元信息: size / is_file / is_dir / modified_ms (路径不存在报错)
local m = file.metadata("bar/bar.txt")
print("size:", m.size, "is_file:", m.is_file, "modified_ms:", m.modified_ms)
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

-- tar.gz / zip 读取解包见 tar.lua / zip.lua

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
