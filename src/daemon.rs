//! 守护进程核心：多设备状态管理、轮询、低电量报警、Toast 通知

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{load_config, save_config};
use crate::history::HistoryStore;
use crate::toast::toast_notify;
use crate::types::{BatteryResult, Config, DeviceState, HistoryRecord};

/// 设备固定展示顺序：迈从 → 狼蛛 → ATK → 其它（按 key 字典序）
fn order_rank(key: &str) -> u8 {
    match key {
        "mchose" => 0,
        "aula" => 1,
        "atk" => 2,
        _ => 3,
    }
}

/// 低电量报警需连续 LOW_STREAK 轮满足条件才触发
const LOW_STREAK: u32 = 3;
/// 充电冷却：观察到充电后 10 分钟内完全禁止报警
const CHARGE_GRACE: u64 = 10 * 60 * 1000;

pub struct Daemon {
    pub app_dir: PathBuf,
    pub cfg: Config,
    pub devices: HashMap<String, DeviceState>,
    pub history: HistoryStore,
    pub last_try: Option<u64>,
    pub dark_theme: bool,
    pub auto_start_on: bool,
    // 每设备上次记录时间
    pub last_record_t: HashMap<String, u64>,
    // 开机后首轮 poll 完成标志（供主线程等待）
    pub boot_done: bool,
}

impl Daemon {
    pub fn new(app_dir: PathBuf) -> Self {
        let data_dir = app_dir.join("data");
        let _ = std::fs::create_dir_all(&data_dir);
        let cfg = load_config(&app_dir);
        let hist_path = data_dir.join("history.jsonl");
        let history = HistoryStore::new(hist_path);
        Daemon {
            app_dir,
            cfg,
            devices: HashMap::new(),
            history,
            last_try: None,
            dark_theme: false,
            auto_start_on: false,
            last_record_t: HashMap::new(),
            boot_done: false,
        }
    }

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    pub fn save_cfg(&self) {
        save_config(&self.app_dir, &self.cfg);
    }

    pub fn device_list(&self) -> Vec<&DeviceState> {
        let mut v: Vec<&DeviceState> = self.devices.values().collect();
        v.sort_by(|a, b| {
            (order_rank(&a.key), &a.key, &a.device).cmp(&(order_rank(&b.key), &b.key, &b.device))
        });
        v
    }

    pub fn tooltip_text(&self) -> String {
        let mut list = self.device_list();
        // 稳定排序：在线的排在前面，同组保持固定设备顺序
        list.sort_by_key(|d| if d.ok { 0 } else { 1 });
        if list.is_empty() {
            return "BatteryMonitor: 未发现已支持的接收器".to_string();
        }
        let parts: Vec<String> = list
            .iter()
            .map(|d| {
                let name = if d.device.trim().is_empty() {
                    match d.key.as_str() {
                        "mchose" => "迈从设备".to_string(),
                        "aula" => "狼蛛设备".to_string(),
                        "atk" => "ATK 设备".to_string(),
                        other => other.to_string(),
                    }
                } else {
                    d.device.clone()
                };
                if d.ok {
                    if let Some(b) = d.battery {
                        let tag = if d.charging {
                            " 充电中"
                        } else if d.full {
                            " 已充满"
                        } else if !d.linked {
                            "（休眠）"
                        } else {
                            ""
                        };
                        format!("{} {}%{}", name, b, tag)
                    } else {
                        format!("{}: 未知", name)
                    }
                } else {
                    format!("{}: {}", name, d.error.as_deref().unwrap_or("未知"))
                }
            })
            .collect();
        parts.join(" | ")
    }

    /// 低电量报警检查（含充电冷却 + 连续 3 轮确认）
    fn check_low_battery(&mut self, key: &str) {
        let now = Self::now_ms();
        let cfg_low = self.cfg.low_threshold;
        let device = self.devices.get(key).cloned();
        let Some(mut ds) = device else { return };

        if ds.charging {
            ds.last_charging_at = Some(now);
            ds.low_streak = 0;
            ds.low_alerted = false;
            self.devices.insert(key.to_string(), ds);
            return;
        }

        let active = ds.ok && ds.linked && !ds.full && ds.battery.is_some();
        let cooling = ds
            .last_charging_at
            .map(|t| now - t < CHARGE_GRACE)
            .unwrap_or(false);

        if active && ds.battery.unwrap_or(0) <= cfg_low && !cooling {
            ds.low_streak += 1;
            if ds.low_streak >= LOW_STREAK && !ds.low_alerted {
                ds.low_alerted = true;
                let hhmm = chrono::Local::now().format("%H:%M").to_string();
                let dev_name = ds.device.clone();
                let battery = ds.battery.unwrap_or(0);
                toast_notify(
                    &format!("bm-{}", ds.key),
                    &format!("{} 电量低", dev_name),
                    &format!("当前 {}%，请尽快充电（{} 提醒）", battery, hhmm),
                );
            }
        } else {
            ds.low_streak = 0;
            if !active || ds.battery.unwrap_or(0) > cfg_low + 5 {
                ds.low_alerted = false;
            }
        }
        self.devices.insert(key.to_string(), ds);
    }

    /// 应用一轮 HID 查询结果（在短临界区内执行，不包含 HID I/O）
    pub fn apply_results(&mut self, results: Vec<BatteryResult>, trigger: &str) {
        self.last_try = Some(Self::now_ms());

        let mut seen = std::collections::HashSet::new();
        for r in results {
            let key = r.key.clone();
            seen.insert(key.clone());
            if !self.devices.contains_key(&key) {
                self.devices.insert(key.clone(), DeviceState::new(&key));
            }

            if r.ok {
                let battery = r.battery.clamp(0, 100);
                let charging = r.charging;
                let full = r.full;

                // 记录充电翻转前的状态
                let was_charging;
                let changed;
                {
                    let ds = self.devices.get(&key).unwrap();
                    was_charging = ds.charging;
                    changed = ds.battery != Some(battery)
                        || ds.charging != charging
                        || ds.full != full
                        || ds.linked != r.linked;
                }

                {
                    let ds = self.devices.get_mut(&key).unwrap();
                    ds.ok = true;
                    ds.brand = r.brand;
                    ds.device = r.device;
                    ds.kind = r.kind;
                    ds.battery = Some(battery);
                    ds.charging = charging;
                    ds.full = full;
                    ds.mode = r.mode;
                    ds.linked = r.linked;
                    ds.present = true;
                    ds.millivolts = r.millivolts;
                    ds.error = None;
                    ds.last_ok = Some(Self::now_ms());
                }

                // 开始充电 → 发同 tag 通知顶掉旧低电提醒
                if charging && !was_charging {
                    let ds = self.devices.get(&key).unwrap();
                    if ds.linked && ds.battery.is_some() {
                        let dev_name = ds.device.clone();
                        let b = ds.battery.unwrap();
                        toast_notify(
                            &format!("bm-{}", key),
                            &format!("{} 正在充电", dev_name),
                            &format!("当前 {}% ⚡", b),
                        );
                    }
                }

                let last_t = self.last_record_t.get(&key).copied().unwrap_or(0);
                let now = Self::now_ms();
                if changed || trigger == "manual" || trigger == "boot" || now - last_t > 10 * 60 * 1000
                {
                    self.last_record_t.insert(key.clone(), now);
                    let ds = self.devices.get(&key).unwrap();
                    self.history.record(HistoryRecord {
                        d: key.clone(),
                        t: 0,
                        ok: 1,
                        b: Some(battery),
                        c: Some(if charging { 1 } else { 0 }),
                        f: Some(if full { 1 } else { 0 }),
                        m: Some(ds.mode.clone()),
                        l: Some(if ds.linked { 1 } else { 0 }),
                        err: None,
                    });
                }

                self.check_low_battery(&key);
            } else {
                {
                    let ds = self.devices.get_mut(&key).unwrap();
                    ds.ok = false;
                    ds.linked = false;
                    ds.present = true;
                    ds.error = r.message.clone();
                }
                // 失败记录节流
                let last_t = self.last_record_t.get(&key).copied().unwrap_or(0);
                let now = Self::now_ms();
                let was_ok = self
                    .devices
                    .get(&key)
                    .and_then(|d| d.last_ok)
                    .map(|t| now - t < 2 * 60 * 1000)
                    .unwrap_or(false);
                if was_ok || trigger == "manual" || trigger == "boot" || now - last_t > 10 * 60 * 1000
                {
                    self.last_record_t.insert(key.clone(), now);
                    self.history.record(HistoryRecord {
                        d: key.clone(),
                        t: 0,
                        ok: 0,
                        b: None,
                        c: None,
                        f: None,
                        m: None,
                        l: None,
                        err: r.reason.clone(),
                    });
                }
            }
        }

        // 本轮未出现的设备标记未连接
        let keys: Vec<String> = self.devices.keys().cloned().collect();
        for key in keys {
            if !seen.contains(&key) {
                if let Some(ds) = self.devices.get_mut(&key) {
                    ds.ok = false;
                    ds.linked = false;
                    ds.present = false;
                    ds.error = Some("接收器未连接".to_string());
                }
            }
        }

        if trigger == "boot" {
            self.boot_done = true;
        }
    }

    /// 自适应轮询间隔
    pub fn poll_interval_ms(&self) -> u64 {
        let list: Vec<&DeviceState> = self.devices.values().collect();
        let missing = list.is_empty() || list.iter().any(|d| !d.ok || !d.linked);
        if missing {
            12000
        } else {
            self.cfg.poll_ms
        }
    }
}

// Daemon 通过 Arc<Mutex<>> 跨线程共享（HTTP 线程、轮询线程、托盘线程）
pub type SharedDaemon = Arc<Mutex<Daemon>>;
