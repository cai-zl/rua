use std::path::{self, Path};

/// 检查文件
pub fn check_file_path(path: &str) -> anyhow::Result<&Path> {
    let path = path::Path::new(path);
    if !path.exists() || !path.is_file() {
        return Err(anyhow::anyhow!("文件路径不存在或不是文件"));
    }
    Ok(path)
}

/// 检查路径
pub fn check_path(path: &str) -> anyhow::Result<&Path> {
    let path = path::Path::new(path);
    if !path.exists() {
        return Err(anyhow::anyhow!("路径不存在!"));
    }
    Ok(path)
}
