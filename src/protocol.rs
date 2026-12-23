//! 多品牌外设电量查询协议引擎（移植自 battery.js）
//!
//! 支持品牌：
//! - [mchose] 迈从 MCHOSE A7 Pro 等 classic feature 协议
//! - [atk] ATK/Beken 引擎（ATK X1 V2 / X1 Pro / F1 / A9 / VXE R1 全系）
//! - [aula] 狼蛛 AULA 2.4G 键盘（F87 / F99 Pro，Compx 方案）

use std::sync::Mutex;
use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::types::{BatteryResult, DeviceKind};

// ---------- 迈从 ----------
const VIDS_MCHOSE: &[u16] = &[0x5253, 0x3837];
const REPORT_ID_MCHOSE: u8 = 0x11;
const CMD_IDENTITY: u8 = 0x06;

// ---------- ATK ----------
const ATK_VID: u16 = 0x373B;
const ATK_VXE_VID: u16 = 0x3554;
const ATK_SKIP_PID: u16 = 0xFA09; // 狼蛛 F87 接收器，归 AULA 引擎

// ---------- 狼蛛 ----------
const AULA_VID: u16 = 0x3554;
const AULA_PID: u16 = 0xFA09;
const AULA_FRAME_LEN: usize = 20;

const MODES: [&str; 8] = ["USB 有线", "2.4G 无线", "蓝牙", "未知", "未知", "未知", "未知", "未知"];

// 全局节流（跨品牌共用的 25ms 最小间隔）
static LAST_CMD_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn pace() {
    let mut last = LAST_CMD_AT.lock().unwrap();
    if let Some(t) = *last {
        let elapsed = t.elapsed();
        if elapsed < Duration::from_millis(25) {
            std::thread::sleep(Duration::from_millis(25) - elapsed);
        }
    }
    *last = Some(Instant::now());
}

// ---------- 迈从 ----------
fn find_control_path(api: &HidApi) -> Option<DeviceInfo> {
    let mut pref: Option<DeviceInfo> = None;
    let mut fb: Option<DeviceInfo> = None;
    for d in api.device_list() {
        if !VIDS_MCHOSE.contains(&d.vendor_id()) {
            continue;
        }
        if d.usage_page() == 0xff01 && d.usage() == 0x0001 {
            pref = Some(d.clone());
        } else if d.usage_page() == 0xff0b && fb.is_none() {
            fb = Some(d.clone());
        }
    }
    pref.or(fb)
}

fn parse_identity(resp: &[u8]) -> Option<(u16, u16, u8, u8, u8, u32, u8)> {
    // 返回 (vid, pid, battery, charge, flags, firmware, raw..) —— 简化为关键字段
    if resp.len() < 21 {
        return None;
    }
    let mut candidates = [resp.to_vec(), resp.iter().map(|b| b ^ 0xff).collect()];
    // 两个候选都要试
    for c in candidates.iter_mut() {
        let echo_ok = c[1] == (CMD_IDENTITY ^ 0xff) || c[1] == CMD_IDENTITY;
        let vid = c[2] as u16 | ((c[3] as u16) << 8);
        if !echo_ok || !VIDS_MCHOSE.contains(&vid) {
            continue;
        }
        let battery = c[11];
        let flags = c[10];
        let charge = c[12];
        if battery > 100 {
            continue;
        }
        let pid = c[4] as u16 | ((c[5] as u16) << 8);
        let fw = (c[6] as u32) | ((c[7] as u32) << 8) | ((c[8] as u32) << 16) | ((c[9] as u32) << 24);
        return Some((vid, pid, battery, charge, flags, fw, 0));
    }
    None
}

fn query_mchose(_api: &HidApi) -> BatteryResult {
    let mut api = HidApi::new().ok();
    let api = match api.as_mut() {
        Some(a) => a,
        None => {
            return BatteryResult::error(
                "mchose",
                "NO_DEVICE",
                "未发现迈从接收器（VID 5253/3837）",
                false,
            )
        }
    };
    let iface = match find_control_path(api) {
        Some(i) => i,
        None => {
            return BatteryResult::error(
                "mchose",
                "NO_DEVICE",
                "未发现迈从接收器（VID 5253/3837）",
                false,
            )
        }
    };

    let dev = match iface.open_device(api) {
        Ok(d) => d,
        Err(e) => {
            return BatteryResult::error(
                "mchose",
                "OPEN_FAIL",
                &format!("打开接口失败: {e}"),
                true,
            )
        }
    };

    for attempt in 0..8u32 {
        pace();
        let mut req = vec![0xffu8; 21];
        req[0] = REPORT_ID_MCHOSE;
        req[1] = CMD_IDENTITY ^ 0xff;
        if dev.send_feature_report(&req).is_err() {
            std::thread::sleep(Duration::from_millis(80));
            continue;
        }
        std::thread::sleep(Duration::from_millis(90 + (attempt as u64) * 25));

        for _ in 0..2 {
            // hidapi 2.x：缓冲区首字节必须填 Report ID，且长度必须等于设备 feature report 长度（21）
            let mut buf = [0u8; 21];
            buf[0] = REPORT_ID_MCHOSE;
            let resp = match dev.get_feature_report(&mut buf) {
                Ok(n) => &buf[..n],
                Err(_) => continue,
            };
            if let Some((vid, pid, battery, charge, flags, fw, _)) = parse_identity(resp) {
                let mode_idx = (flags & 0x07) as usize;
                let mode = MODES.get(mode_idx).unwrap_or(&"未知").to_string();
                let linked = (flags & 0x08) != 0;
                return BatteryResult {
                    ok: true,
                    key: "mchose".into(),
                    brand: "MCHOSE".into(),
                    device: "MCHOSE A7 Pro".into(),
                    kind: DeviceKind::Mouse,
                    vid,
                    pid,
                    mode,
                    linked,
                    battery: battery as i32,
                    charging: charge == 1,
                    full: charge == 2,
                    millivolts: 0,
                    firmware: Some(fw),
                    present: true,
                    reason: None,
                    message: None,
                };
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        std::thread::sleep(Duration::from_millis(70));
    }

    BatteryResult {
        ok: false,
        key: "mchose".into(),
        brand: "MCHOSE".into(),
        device: "MCHOSE A7 Pro".into(),
        kind: DeviceKind::Mouse,
        vid: 0,
        pid: 0,
        mode: String::new(),
        linked: false,
        battery: 0,
        charging: false,
        full: false,
        millivolts: 0,
        firmware: None,
        present: true,
        reason: Some("NO_RESPONSE".into()),
        message: Some("接收器在线但无应答（鼠标可能深度休眠/离线）".into()),
    }
}

// ---------- 狼蛛 ----------
fn aula_checksum(frame: &[u8]) -> u8 {
    let mut s: u32 = 0;
    for i in 0..AULA_FRAME_LEN - 1 {
        s = (s + frame[i] as u32) & 0xff;
    }
    s as u8
}

fn find_aula_interface(api: &HidApi) -> Option<DeviceInfo> {
    for d in api.device_list() {
        if d.vendor_id() == AULA_VID
            && d.product_id() == AULA_PID
            && d.usage_page() == 0xff02
            && d.usage() == 0x0002
        {
            return Some(d.clone());
        }
    }
    None
}

fn parse_aula_push(rx: &[u8]) -> Option<(u8, bool, u8)> {
    // 返回 (battery, charging, flag)
    for off in [0usize, 1] {
        if rx.len() < off + 8 {
            continue;
        }
        if rx[off] != 0x13 || rx[off + 1] != 0x0a {
            continue;
        }
        let typ = rx[off + 5];
        if typ != 0x05 {
            return None; // 状态通知(休眠)等忽略
        }
        let pct = rx[off + 6];
        let flag = rx[off + 7];
        if pct <= 1 || pct > 100 {
            return None;
        }
        return Some((pct, (flag & 0x10) != 0, flag));
    }
    None
}

fn query_aula(_api: &HidApi) -> BatteryResult {
    let mut api = HidApi::new().ok();
    let api = match api.as_mut() {
        Some(a) => a,
        None => {
            return BatteryResult::error("aula", "NO_DEVICE", "未发现狼蛛 2.4G 接收器（VID 3554）", false)
        }
    };
    let iface = match find_aula_interface(api) {
        Some(i) => i,
        None => {
            return BatteryResult::error("aula", "NO_DEVICE", "未发现狼蛛 2.4G 接收器（VID 3554）", false)
        }
    };

    let dev = match iface.open_device(api) {
        Ok(d) => d,
        Err(e) => {
            return BatteryResult::error("aula", "OPEN_FAIL", &format!("打开狼蛛接口失败: {e}"), true)
        }
    };

    let mut session = vec![0u8; AULA_FRAME_LEN];
    session[0] = 0x13;
    session[1] = 0x05;
    session[2] = 0x01;
    session[AULA_FRAME_LEN - 1] = aula_checksum(&session);

    pace();
    for attempt in 0..2 {
        if dev.write(&session).is_err() {
            std::thread::sleep(Duration::from_millis(120));
            continue;
        }
        let deadline = Instant::now()
            + if attempt == 0 {
                Duration::from_millis(3000)
            } else {
                Duration::from_millis(2200)
            };
        while Instant::now() < deadline {
            let mut buf = [0u8; 64];
            let rx = match dev.read_timeout(&mut buf, 300) {
                Ok(n) => &buf[..n],
                Err(_) => continue,
            };
            if rx.is_empty() {
                continue;
            }
            if let Some((pct, charging, _flag)) = parse_aula_push(rx) {
                return BatteryResult {
                    ok: true,
                    key: "aula".into(),
                    brand: "AULA".into(),
                    device: "AULA F87".into(),
                    kind: DeviceKind::Keyboard,
                    vid: AULA_VID,
                    pid: AULA_PID,
                    mode: "2.4G 无线".into(),
                    linked: true,
                    battery: pct as i32,
                    charging,
                    full: !charging && pct >= 100,
                    millivolts: 0,
                    firmware: None,
                    present: true,
                    reason: None,
                    message: None,
                };
            }
        }
    }

    BatteryResult {
        ok: false,
        key: "aula".into(),
        brand: "AULA".into(),
        device: "AULA F87".into(),
        kind: DeviceKind::Keyboard,
        vid: AULA_VID,
        pid: AULA_PID,
        mode: String::new(),
        linked: false,
        battery: 0,
        charging: false,
        full: false,
        millivolts: 0,
        firmware: None,
        present: true,
        reason: Some("NO_RESPONSE".into()),
        message: Some("狼蛛接收器在线但无应答（键盘可能休眠/关机/未对码）".into()),
    }
}

// ---------- ATK ----------
fn atk_names(pid: u16) -> String {
    match pid {
        0x12e9 | 0x11d9 => "ATK X1 V2".to_string(),
        0x105c => "ATK X1 V2 (有线)".to_string(),
        0x1088 => "ATK X1 Pro".to_string(),
        0x1089 => "ATK X1 Pro Max".to_string(),
        0x1086 => "ATK F1 Pro Max".to_string(),
        0x1087 => "ATK F1 Ultimate 8K".to_string(),
        0x1279 => "ATK A9 AIR 8K".to_string(),
        0x10c9 => "ATK Nearlink (A9/烈空)".to_string(),
        0x1085 => "VXE R1 SE/SE+".to_string(),
        0x1216 => "ATK/VXE 2.4G NANO 接收器".to_string(),
        _ => format!("ATK PID_{pid:04X}"),
    }
}

fn beken_checksum(rid: u8, data: &[u8]) -> u8 {
    let mut sum: u32 = rid as u32;
    for &b in data {
        sum += b as u32;
    }
    (0x55 - (sum & 0xff)) as u8 & 0xff
}

// ATK 两种协议变体
enum AtkVariant {
    Nordic54, // 64B, usagePage 0xFF05
    Nordic52, // 17B, usagePage 0xFF02
}

impl AtkVariant {
    fn usage_page(&self) -> u16 {
        match self {
            AtkVariant::Nordic54 => 0xff05,
            AtkVariant::Nordic52 => 0xff02,
        }
    }
    fn build(&self) -> Vec<u8> {
        match self {
            AtkVariant::Nordic54 => {
                let mut buf = vec![0u8; 64];
                buf[0] = 0x08;
                buf[1..8].copy_from_slice(&[0x7d, 0x72, 0x02, 0x00, 0x01, 0x07, 0x01]);
                buf
            }
            AtkVariant::Nordic52 => {
                let mut data = vec![0u8; 15];
                data[0] = 0x04;
                let mut buf = vec![0u8; 17];
                buf[0] = 0x08;
                buf[1..16].copy_from_slice(&data);
                buf[16] = beken_checksum(0x08, &data);
                buf
            }
        }
    }
    fn parse(&self, f: &[u8]) -> Option<(u8, bool)> {
        match self {
            AtkVariant::Nordic54 => {
                let off = if f.first() == Some(&0x08) { 1 } else { 0 };
                if f.len() < off + 8 {
                    return None;
                }
                if f[off] != 0x72 || f[off + 4] != 0x07 {
                    return None;
                }
                let battery = f[off + 6];
                if !(battery > 0 && battery <= 100) {
                    return None;
                }
                Some((battery, false))
            }
            AtkVariant::Nordic52 => {
                let off = if f.first() == Some(&0x08) { 1 } else { 0 };
                if f.len() < off + 7 {
                    return None;
                }
                let battery = f[off + 5];
                if !(battery > 0 && battery <= 100) {
                    return None;
                }
                Some((battery, f[off + 6] != 0))
            }
        }
    }
}

fn is_atk_vid(vid: u16) -> bool {
    vid == ATK_VID || vid == ATK_VXE_VID
}

fn find_atk_interfaces(api: &HidApi) -> Vec<DeviceInfo> {
    let mut all: Vec<DeviceInfo> = api
        .device_list()
        .filter(|d| {
            is_atk_vid(d.vendor_id())
                && d.product_id() != ATK_SKIP_PID
                && !d.path().to_string_lossy().ends_with("kbd")
                && !(d.usage_page() == 0x01 && d.usage() == 0x06)
        })
        .cloned()
        .collect();
    all.sort_by_key(|d| {
        if d.usage_page() >= 0xff00 {
            0
        } else {
            1
        }
    });
    all
}

fn drain_dev(dev: &HidDevice) {
    let mut buf = [0u8; 64];
    for _ in 0..10 {
        match dev.read_timeout(&mut buf, 4) {
            Ok(n) if n == 0 => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
}

fn atk_try_iface(dev: &HidDevice, variant: &AtkVariant) -> Option<(u8, bool)> {
    let full = variant.build();
    let mut lens: Vec<usize> = [full.len(), 33, 32, 25, 20, 17, 16, 9, 8]
        .into_iter()
        .filter(|&n| n <= full.len())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    lens.sort_by(|a, b| b.cmp(a));

    for _attempt in 0..3 {
        drain_dev(dev);
        pace();
        // 写长度阶梯
        let mut wrote = false;
        for &n in &lens {
            if dev.write(&full[..n]).is_ok() {
                wrote = true;
                break;
            }
        }
        if !wrote {
            std::thread::sleep(Duration::from_millis(70));
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(650);
        while Instant::now() < deadline {
            let mut buf = [0u8; 64];
            let rx = match dev.read_timeout(&mut buf, 110) {
                Ok(n) => &buf[..n],
                Err(_) => break,
            };
            if rx.is_empty() {
                continue;
            }
            if let Some(parsed) = variant.parse(rx) {
                return Some(parsed);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

// ATK 缓存（上次成功的组合）
struct AtkMemo {
    path: Option<String>,
    variant: Option<u8>, // 0=nordic54, 1=nordic52
    fails: u32,
    last_fail: Option<BatteryResult>,
    next_try: Option<Instant>,
}

static ATK_MEMO: Mutex<AtkMemo> = Mutex::new(AtkMemo {
    path: None,
    variant: None,
    fails: 0,
    last_fail: None,
    next_try: None,
});

fn atk_result(iface: &DeviceInfo, battery: u8, charging: bool) -> BatteryResult {
    BatteryResult {
        ok: true,
        key: "atk".into(),
        brand: "ATK".into(),
        device: atk_names(iface.product_id()),
        kind: DeviceKind::Mouse,
        vid: iface.vendor_id(),
        pid: iface.product_id(),
        mode: "2.4G 无线".into(),
        linked: true,
        battery: battery as i32,
        charging,
        full: !charging && battery >= 100,
        millivolts: 0,
        firmware: None,
        present: true,
        reason: None,
        message: None,
    }
}

fn query_atk(_api: &HidApi) -> BatteryResult {
    let mut api = HidApi::new().ok();
    let api = match api.as_mut() {
        Some(a) => a,
        None => {
            return BatteryResult::error("atk", "NO_DEVICE", "未发现 ATK 接收器（VID 373B）", false)
        }
    };

    let ifaces = find_atk_interfaces(api);
    if ifaces.is_empty() {
        return BatteryResult::error("atk", "NO_DEVICE", "未发现 ATK 接收器（VID 373B）", false);
    }

    // 失败冷却
    {
        let memo = ATK_MEMO.lock().unwrap();
        let cooling = memo.next_try.map(|t| Instant::now() < t).unwrap_or(false);
        if memo.path.is_none() && memo.last_fail.is_some() && cooling {
            let mut f = memo.last_fail.clone().unwrap();
            f.message = Some("ATK 接收器在线但无应答（鼠标可能休眠/离线；动一下鼠标再试）".into());
            return f;
        }
    }

    let variants = [AtkVariant::Nordic54, AtkVariant::Nordic52];

    // 快速路径
    let memo_path = ATK_MEMO.lock().unwrap().path.clone();
    let memo_var = ATK_MEMO.lock().unwrap().variant;
    if let (Some(path), Some(var)) = (memo_path, memo_var) {
        let variant = &variants[var as usize];
        if let Some(iface) = ifaces.iter().find(|d| d.path().to_string_lossy() == path.as_str()) {
            if let Ok(dev) = iface.open_device(api) {
                if let Some((battery, charging)) = atk_try_iface(&dev, variant) {
                    return atk_result(iface, battery, charging);
                }
            }
        }
        // 失败累加，超过 3 次清缓存
        let mut memo = ATK_MEMO.lock().unwrap();
        memo.fails += 1;
        if memo.fails >= 3 {
            memo.path = None;
            memo.variant = None;
            memo.fails = 0;
        }
    }

    // 全量扫描
    let budget = Instant::now() + Duration::from_secs(9);
    // 变体按 usagePage 命中优先排序
    let mut order: Vec<usize> = (0..variants.len()).collect();
    order.sort_by_key(|&i| {
        let up = variants[i].usage_page();
        if ifaces.iter().any(|d| d.usage_page() == up) {
            0
        } else {
            1
        }
    });

    for &vi in &order {
        let variant = &variants[vi];
        let mut list: Vec<&DeviceInfo> = ifaces
            .iter()
            .filter(|d| d.usage_page() == variant.usage_page())
            .chain(ifaces.iter().filter(|d| d.usage_page() != variant.usage_page()))
            .take(3)
            .collect();
        if list.is_empty() {
            continue;
        }
        // 去重（借用检查）
        let mut seen = std::collections::HashSet::new();
        list.retain(|d| seen.insert(d.path().to_string_lossy().to_string()));
        for iface in list {
            if Instant::now() > budget {
                break;
            }
            if let Ok(dev) = iface.open_device(api) {
                if let Some((battery, charging)) = atk_try_iface(&dev, variant) {
                    let mut memo = ATK_MEMO.lock().unwrap();
                    memo.path = Some(iface.path().to_string_lossy().to_string());
                    memo.variant = Some(vi as u8);
                    memo.fails = 0;
                    memo.last_fail = None;
                    memo.next_try = None;
                    return atk_result(iface, battery, charging);
                }
            }
        }
        if Instant::now() > budget {
            break;
        }
    }

    let fail = BatteryResult {
        ok: false,
        key: "atk".into(),
        brand: "ATK".into(),
        device: "ATK".into(),
        kind: DeviceKind::Mouse,
        vid: 0,
        pid: 0,
        mode: String::new(),
        linked: false,
        battery: 0,
        charging: false,
        full: false,
        millivolts: 0,
        firmware: None,
        present: true,
        reason: Some("NO_RESPONSE".into()),
        message: Some("ATK 接收器在线但无应答（鼠标可能休眠/离线；动一下鼠标再试）".into()),
    };
    let mut memo = ATK_MEMO.lock().unwrap();
    memo.last_fail = Some(fail.clone());
    memo.next_try = Some(Instant::now() + Duration::from_secs(30));
    fail
}

// ---------- 聚合 ----------
pub fn query_all() -> Vec<BatteryResult> {
    let mut results = Vec::new();
    // 三个品牌串行查询（HID 访问有互斥，并行意义不大且易冲突）
    results.push(query_mchose(&HidApi::new().unwrap_or_else(|_| HidApi::new().unwrap())));
    results.push(query_atk(&HidApi::new().unwrap_or_else(|_| HidApi::new().unwrap())));
    results.push(query_aula(&HidApi::new().unwrap_or_else(|_| HidApi::new().unwrap())));
    results.into_iter().filter(|r| r.present).collect()
}

// 供单元测试使用
#[allow(dead_code)]
pub fn _parse_identity_test(resp: &[u8]) -> Option<(u16, u16, u8, u8, u8, u32, u8)> {
    parse_identity(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_identity_accepts_real_feature_report() {
        // 2026-12-22 实采 A7 Pro 身份应答（hidapi 2.x 读取结果，首字节为 Report ID 0x11）
        let resp = [
            0x11, 0x06, 0x53, 0x52, 0x10, 0x00, 0x05, 0x04, 0x07, 0x04, 0x09, 0x4c, 0x00, 0x4c,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let (vid, pid, battery, charge, flags, _fw, _) = parse_identity(&resp).expect("应解析成功");
        assert_eq!(vid, 0x5253);
        assert_eq!(pid, 0x0010);
        assert_eq!(battery, 76);
        assert_eq!(charge, 0);
        assert_eq!(flags, 0x09);
    }

    #[test]
    fn parse_identity_rejects_short_report() {
        assert!(parse_identity(&[0x11, 0x06, 0x53, 0x52, 0x10, 0x00]).is_none());
    }
}
