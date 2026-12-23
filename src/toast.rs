//! 带标签的 WinRT Toast 通知（同 tag 新通知顶掉旧通知）
//!
//! 复用 v1.0.21 验证过的 PowerShell 方案：PS 5.1 加载 WinRT 必须用
//! `ContentType = WindowsRuntime`。AUMID 经注册表注册（免快捷方式）。

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use crate::logger::log;

const TOAST_AUMID: &str = "Orrick.BatteryMonitor";

pub fn toast_notify(tag: &str, title: &str, msg: &str) {
    log(&format!("[提醒] {} — {}", title, msg));

    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let title = esc(title);
    let msg = esc(msg);

    let script = format!(
        "$ErrorActionPreference='Stop'\n\
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]\n\
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]\n\
$x = New-Object Windows.Data.Xml.Dom.XmlDocument\n\
$x.LoadXml(\"<toast><visual><binding template='ToastText02'><text id='1'>{}</text><text id='2'>{}</text></binding></visual></toast>\")\n\
$t = New-Object Windows.UI.Notifications.ToastNotification $x\n\
$t.Tag = '{}'\n\
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{}').Show($t)\n",
        title, msg, tag, TOAST_AUMID
    );

    // UTF-16LE base64 编码（PowerShell -EncodedCommand 需要）
    let encoded = base64_encode_utf16le(&script);

    let result = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();

    if let Err(e) = result {
        log(&format!("[提醒] toast 发送失败: {}", e));
    }
}

fn base64_encode_utf16le(s: &str) -> String {
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    // 简单 base64 编码
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | (b[2] as u32);
        out.push(TABLE[(n >> 18) as usize & 0x3f] as char);
        out.push(TABLE[(n >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// 注册 AUMID（启动时调用一次，幂等）
pub fn register_aumid() {
    let result = Command::new("reg")
        .args([
            "add",
            &format!("HKCU\\Software\\Classes\\AppUserModelId\\{}", TOAST_AUMID),
            "/v",
            "DisplayName",
            "/t",
            "REG_SZ",
            "/d",
            "BatteryMonitor",
            "/f",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
    if result.is_err() {
        // 注册失败不影响主流程
    }
}
