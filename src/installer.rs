//! 安装向导 / 卸载程序（Rust 重写版，对齐 bootstrap.js）
//!
//! 一个二进制承担四个角色，按「文件名 / 运行位置 / 命令行参数」判定：
//!   setup      安装向导（从下载目录运行时）
//!   uninstall  卸载向导（Uninstall.exe / --uninstall）
//!   run        已安装目录内的主程序（守护进程）
//!   daemon     常驻服务（由 run 派生，或直接运行）
//!
//! 安装后的目录结构：
//!   BatteryMonitor\
//!     BatteryMonitor.exe   主程序
//!     Uninstall.exe        卸载程序（与主程序硬链接）
//!     install.json         安装信息（版本/时间）
//!     config.json          用户配置（由守护进程生成）
//!     battery.ico          托盘图标（运行时写出）
//!     data\                电量历史与日志

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const APP_NAME: &str = "BatteryMonitor";
const UNINSTALLER: &str = "Uninstall.exe";
const MARKER: &str = "install.json";
const REPO: &str = "https://github.com/Orrick-oss/BatteryMonitor";
const VERSION: &str = env!("CARGO_PKG_VERSION");

const ICO_BYTES: &[u8] = include_bytes!("../assets/battery.ico");

const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "BatteryMonitor";

// ---------------------------------------------------------------------------
// 路径工具
// ---------------------------------------------------------------------------

fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("HOMEDRIVE").and_then(|d| {
            std::env::var("HOMEPATH").map(|p| PathBuf::from(format!("{}{}", d, p)))
        }))
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn local_appdata() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join("AppData").join("Local"))
}

fn roaming() -> PathBuf {
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join("AppData").join("Roaming"))
}

fn default_dir() -> PathBuf {
    local_appdata().join("Programs").join(APP_NAME)
}

fn legacy_dir() -> PathBuf {
    local_appdata().join(APP_NAME)
}

fn startup_vbs() -> PathBuf {
    roaming()
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
        .join(format!("{}.vbs", APP_NAME))
}

fn programs_dir() -> PathBuf {
    roaming()
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
}

fn tmp_dir() -> PathBuf {
    std::env::temp_dir()
}

fn setup_log_path() -> PathBuf {
    tmp_dir().join("BatteryMonitor-setup.log")
}

// 桌面可能被重定向（如 D:\Users\xxx\Desktop），从注册表取
fn desktop_dir() -> PathBuf {
    if let Ok(out) = Command::new("reg")
        .args([
            "query",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders",
            "/v",
            "Desktop",
        ])
        .creation_flags(0x0800_0000)
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        if let Some(line) = s.lines().find(|l| l.to_uppercase().contains("DESKTOP")) {
            // 提取 REG_SZ / REG_EXPAND_SZ 后的值
            if let Some(idx) = line.find("REG_") {
                let val = line[idx..].trim_start_matches(|c: char| c.is_alphabetic() || c == '_').trim();
                if !val.is_empty() {
                    // 展开环境变量
                    let expanded = expand_env(val);
                    if !expanded.is_empty() {
                        return PathBuf::from(expanded);
                    }
                }
            }
        }
    }
    home_dir().join("Desktop")
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(end) = s[i + 1..].find('%') {
                let name = &s[i + 1..i + 1 + end];
                if let Ok(val) = std::env::var(name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
                i += end + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn current_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."))
}

// ---------------------------------------------------------------------------
// 安装信息
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct InstallInfo {
    app: String,
    version: String,
    #[serde(rename = "installedAt")]
    installed_at: String,
    build: String,
}

fn marker_of(dir: &Path) -> Option<InstallInfo> {
    let p = dir.join(MARKER);
    let s = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&s).ok()
}

fn is_installed(dir: &Path) -> bool {
    marker_of(dir).is_some()
}

// ---------------------------------------------------------------------------
// 日志
// ---------------------------------------------------------------------------

fn setup_log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(setup_log_path())
    {
        let ts = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f");
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

// ---------------------------------------------------------------------------
// 通用命令工具
// ---------------------------------------------------------------------------

fn reg_exe(args: &[&str]) -> bool {
    Command::new("reg")
        .args(args)
        .creation_flags(0x0800_0000)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_vbs(code: &str) -> bool {
    let vbs = tmp_dir().join(format!("bm-{}-{}.vbs", std::process::id(), chrono::Local::now().timestamp_millis()));
    // UTF-16LE 带 BOM 写入，支持中文路径
    let mut bytes = Vec::with_capacity(code.len() * 2 + 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for u in code.encode_utf16() {
        bytes.push((u & 0xFF) as u8);
        bytes.push((u >> 8) as u8);
    }
    if std::fs::write(&vbs, &bytes).is_err() {
        return false;
    }
    let result = Command::new("cscript")
        .args(["//nologo", "//B", &vbs.to_string_lossy()])
        .creation_flags(0x0800_0000)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let _ = std::fs::remove_file(&vbs);
    result
}

fn lnk_code(lnk_path: &str, target: &str, work_dir: &str, icon: &str, desc: &str) -> String {
    let esc = |s: &str| s.replace('"', "\"\"");
    format!(
        "Set ws = CreateObject(\"WScript.Shell\")\r\n\
         Set s = ws.CreateShortcut(\"{}\")\r\n\
         s.TargetPath = \"{}\"\r\n\
         s.WorkingDirectory = \"{}\"\r\n\
         s.IconLocation = \"{}\"\r\n\
         s.Description = \"{}\"\r\n\
         s.Save\r\n",
        esc(lnk_path),
        esc(target),
        esc(work_dir),
        esc(icon),
        esc(desc)
    )
}

/// 打开指定目录（资源管理器），供窗口/托盘调用
pub fn open_folder_path(dir: &Path) {
    let _ = Command::new("explorer")
        .arg(dir)
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

// ---------------------------------------------------------------------------
// 快捷方式
// ---------------------------------------------------------------------------

fn write_shortcuts(dir: &Path, exe: &Path, desktop: bool) -> bool {
    let un = dir.join(UNINSTALLER);
    let sm = programs_dir().join(APP_NAME);
    let dk = desktop_dir().join(format!("{}.lnk", APP_NAME));
    let _ = std::fs::create_dir_all(&sm);
    let _ = std::fs::create_dir_all(dk.parent().unwrap_or(&dk));

    let mut code = String::new();
    let mut targets: Vec<PathBuf> = Vec::new();

    let sm_exe = sm.join(format!("{}.lnk", APP_NAME));
    code.push_str(&lnk_code(
        &sm_exe.to_string_lossy(),
        &exe.to_string_lossy(),
        &dir.to_string_lossy(),
        &format!("{},0", exe.to_string_lossy()),
        "外设电量监视",
    ));
    targets.push(sm_exe);

    let sm_un = sm.join(format!("卸载 {}.lnk", APP_NAME));
    code.push_str(&lnk_code(
        &sm_un.to_string_lossy(),
        &un.to_string_lossy(),
        &dir.to_string_lossy(),
        &format!("{},0", un.to_string_lossy()),
        &format!("卸载 {}", APP_NAME),
    ));
    targets.push(sm_un);

    if desktop {
        code.push_str(&lnk_code(
            &dk.to_string_lossy(),
            &exe.to_string_lossy(),
            &dir.to_string_lossy(),
            &format!("{},0", exe.to_string_lossy()),
            "外设电量监视",
        ));
        targets.push(dk);
    } else {
        let _ = std::fs::remove_file(&dk);
    }

    let ok = run_vbs(&code);
    if !ok {
        setup_log("快捷方式生成失败（cscript）");
    }
    // 校验
    let missing: Vec<String> = targets
        .iter()
        .filter(|p| !p.exists())
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    if !missing.is_empty() {
        setup_log(&format!("快捷方式未生成: {}", missing.join(" | ")));
    }
    missing.is_empty()
}

fn remove_shortcuts() {
    let _ = std::fs::remove_dir_all(programs_dir().join(APP_NAME));
    let _ = std::fs::remove_file(desktop_dir().join(format!("{}.lnk", APP_NAME)));
}

// ---------------------------------------------------------------------------
// 注册表（卸载信息 + 开机自启）
// ---------------------------------------------------------------------------

fn size_on_disk(dir: &Path) -> u64 {
    let mut total = 0u64;
    fn walk(dir: &Path, total: &mut u64) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, total);
                } else if p.file_name().map(|n| n.to_string_lossy().to_lowercase())
                    != Some(UNINSTALLER.to_lowercase())
                {
                    if let Ok(md) = e.metadata() {
                        *total += md.len();
                    }
                }
            }
        }
    }
    walk(dir, &mut total);
    total
}

// 注册表写入：用 Windows API（UTF-16 原生支持中文），避免 reg.exe 命令行 ANSI 编码乱码
fn reg_set_sz(subkey: &str, name: &str, value: &str) -> bool {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };
    unsafe {
        let sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: HKEY = HKEY::default();
        let r = RegCreateKeyW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(sub.as_ptr()),
            &mut hkey,
        );
        if r.0 != 0 {
            return false;
        }
        let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let val_wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let data: &[u8] = std::slice::from_raw_parts(
            val_wide.as_ptr() as *const u8,
            val_wide.len() * 2,
        );
        let r = RegSetValueExW(
            hkey,
            windows::core::PCWSTR(name_wide.as_ptr()),
            0,
            REG_SZ,
            Some(data),
        );
        let _ = RegCloseKey(hkey);
        r.0 == 0
    }
}

fn reg_set_dword(subkey: &str, name: &str, value: u32) -> bool {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_DWORD,
    };
    unsafe {
        let sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: HKEY = HKEY::default();
        let r = RegCreateKeyW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(sub.as_ptr()),
            &mut hkey,
        );
        if r.0 != 0 {
            return false;
        }
        let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let data: [u8; 4] = value.to_le_bytes();
        let r = RegSetValueExW(
            hkey,
            windows::core::PCWSTR(name_wide.as_ptr()),
            0,
            REG_DWORD,
            Some(&data),
        );
        let _ = RegCloseKey(hkey);
        r.0 == 0
    }
}

fn write_uninstall_key(dir: &Path, exe: &Path) {
    let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}", APP_NAME);
    let un = dir.join(UNINSTALLER);
    let now = chrono::Local::now();
    let install_date = now.format("%Y%m%d").to_string();
    let kb = (size_on_disk(dir) / 1024) as u32;

    let _ = reg_set_sz(&key, "DisplayName", &format!("{} 外设电量监视", APP_NAME));
    let _ = reg_set_sz(&key, "DisplayVersion", VERSION);
    let _ = reg_set_sz(&key, "DisplayIcon", &format!("{},0", exe.to_string_lossy()));
    let _ = reg_set_sz(&key, "Publisher", APP_NAME);
    let _ = reg_set_sz(&key, "InstallLocation", &dir.to_string_lossy());
    let _ = reg_set_sz(&key, "InstallDate", &install_date);
    let _ = reg_set_sz(&key, "UninstallString", &format!("\"{}\"", un.to_string_lossy()));
    let _ = reg_set_sz(&key, "QuietUninstallString", &format!("\"{}\" --silent", un.to_string_lossy()));
    let _ = reg_set_sz(&key, "URLInfoAbout", REPO);
    let _ = reg_set_dword(&key, "NoModify", 1);
    let _ = reg_set_dword(&key, "NoRepair", 1);
    let _ = reg_set_dword(&key, "EstimatedSize", kb);
}

fn write_auto_start(exe: &Path, on: bool) {
    // 清理旧版 Startup 目录的 .vbs
    let legacy = startup_vbs();
    if legacy.exists() {
        let _ = std::fs::remove_file(&legacy);
    }
    let cmd = format!("\"{}\" --no-open", exe.to_string_lossy());
    let run_subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    if on {
        let _ = reg_set_sz(run_subkey, RUN_VALUE, &cmd);
    } else {
        let _ = reg_exe(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);
    }
}

// ---------------------------------------------------------------------------
// 旧版迁移
// ---------------------------------------------------------------------------

/// 1.0 特征文件（app 目录下存在其一即认为是 1.0 的 app 目录）
fn has_v1_marker(app_dir: &Path) -> bool {
    app_dir.join("daemon.js").is_file() || app_dir.join("battery.js").is_file()
}

/// 迁移候选源：同目录覆盖升级 → 1.0 默认安装位置 → 1.0 旧解包位置
fn legacy_app_candidates(app_dir: &Path) -> Vec<PathBuf> {
    vec![
        app_dir.join("app"),
        default_dir().join("app"),
        legacy_dir().join("app"),
    ]
}

/// 按文件各自回退迁移；已存在的目标文件一律不覆盖。
/// 迁移完成后清理安装目录内带 1.0 特征的 app\ 目录。
fn migrate_from(app_dir: &Path, candidates: &[PathBuf]) -> Vec<String> {
    let mut moved = Vec::new();

    // config.json：目标不存在时，从第一个包含该文件的候选源复制
    let cfg_dst = app_dir.join("config.json");
    if !cfg_dst.exists() {
        if let Some(src) = candidates.iter().find(|c| c.join("config.json").is_file()) {
            if std::fs::copy(src.join("config.json"), &cfg_dst).is_ok() {
                moved.push("config.json".to_string());
            }
        }
    }

    // data\history.jsonl：目标不存在或 0 字节时迁移
    let hist_dst = app_dir.join("data").join("history.jsonl");
    let hist_empty = !hist_dst.exists()
        || std::fs::metadata(&hist_dst)
            .map(|m| m.len() == 0)
            .unwrap_or(true);
    if hist_empty {
        if let Some(src) = candidates
            .iter()
            .find(|c| c.join("data").join("history.jsonl").is_file())
        {
            if let Some(parent) = hist_dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(src.join("data").join("history.jsonl"), &hist_dst).is_ok() {
                moved.push("data/history.jsonl".to_string());
            }
        }
    }

    // 仅清理安装目录自身的 app\，且必须含 1.0 特征文件
    let same_app = app_dir.join("app");
    if same_app.is_dir() && has_v1_marker(&same_app) {
        let _ = std::fs::remove_dir_all(&same_app);
    }

    moved
}

fn migrate_legacy(app_dir: &Path) -> Vec<String> {
    migrate_from(app_dir, &legacy_app_candidates(app_dir))
}

// ---------------------------------------------------------------------------
// 安装 / 卸载 状态（供向导页面轮询）
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct WizardState {
    pub pct: i32,
    pub msg: String,
    pub done: bool,
    pub error: Option<String>,
    pub result: Option<serde_json::Value>,
}

impl WizardState {
    pub fn new() -> Self {
        WizardState {
            pct: 0,
            msg: String::new(),
            done: false,
            error: None,
            result: None,
        }
    }
}

pub type SharedState = Arc<Mutex<WizardState>>;

fn step(state: &SharedState, pct: i32, msg: &str) {
    let mut s = state.lock().unwrap();
    s.pct = pct;
    s.msg = msg.to_string();
    setup_log(&format!("[{}%] {}", pct, msg));
}

// ---------------------------------------------------------------------------
// 停止正在运行的程序
// ---------------------------------------------------------------------------

fn stop_running(dir: &Path) {
    // 结束正在运行的主程序（守护进程无 HTTP 端口，直接 taskkill）
    let self_name = current_exe()
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if self_name != format!("{}.exe", APP_NAME.to_lowercase()) {
        let _ = Command::new("taskkill")
            .args(["/IM", &format!("{}.exe", APP_NAME), "/F"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = dir; // 保留参数以兼容调用签名
    std::thread::sleep(std::time::Duration::from_millis(500));
}

// ---------------------------------------------------------------------------
// 安装
// ---------------------------------------------------------------------------

pub fn do_install(state: &SharedState, opts: &InstallOpts) -> bool {
    let dir = PathBuf::from(&opts.dir);
    let exe = dir.join(format!("{}.exe", APP_NAME));
    let un = dir.join(UNINSTALLER);
    let self_exe = current_exe();

    let mut st = state.lock().unwrap();
    st.done = false;
    st.error = None;
    st.result = None;
    drop(st);

    // 安装过程中，向导进程的 app_dir 结构：主程序本身就是一个文件，无需展开
    // 直接复制自身即可
    let install = || -> Result<(PathBuf, Vec<String>), String> {
        step(state, 4, "准备安装目录");
        stop_running(&dir);
        if std::fs::create_dir_all(&dir).is_err() {
            return Err("无法创建安装目录".to_string());
        }

        step(state, 12, "写入主程序");
        let same = {
            let a = std::fs::canonicalize(&exe).unwrap_or(exe.clone());
            let b = std::fs::canonicalize(&self_exe).unwrap_or(self_exe.clone());
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        };
        if !same {
            let _ = std::fs::remove_file(&exe);
            if std::fs::copy(&self_exe, &exe).is_err() {
                return Err("写入主程序失败".to_string());
            }
        }

        step(state, 22, "生成卸载程序");
        let _ = std::fs::remove_file(&un);
        // 优先硬链接（省空间），失败则复制
        if std::fs::hard_link(&exe, &un).is_err() {
            if std::fs::copy(&exe, &un).is_err() {
                setup_log("卸载程序生成失败");
            }
        }

        step(state, 30, "写入图标");
        // 图标：运行时由 icongen 写出，这里预写一份供快捷方式指向
        let ico = dir.join("battery.ico");
        let _ = std::fs::write(&ico, ICO_BYTES);

        step(state, 50, "迁移旧版数据");
        let moved = migrate_legacy(&dir);
        if !moved.is_empty() {
            setup_log(&format!("已迁移旧版数据: {}", moved.join(", ")));
        }

        step(state, 56, "写入默认配置");
        // 迁移之后再写默认配置，避免覆盖刚迁移来的 1.0 配置；键名与 Config 一致（snake_case）
        let cfg_path = dir.join("config.json");
        if !cfg_path.exists() {
            let default_cfg = crate::types::Config::default();
            let _ = std::fs::write(
                &cfg_path,
                serde_json::to_string_pretty(&default_cfg).unwrap_or_default(),
            );
        }

        step(state, 72, "创建快捷方式");
        write_shortcuts(&dir, &exe, opts.desktop);

        step(state, 82, "注册卸载信息");
        write_uninstall_key(&dir, &exe);

        step(state, 90, if opts.auto_start { "开启开机自启" } else { "关闭开机自启" });
        write_auto_start(&exe, opts.auto_start);

        step(state, 95, "写入安装信息");
        let info = InstallInfo {
            app: APP_NAME.to_string(),
            version: VERSION.to_string(),
            installed_at: chrono::Local::now().to_rfc3339(),
            build: VERSION.to_string(),
        };
        let _ = std::fs::write(
            dir.join(MARKER),
            serde_json::to_string_pretty(&info).unwrap(),
        );

        if opts.launch_after {
            step(state, 98, "启动程序");
            let _ = Command::new(&exe)
                .current_dir(&dir)
                .creation_flags(0x0800_0000)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }

        step(state, 100, "安装完成");
        Ok((dir, moved))
    };

    match install() {
        Ok((dir, moved)) => {
            let mut st = state.lock().unwrap();
            st.result = Some(serde_json::json!({
                "dir": dir.to_string_lossy(),
                "version": VERSION,
                "migrated": moved,
            }));
            st.done = true;
            setup_log(&format!("安装完成 → {}", dir.to_string_lossy()));
            true
        }
        Err(e) => {
            let mut st = state.lock().unwrap();
            st.error = Some(e.clone());
            setup_log(&format!("安装失败: {}", e));
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 卸载
// ---------------------------------------------------------------------------

fn cleanup_script_body(dir: &Path, keep_data: bool) -> Vec<String> {
    let dir_str = dir.to_string_lossy();
    if keep_data {
        // 保留 config.json 与 data\，只删程序文件
        vec![
            "@echo off".to_string(),
            "ping -n 4 127.0.0.1 >nul".to_string(),
            format!("del /f /q \"{}\\BatteryMonitor.exe\" \"{}\\Uninstall.exe\" \"{}\\install.json\" \"{}\\battery.ico\" >nul 2>&1", dir_str, dir_str, dir_str, dir_str),
            "del /f /q \"%~f0\" >nul 2>&1".to_string(),
        ]
    } else {
        vec![
            "@echo off".to_string(),
            "ping -n 4 127.0.0.1 >nul".to_string(),
            format!("rd /s /q \"{}\" >nul 2>&1", dir_str),
            format!("if exist \"{}\" (ping -n 4 127.0.0.1 >nul & rd /s /q \"{}\" >nul 2>&1)", dir_str, dir_str),
            "del /f /q \"%~f0\" >nul 2>&1".to_string(),
        ]
    }
}

fn schedule_cleanup(dir: &Path, keep_data: bool) -> bool {
    let bat = tmp_dir().join(format!("bm-uninstall-{}.bat", std::process::id()));
    let dir_str = dir.to_string_lossy();
    let body = cleanup_script_body(dir, keep_data);
    let content = body.join("\r\n") + "\r\n";
    if std::fs::write(&bat, content).is_err() {
        return false;
    }
    let r = Command::new("cmd")
        .args(["/c", &bat.to_string_lossy(), &dir_str])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if r.is_ok() {
        setup_log(&format!("已派发清理脚本: {} → {}", bat.to_string_lossy(), dir_str));
        true
    } else {
        false
    }
}

pub fn do_uninstall(state: &SharedState, dir: &Path, keep_data: bool) -> bool {
    let mut st = state.lock().unwrap();
    st.done = false;
    st.error = None;
    st.result = None;
    drop(st);

    let uninstall = || -> Result<(), String> {
        step(state, 8, "停止正在运行的程序");
        stop_running(dir);

        step(state, 28, "移除开机自启");
        let legacy = startup_vbs();
        if legacy.exists() {
            let _ = std::fs::remove_file(&legacy);
        }
        let _ = reg_exe(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);

        step(state, 45, "移除快捷方式");
        remove_shortcuts();

        step(state, 62, "清除注册表信息");
        let key = format!("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}", APP_NAME);
        let _ = reg_exe(&["delete", &key, "/f"]);

        step(state, 80, "删除程序文件");
        if keep_data {
            // 保留数据时顺带清理安装目录内 1.0 残留的 app\（仅带 1.0 特征才删）
            let legacy_app = dir.join("app");
            if legacy_app.is_dir() && has_v1_marker(&legacy_app) {
                let _ = std::fs::remove_dir_all(&legacy_app);
            }
        }
        if !schedule_cleanup(dir, keep_data) {
            return Err("无法启动清理进程".to_string());
        }

        step(state, 100, if keep_data { "已卸载，电量历史已保留" } else { "卸载完成" });
        Ok(())
    };

    match uninstall() {
        Ok(()) => {
            let mut st = state.lock().unwrap();
            st.result = Some(serde_json::json!({
                "dir": dir.to_string_lossy(),
                "keepData": keep_data,
            }));
            st.done = true;
            setup_log(&format!("卸载完成 {} keepData={}", dir.to_string_lossy(), keep_data));
            true
        }
        Err(e) => {
            let mut st = state.lock().unwrap();
            st.error = Some(e.clone());
            setup_log(&format!("卸载失败: {}", e));
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 命令行参数解析
// ---------------------------------------------------------------------------

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| {
        let s = a.to_lowercase();
        s == name || s.starts_with(&format!("{}=", name))
    })
}

fn opt_val(args: &[String], name: &str) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        let s = a.to_lowercase();
        if s == name {
            return args.get(i + 1).cloned();
        }
        if s.starts_with(&format!("{}=", name)) {
            return Some(a[name.len() + 1..].to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 向导（原生 Win32 窗口）
// ---------------------------------------------------------------------------

pub struct InstallOpts {
    pub dir: String,
    pub desktop: bool,
    pub auto_start: bool,
    pub launch_after: bool,
}

pub fn serve_wizard(kind: &str, opts: InstallOpts) {
    let state: SharedState = Arc::new(Mutex::new(WizardState::new()));
    let wk = if kind == "install" {
        crate::wizard::WizardKind::Install
    } else {
        crate::wizard::WizardKind::Uninstall
    };
    crate::wizard::run_wizard(wk, opts, state);
}

// ---------------------------------------------------------------------------
// 角色判定 & 入口
// ---------------------------------------------------------------------------

pub enum Role {
    Install,
    Uninstall,
    Run,
}

/// 判定当前二进制应扮演的角色
pub fn pick_role(args: &[String]) -> Role {
    let self_name = current_exe()
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let self_dir = current_exe()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    if self_name.starts_with("uninstall") || has_flag(args, "--uninstall") {
        return Role::Uninstall;
    }
    if has_flag(args, "--install") || has_flag(args, "--setup") {
        return Role::Install;
    }
    // 已安装目录（有 install.json）→ 主程序运行
    if is_installed(&self_dir) {
        return Role::Run;
    }
    // 从下载目录双击 → 安装向导
    Role::Install
}

/// 入口：根据角色分发
pub fn entry(args: &[String]) -> bool {
    let role = pick_role(args);
    let self_dir = current_exe()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    match role {
        Role::Uninstall => {
            let silent = has_flag(args, "--silent");
            let keep_data = has_flag(args, "--keep-data");
            if silent {
                let state: SharedState = Arc::new(Mutex::new(WizardState::new()));
                let ok = do_uninstall(&state, &self_dir, keep_data);
                std::thread::sleep(std::time::Duration::from_millis(300));
                std::process::exit(if ok { 0 } else { 1 });
            }
            serve_wizard("uninstall", InstallOpts {
                dir: self_dir.to_string_lossy().to_string(),
                desktop: false,
                auto_start: false,
                launch_after: false,
            });
            false
        }
        Role::Install => {
            let opts = InstallOpts {
                dir: opt_val(args, "--dir").unwrap_or_else(|| default_dir().to_string_lossy().to_string()),
                desktop: !has_flag(args, "--no-desktop"),
                auto_start: !has_flag(args, "--no-autostart"),
                launch_after: !has_flag(args, "--no-launch"),
            };
            if has_flag(args, "--silent") {
                let state: SharedState = Arc::new(Mutex::new(WizardState::new()));
                let ok = do_install(&state, &opts);
                std::thread::sleep(std::time::Duration::from_millis(300));
                std::process::exit(if ok { 0 } else { 1 });
            }
            serve_wizard("install", opts);
            false
        }
        Role::Run => true, // 交给 main 的守护进程逻辑
    }
}

// 供 main.rs 使用：判断是否需要安装/卸载角色
pub fn should_run_daemon(args: &[String]) -> bool {
    entry(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "bm-test-{}-{}-{}",
            std::process::id(),
            name,
            chrono::Local::now().timestamp_millis()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn default_config_roundtrip_uses_snake_case_and_loads() {
        let dir = tmp_dir("cfg");
        let cfg = crate::types::Config::default();
        std::fs::write(
            dir.join("config.json"),
            serde_json::to_string_pretty(&cfg).unwrap(),
        )
        .unwrap();
        let loaded = crate::config::load_config(&dir);
        assert_eq!(loaded.poll_ms, 60000);
        assert_eq!(loaded.low_threshold, 20);
        assert_eq!(loaded.history_days, 30);
        assert!(!loaded.auto_open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_per_file_fallback_prefers_order_and_keeps_existing() {
        let root = tmp_dir("mig");
        let app_dir = root.join("app");
        std::fs::create_dir_all(app_dir.join("data")).unwrap();
        let cand1 = root.join("c1");
        let cand2 = root.join("c2");
        std::fs::create_dir_all(cand1.join("data")).unwrap();
        std::fs::create_dir_all(cand2.join("data")).unwrap();
        std::fs::write(cand1.join("config.json"), "{\"lowThreshold\":15}").unwrap();
        std::fs::write(cand2.join("config.json"), "{\"lowThreshold\":90}").unwrap();
        // cand1 没有 history，应回退到 cand2
        std::fs::write(cand2.join("data").join("history.jsonl"), "{\"t\":1,\"ok\":1,\"b\":50}\n").unwrap();

        let moved = migrate_from(&app_dir, &[cand1.clone(), cand2.clone()]);
        assert!(moved.contains(&"config.json".to_string()));
        assert!(moved.contains(&"data/history.jsonl".to_string()));
        let cfg = std::fs::read_to_string(app_dir.join("config.json")).unwrap();
        assert!(cfg.contains("15"));
        let hist = std::fs::read_to_string(app_dir.join("data").join("history.jsonl")).unwrap();
        assert!(hist.contains("\"b\":50"));

        // 再次迁移不应覆盖已存在的非空目标
        std::fs::write(cand1.join("config.json"), "{\"lowThreshold\":33}").unwrap();
        let moved2 = migrate_from(&app_dir, &[cand1.clone(), cand2.clone()]);
        assert!(moved2.is_empty());
        let cfg2 = std::fs::read_to_string(app_dir.join("config.json")).unwrap();
        assert!(cfg2.contains("15"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_empty_history_target_is_filled_and_v1_app_cleaned() {
        let root = tmp_dir("mig2");
        let app_dir = root.join("app");
        std::fs::create_dir_all(app_dir.join("data")).unwrap();
        std::fs::create_dir_all(app_dir.join("app")).unwrap();
        std::fs::write(app_dir.join("app").join("daemon.js"), "// v1").unwrap();
        std::fs::write(app_dir.join("data").join("history.jsonl"), "").unwrap();
        let cand = root.join("cand");
        std::fs::create_dir_all(cand.join("data")).unwrap();
        std::fs::write(cand.join("data").join("history.jsonl"), "{\"t\":2,\"ok\":1,\"b\":60}\n").unwrap();

        let moved = migrate_from(&app_dir, &[cand]);
        assert_eq!(moved, vec!["data/history.jsonl".to_string()]);
        assert!(!app_dir.join("app").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_script_keep_data_keeps_config_and_data() {
        let dir = Path::new("C:\\Test\\BatteryMonitor");
        let keep = cleanup_script_body(dir, true).join("\r\n");
        assert!(keep.contains("BatteryMonitor.exe"));
        assert!(!keep.contains("config.json"));
        assert!(!keep.contains("rd /s /q"));
        let clean = cleanup_script_body(dir, false).join("\r\n");
        assert!(clean.contains("rd /s /q"));
    }
}
