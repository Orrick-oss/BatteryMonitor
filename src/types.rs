//! 共享数据类型定义

use serde::{Deserialize, Serialize};

/// 设备类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headset,
}

impl Default for DeviceKind {
    fn default() -> Self {
        DeviceKind::Mouse
    }
}

impl DeviceKind {
    pub fn label(&self) -> &'static str {
        match self {
            DeviceKind::Mouse => "鼠标",
            DeviceKind::Keyboard => "键盘",
            DeviceKind::Headset => "耳机",
        }
    }
}

/// 单次电量查询结果
#[derive(Debug, Clone, Serialize)]
pub struct BatteryResult {
    pub ok: bool,
    pub key: String,
    pub brand: String,
    pub device: String,
    pub kind: DeviceKind,
    pub vid: u16,
    pub pid: u16,
    pub mode: String,
    pub linked: bool,
    pub battery: i32,
    pub charging: bool,
    pub full: bool,
    pub millivolts: u32,
    pub firmware: Option<u32>,
    pub present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl BatteryResult {
    pub fn error(key: &str, reason: &str, message: &str, present: bool) -> Self {
        BatteryResult {
            ok: false,
            key: key.to_string(),
            brand: String::new(),
            device: String::new(),
            kind: DeviceKind::default(),
            vid: 0,
            pid: 0,
            mode: String::new(),
            linked: false,
            battery: 0,
            charging: false,
            full: false,
            millivolts: 0,
            firmware: None,
            present,
            reason: Some(reason.to_string()),
            message: Some(message.to_string()),
        }
    }
}

/// 应用配置
///
/// 兼容 1.0 / 安装器预写的 camelCase 键名（通过 serde alias），写出时统一为 snake_case。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_poll_ms", alias = "pollMs")]
    pub poll_ms: u64,
    #[serde(default = "default_low_threshold", alias = "lowThreshold")]
    pub low_threshold: i32,
    #[serde(default, alias = "autoOpen")]
    pub auto_open: bool,
    #[serde(default = "default_history_days", alias = "historyDays")]
    pub history_days: i32,
}

fn default_poll_ms() -> u64 {
    60000
}
fn default_low_threshold() -> i32 {
    20
}
fn default_history_days() -> i32 {
    30
}

impl Default for Config {
    fn default() -> Self {
        Config {
            poll_ms: 60000,
            low_threshold: 20,
            auto_open: false,
            history_days: 30,
        }
    }
}

/// 设备运行时状态（守护进程维护）
#[derive(Debug, Clone, Serialize)]
pub struct DeviceState {
    pub key: String,
    pub brand: String,
    pub device: String,
    pub kind: DeviceKind,
    pub ok: bool,
    pub battery: Option<i32>,
    pub charging: bool,
    pub full: bool,
    pub mode: String,
    pub linked: bool,
    pub present: bool,
    pub millivolts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub last_ok: Option<u64>,
    // 以下为内部状态，不序列化
    #[serde(skip)]
    pub low_alerted: bool,
    #[serde(skip)]
    pub low_streak: u32,
    #[serde(skip)]
    pub last_charging_at: Option<u64>,
}

impl DeviceState {
    pub fn new(key: &str) -> Self {
        DeviceState {
            key: key.to_string(),
            brand: String::new(),
            device: String::new(),
            kind: DeviceKind::default(),
            ok: false,
            battery: None,
            charging: false,
            full: false,
            mode: String::new(),
            linked: false,
            present: true,
            millivolts: 0,
            error: None,
            last_ok: None,
            low_alerted: false,
            low_streak: 0,
            last_charging_at: None,
        }
    }
}

/// 历史记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    #[serde(default)]
    pub d: String,
    pub t: u64,
    pub ok: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub c: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub l: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_accepts_v1_camel_case_keys_and_ignores_removed_offset_keys() {
        let s = r#"{"port":8787,"pollMs":15000,"batteryOffset":-5,"lowThreshold":15,"autoOpen":true,"offsets":{"atk":3},"historyDays":7}"#;
        let c: Config = serde_json::from_str(s).unwrap();
        assert_eq!(c.poll_ms, 15000);
        assert_eq!(c.low_threshold, 15);
        assert!(c.auto_open);
        assert_eq!(c.history_days, 7);
    }

    #[test]
    fn config_serializes_snake_case_and_ignores_port() {
        let c = Config::default();
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("\"poll_ms\":60000"));
        assert!(!s.contains("port"));
        let back: Config = serde_json::from_str(&s).unwrap();
        assert_eq!(back.poll_ms, 60000);
    }

    #[test]
    fn history_record_without_device_deserializes() {
        let r: HistoryRecord = serde_json::from_str(r#"{"t":1,"ok":1,"b":80}"#).unwrap();
        assert!(r.d.is_empty());
        assert_eq!(r.b, Some(80));
    }
}
