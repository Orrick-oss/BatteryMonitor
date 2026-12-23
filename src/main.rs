#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! BatteryMonitor 2.0（Rust 重写版）入口
//!
//! 常驻服务：轮询多设备电量 → 历史(JSONL) → 原生主窗口 → 托盘 → 低电提醒 → 悬浮卡片
//! 完全去网页化：不再依赖浏览器/HTTP，状态展示走原生 Win32 窗口。

mod config;
mod daemon;
mod history;
mod hovercard;
mod icongen;
mod icontray;
mod installer;
mod logger;
mod protocol;
mod startup;
mod toast;
mod tray;
mod types;
mod ui;
mod window;
mod wizard;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use daemon::{Daemon, SharedDaemon};
use logger::{init_logger, log};
use toast::register_aumid;

/// 单实例防护：通过命名互斥量检测是否已有实例在运行
fn acquire_single_instance() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = "BatteryMonitor_SingleInstance_Mutex"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
        match handle {
            Ok(h) if !h.is_invalid() => {
                let last_error = GetLastError();
                if last_error == ERROR_ALREADY_EXISTS {
                    // 已有实例在运行，关闭句柄并退出
                    use windows::Win32::Foundation::CloseHandle;
                    let _ = CloseHandle(h);
                    return false;
                }
                // HANDLE 不实现 Drop，句柄由进程持有直到退出，互斥量随之保持占用
                true
            }
            _ => {
                // 创建失败时放行（不阻塞启动）
                true
            }
        }
    }
}

fn main() {
    // 解析命令行参数
    let args: Vec<String> = std::env::args().collect();

    // 角色分发：安装向导 / 卸载 / 守护进程
    if !installer::should_run_daemon(&args) {
        // 已进入安装/卸载向导（内部会自己退出）
        return;
    }

    // 单实例防护：已有实例运行时，直接退出（避免多托盘/多轮询）
    if !acquire_single_instance() {
        log("检测到已有实例在运行，本实例退出");
        return;
    }

    let no_tray = args.iter().any(|a| a == "--no-tray");
    let open = args.iter().any(|a| a == "--open");
    let no_open = args.iter().any(|a| a == "--no-open");
    let show_card = args.iter().any(|a| a == "--card");

    // 确定 app 目录（源码运行 vs 安装运行）
    let app_dir = match std::env::var("BM_APP_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    // 日志
    let data_dir = app_dir.join("data");
    let _ = std::fs::create_dir_all(&data_dir);
    init_logger(data_dir.join("daemon.log"));

    let version = std::env::var("BM_VERSION").unwrap_or_else(|_| "2.0.0".to_string());

    log(&format!("daemon 启动 v{} pid={}", version, std::process::id()));

    // 注册 AUMID（通知中心来源显示 BatteryMonitor）
    register_aumid();

    // 开机自启状态
    let exe_path = std::env::current_exe()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_default();
    startup::refresh_auto_start(&exe_path);

    // 初始化守护进程
    let daemon: SharedDaemon = Arc::new(Mutex::new(Daemon::new(app_dir.clone())));

    // 原生主窗口（替代原网页状态页）
    let main_window = window::MainWindow::new(daemon.clone());

    // 悬浮卡片
    let card_win = main_window.clone();
    let open_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        card_win.show();
    });
    let card = hovercard::HoverCard::new(open_cb);

    // 托盘
    let mut tray_handle: Option<tray::Tray> = None;
    let mut tray_rx: Option<std::sync::mpsc::Receiver<tray::TrayEvent>> = None;

    if !no_tray {
        let icon_path = icongen::tray_icon_path();
        let (tooltip, items) = build_tray_data(&daemon);
        let (t, rx) = tray::Tray::new(icon_path, tooltip, items);
        tray::set_tray_globals(t.sender.clone(), build_tray_items(&daemon));
        tray_handle = Some(t);
        tray_rx = Some(rx);
    }

    // 首次轮询：窗口/卡片/托盘线程就绪后执行一次 HID 查询，保证首屏就有数据
    {
        let results = crate::protocol::query_all();
        let dark = startup::detect_dark_theme();
        let auto_start_on = startup::AUTO_START_ON.load(std::sync::atomic::Ordering::SeqCst);
        let mut d = daemon.lock().unwrap();
        d.apply_results(results, "boot");
        d.dark_theme = dark;
        d.auto_start_on = auto_start_on;
    }

    // 更新卡片数据 + 托盘
    update_card_data(&daemon, &card);
    if let Some(t) = tray_handle.as_ref() {
        update_tray(&daemon, t);
    }

    // 自动打开主窗口
    let auto_open = daemon.lock().unwrap().cfg.auto_open;
    if (auto_open || open) && !no_open {
        main_window.show();
    }
    if show_card {
        card.show();
    }

    // 后台轮询线程：HID 查询不持 daemon 锁，结果回主线程后短暂加锁落库
    let (trig_tx, trig_rx) = std::sync::mpsc::channel::<String>();
    let (poll_done_tx, poll_done_rx) = std::sync::mpsc::channel::<()>();
    {
        let d = daemon.clone();
        std::thread::spawn(move || poll_loop(d, trig_rx, poll_done_tx));
    }

    // 主循环：托盘事件 + 轮询完成通知
    loop {
        // 处理托盘事件
        if let Some(rx) = tray_rx.as_ref() {
            match rx.try_recv() {
                Ok(tray::TrayEvent::LeftClick) => {
                    log("[托盘] 收到左键事件 → 切换卡片");
                    card.toggle();
                }
                Ok(tray::TrayEvent::Menu(title)) => {
                    if handle_menu(
                        &title,
                        &daemon,
                        &card,
                        &main_window,
                        tray_handle.as_ref(),
                        &trig_tx,
                    ) {
                        break;
                    }
                }
                Err(_) => {}
            }
        }

        // 轮询完成 → 刷新卡片与托盘
        let mut polled = false;
        while poll_done_rx.try_recv().is_ok() {
            polled = true;
        }
        if polled {
            update_card_data(&daemon, &card);
            if let Some(t) = tray_handle.as_ref() {
                update_tray(&daemon, t);
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    // 退出：确保托盘图标已删除、子线程已清理
    log("[退出] 已退出");
    std::process::exit(0);

    // 下面代码理论上不会执行到（主循环无限），但保持结构完整
    #[allow(unreachable_code)]
    {
        let _ = card;
        let _ = tray_handle;
    }
}

/// 后台轮询线程：等触发或到期 → 无锁执行 HID 查询 → 短暂加锁应用结果
fn poll_loop(
    daemon: SharedDaemon,
    trig_rx: std::sync::mpsc::Receiver<String>,
    done_tx: std::sync::mpsc::Sender<()>,
) {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    let mut next = Instant::now() + Duration::from_millis(daemon.lock().unwrap().poll_interval_ms());
    loop {
        let wait = next.saturating_duration_since(Instant::now());
        let trigger = match trig_rx.recv_timeout(wait) {
            Ok(t) => t,
            Err(RecvTimeoutError::Timeout) => "auto".to_string(),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let results = crate::protocol::query_all();
        {
            let mut d = daemon.lock().unwrap();
            d.apply_results(results, &trigger);
        }
        let _ = done_tx.send(());
        let interval = daemon.lock().unwrap().poll_interval_ms();
        next = Instant::now() + Duration::from_millis(interval);
    }
}

fn build_tray_data(daemon: &SharedDaemon) -> (String, Vec<tray::TrayItem>) {
    let d = daemon.lock().unwrap();
    let tooltip = d.tooltip_text();
    let items = build_tray_items_from(&d);
    (tooltip, items)
}

fn build_tray_items(daemon: &SharedDaemon) -> Vec<tray::TrayItem> {
    let d = daemon.lock().unwrap();
    build_tray_items_from(&d)
}

fn build_tray_items_from(d: &Daemon) -> Vec<tray::TrayItem> {
    let mut items = Vec::new();
    // 每台在场设备一行（灰色不可点）
    for ds in d.device_list() {
        if !ds.present {
            continue;
        }
        let title = if ds.ok && ds.battery.is_some() {
            format!(
                "{} · {}  {}%{}",
                ds.kind.label(),
                ds.device,
                ds.battery.unwrap(),
                if ds.charging { " ⚡" } else if ds.full { " 🔋" } else { "" }
            )
        } else {
            format!("{}: {}", if ds.device.is_empty() { &ds.key } else { &ds.device }, ds.error.as_deref().unwrap_or("离线"))
        };
        items.push(tray::TrayItem {
            title,
            enabled: false,
            checked: false,
            separator: false,
        });
    }
    // 开机自启开关
    items.push(tray::TrayItem {
        title: format!("开机自启：{}", if d.auto_start_on { "已开启" } else { "已关闭" }),
        enabled: true,
        checked: d.auto_start_on,
        separator: false,
    });
    // 分隔线
    items.push(tray::TrayItem {
        title: String::new(),
        enabled: false,
        checked: false,
        separator: true,
    });
    // 操作项
    items.push(tray::TrayItem {
        title: "打开主窗口".to_string(),
        enabled: true,
        checked: false,
        separator: false,
    });
    items.push(tray::TrayItem {
        title: "立即刷新".to_string(),
        enabled: true,
        checked: false,
        separator: false,
    });
    items.push(tray::TrayItem {
        title: "打开程序目录".to_string(),
        enabled: true,
        checked: false,
        separator: false,
    });
    items.push(tray::TrayItem {
        title: "退出".to_string(),
        enabled: true,
        checked: false,
        separator: false,
    });
    items
}

fn update_card_data(daemon: &SharedDaemon, card: &hovercard::HoverCard) {
    let d = daemon.lock().unwrap();
    let devices: Vec<types::DeviceState> = d.device_list().into_iter().cloned().collect();
    let low = d.cfg.low_threshold;
    let dark = d.dark_theme;
    card.set_data(devices, low, dark);
}

fn update_tray(daemon: &SharedDaemon, tray: &tray::Tray) {
    let d = daemon.lock().unwrap();
    let tooltip = d.tooltip_text();
    let items = build_tray_items_from(&d);
    let icon_path = tray_icon_for(&d);
    drop(d);
    tray.update(items.clone(), tooltip, icon_path);
    tray::update_tray_items(items);
}

/// 托盘图标：多设备时取最低电量显示数字，颜色按低电阈值分段
fn tray_icon_for(d: &Daemon) -> String {
    let mut lowest: Option<i32> = None;
    for ds in d.device_list() {
        if ds.present && ds.ok {
            if let Some(b) = ds.battery {
                lowest = Some(match lowest {
                    Some(cur) => cur.min(b),
                    None => b,
                });
            }
        }
    }
    match lowest {
        Some(b) => {
            let low = d.cfg.low_threshold;
            let color = if b <= low {
                (220, 38, 38)
            } else if b <= 30 {
                (217, 119, 6)
            } else {
                (22, 163, 74)
            };
            icontray::tray_icon_with_percent(&d.app_dir, b, color)
        }
        None => icongen::tray_icon_path(),
    }
}

fn handle_menu(
    title: &str,
    daemon: &SharedDaemon,
    card: &hovercard::HoverCard,
    main_window: &window::MainWindow,
    tray: Option<&tray::Tray>,
    trig_tx: &std::sync::mpsc::Sender<String>,
) -> bool {
    // 返回 true 表示需要退出主循环
    match title {
        "打开主窗口" => {
            main_window.show();
        }
        "立即刷新" => {
            // 只触发后台轮询，完成后主循环统一刷新卡片/托盘；不弹出主窗口
            let _ = trig_tx.send("manual".to_string());
            let _ = card;
        }
        "打开程序目录" => {
            let d = daemon.lock().unwrap();
            let dir = d.app_dir.clone();
            drop(d);
            installer::open_folder_path(&dir);
        }
        t if t.starts_with("开机自启") => {
            // 切换自启状态
            let exe_path = std::env::current_exe()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default();
            let on = !startup::AUTO_START_ON.load(std::sync::atomic::Ordering::SeqCst);
            startup::set_startup(on, &exe_path);
            {
                let mut d = daemon.lock().unwrap();
                d.auto_start_on = on;
            }
        }
        "退出" => {
            log("[退出] 正在清理并退出");
            // 1. 删除托盘图标（避免图标残留）
            if let Some(t) = tray {
                t.close();
            }
            // 2. 关闭悬浮卡片线程
            card.close();
            // 3. 关闭主窗口线程
            main_window.close();
            // 4. 等子线程删完图标后退出
            std::thread::sleep(std::time::Duration::from_millis(200));
            return true;
        }
        _ => {}
    }
    false
}
