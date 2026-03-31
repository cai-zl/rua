use std::path::{self, Path};

/// 检查文件
pub fn check_file_path(path: &str) -> anyhow::Result<&Path> {
    let path = path::Path::new(path);
    if !path.exists() || !path.is_file() {
        return Err(anyhow::anyhow!("file path does not exist or is not a file"));
    }
    Ok(path)
}

/// 检查路径
pub fn check_path(path: &str) -> anyhow::Result<&Path> {
    let path = path::Path::new(path);
    if !path.exists() {
        return Err(anyhow::anyhow!("path does not exist"));
    }
    Ok(path)
}
