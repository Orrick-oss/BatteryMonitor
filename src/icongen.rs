//! 托盘图标：内嵌 battery.ico，启动时写到数据目录供托盘 LoadImage 使用

use std::sync::OnceLock;

static ICO_BYTES: &[u8] = include_bytes!("../assets/battery.ico");
static ICON_PATH: OnceLock<String> = OnceLock::new();

/// 返回托盘图标路径（首次调用时把内嵌 ico 写到 exe 同目录）
pub fn tray_icon_path() -> String {
    ICON_PATH
        .get_or_init(|| {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|p| p.to_path_buf()))
                .unwrap_or_default();
            let p = exe_dir.join("battery.ico");
            // 写入内嵌图标（若不存在或内容不同）
            let need_write = match std::fs::read(&p) {
                Ok(existing) => existing != ICO_BYTES,
                Err(_) => true,
            };
            if need_write {
                let _ = std::fs::write(&p, ICO_BYTES);
            }
            p.to_string_lossy().to_string()
        })
        .clone()
}
