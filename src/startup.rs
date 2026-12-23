//! 开机自启（HKCU Run 键）+ 主题检测

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::logger::log;

const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "BatteryMonitor";

pub static AUTO_START_ON: AtomicBool = AtomicBool::new(false);

pub fn read_auto_start() -> String {
    let out = Command::new("reg")
        .args(["query", RUN_KEY, "/v", RUN_VALUE])
        .creation_flags(0x0800_0000)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            if let Some(line) = s.lines().find(|l| l.contains("REG_SZ")) {
                if let Some(idx) = line.find("REG_SZ") {
                    return line[idx + 6..].trim().to_string();
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

pub fn refresh_auto_start(exe_path: &str) -> bool {
    let want = format!("\"{}\" --no-open", exe_path);
    let cur = read_auto_start();
    if !cur.is_empty() && cur != want {
        // 程序被移动/换版本后自愈
        let _ = Command::new("reg")
            .args(["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &want, "/f"])
            .creation_flags(0x0800_0000)
            .status();
        log("[自启] 已更新启动命令");
    }
    let on = !read_auto_start().is_empty();
    AUTO_START_ON.store(on, Ordering::SeqCst);
    on
}

pub fn set_startup(on: bool, exe_path: &str) -> bool {
    let cmd = format!("\"{}\" --no-open", exe_path);
    let result = if on {
        Command::new("reg")
            .args(["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &cmd, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    } else {
        Command::new("reg")
            .args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    };
    let ok = result.map(|s| s.success()).unwrap_or(false);
    let on_now = !read_auto_start().is_empty();
    AUTO_START_ON.store(on_now, Ordering::SeqCst);
    log(&format!("[自启] {}", if on { "已开启" } else { "已关闭" }));
    ok
}

/// 检测任务栏明暗主题（AppsUseLightTheme）
pub fn detect_dark_theme() -> bool {
    let out = Command::new("reg")
        .args([
            "query",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(0x0800_0000)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            if let Some(line) = s.lines().find(|l| l.contains("0x")) {
                if let Some(idx) = line.find("0x") {
                    let hex = &line[idx + 2..];
                    let val = u32::from_str_radix(hex.trim(), 16).unwrap_or(1);
                    return val == 0;
                }
            }
            false
        }
        _ => false,
    }
}
