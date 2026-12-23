//! 系统托盘（Shell_NotifyIcon），左键弹卡片 / 右键菜单 / 气泡通知
//!
//! 移植自 tray-worker.js：隐藏窗口 + Shell_NotifyIconW + 消息循环。
//! 左键 → 事件回调（弹卡片），右键 → 原生 TrackPopupMenu。

use std::sync::mpsc::{Receiver, Sender};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_APP_TRAY: u32 = 0x8001;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;

#[derive(Clone)]
pub struct TrayItem {
    pub title: String,
    pub enabled: bool,
    pub checked: bool,
    pub separator: bool,
}

/// 托盘事件（通过 channel 回传主线程）
pub enum TrayEvent {
    LeftClick,
    Menu(String),
}

pub struct Tray {
    pub sender: Sender<TrayEvent>,
    // 控制消息
    ctrl_tx: Sender<TrayCmd>,
}

enum TrayCmd {
    Update(Vec<TrayItem>, String, String), // items, tooltip, icon_path
    Quit,
}

impl Tray {
    pub fn new(icon_path: String, tooltip: String, _items: Vec<TrayItem>) -> (Self, Receiver<TrayEvent>) {
        let (evt_tx, evt_rx) = std::sync::mpsc::channel();
        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel::<TrayCmd>();

        let thread = std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tray_thread_main(icon_path, tooltip, ctrl_rx);
            }));
            if let Err(e) = result {
                let msg = if let Some(s) = e.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = e.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown".to_string()
                };
                crate::logger::log(&format!("[托盘] 线程 panic: {}", msg));
            }
        });
        let _ = thread;

        (
            Tray {
                sender: evt_tx,
                ctrl_tx,
            },
            evt_rx,
        )
    }

    pub fn update(&self, items: Vec<TrayItem>, tooltip: String, icon_path: String) {
        let _ = self.ctrl_tx.send(TrayCmd::Update(items, tooltip, icon_path));
    }

    pub fn close(&self) {
        let _ = self.ctrl_tx.send(TrayCmd::Quit);
    }
}

fn tray_thread_main(
    icon_path: String,
    tooltip: String,
    ctrl_rx: Receiver<TrayCmd>,
) {
    unsafe {
        // 注册窗口类
        let hmodule = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);

        let wndproc: WNDPROC = Some(tray_wndproc);
        let class_name = w!("BMTrayWnd");

        let wc = WNDCLASSW {
            lpfnWndProc: wndproc,
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // 窗口类可能已注册（同进程重建），失败属预期
        RegisterClassW(&wc);

        // 创建隐藏窗口
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("BatteryMonitorTray"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        );
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(_) => return,
        };

        // Shell_NotifyIcon 添加
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            ..Default::default()
        };
        // 设置图标
        let icon_path_wide: Vec<u16> = icon_path.encode_utf16().chain(std::iter::once(0)).collect();
        let hicon_res = LoadImageW(
            None,
            PCWSTR(icon_path_wide.as_ptr()),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE,
        );
        let mut hicon_handle: Option<HICON> = None;
        if let Ok(h) = hicon_res {
            nid.hIcon = HICON(h.0);
            hicon_handle = Some(HICON(h.0));
        }
        // 设置 tooltip
        let tip: Vec<u16> = tooltip
            .encode_utf16()
            .take(127)
            .chain(std::iter::once(0))
            .collect();
        nid.szTip[..tip.len().min(128)].copy_from_slice(&tip[..tip.len().min(128)]);

        let _ = Shell_NotifyIconW(NIM_ADD, &nid);

        let mut tooltip = tooltip;
        let mut current_icon = icon_path;

        // 消息循环
        let mut msg = MSG::default();
        loop {
            // 处理控制消息
            match ctrl_rx.try_recv() {
                Ok(TrayCmd::Update(_new_items, new_tooltip, new_icon)) => {
                    // 更新 tooltip
                    if new_tooltip != tooltip {
                        tooltip = new_tooltip;
                        let tip: Vec<u16> = tooltip
                            .encode_utf16()
                            .take(127)
                            .chain(std::iter::once(0))
                            .collect();
                        nid.szTip = [0; 128];
                        nid.szTip[..tip.len().min(128)].copy_from_slice(&tip[..tip.len().min(128)]);
                        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                    }
                    // 更新图标（仅在图标文件变化时重载）
                    if !new_icon.is_empty() && new_icon != current_icon {
                        let icon_wide: Vec<u16> =
                            new_icon.encode_utf16().chain(std::iter::once(0)).collect();
                        if let Ok(h) = LoadImageW(
                            None,
                            PCWSTR(icon_wide.as_ptr()),
                            IMAGE_ICON,
                            0,
                            0,
                            LR_LOADFROMFILE,
                        ) {
                            if let Some(old) = hicon_handle.take() {
                                let _ = DestroyIcon(old);
                            }
                            nid.hIcon = HICON(h.0);
                            hicon_handle = Some(HICON(h.0));
                            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                            current_icon = new_icon;
                        }
                    }
                }
                Ok(TrayCmd::Quit) => {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    let _ = DestroyWindow(hwnd);
                    break;
                }
                Err(_) => {}
            }

            // 泵消息（非阻塞）
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // 清理
        if let Some(h) = hicon_handle {
            let _ = DestroyIcon(h);
        }
        let _ = UnregisterClassW(class_name, hinstance);
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP_TRAY {
        let mouse = (lparam.0 as u32) & 0xFFFF_FFFF;
        if mouse == WM_LBUTTONUP {
            // 左键 → 通过全局 channel 回传
            if let Some(tx) = TRAY_EVT_TX.get() {
                let _ = tx.send(TrayEvent::LeftClick);
            }
        } else if mouse == WM_RBUTTONUP {
            show_menu(hwnd);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// 全局事件发送器（wndproc 回调里使用）
static TRAY_EVT_TX: std::sync::OnceLock<Sender<TrayEvent>> = std::sync::OnceLock::new();
static TRAY_ITEMS: std::sync::OnceLock<std::sync::Mutex<Vec<TrayItem>>> = std::sync::OnceLock::new();

fn show_menu(hwnd: HWND) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        let menu = CreatePopupMenu().unwrap_or_default();
        if menu.is_invalid() {
            return;
        }

        // 菜单项
        let mut id = 1usize;
        let mut id_title: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
        if let Some(items) = TRAY_ITEMS.get() {
            let items = items.lock().unwrap();
            for it in items.iter() {
                if it.separator {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                    continue;
                }
                let mut flags = MF_STRING;
                if !it.enabled {
                    flags |= MF_GRAYED;
                }
                if it.checked {
                    flags |= MF_CHECKED;
                }
                let title: Vec<u16> = it.title.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = AppendMenuW(menu, flags, id, PCWSTR(title.as_ptr()));
                id_title.insert(id, it.title.clone());
                id += 1;
            }
        }

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        let cmd_id = cmd.0 as usize;
        if cmd_id != 0 {
            if let Some(title) = id_title.get(&cmd_id) {
                if let Some(tx) = TRAY_EVT_TX.get() {
                    let _ = tx.send(TrayEvent::Menu(title.clone()));
                }
            }
        }
    }
}

/// 设置全局托盘状态（线程启动时调用）
pub fn set_tray_globals(evt_tx: Sender<TrayEvent>, items: Vec<TrayItem>) {
    let _ = TRAY_EVT_TX.set(evt_tx);
    let _ = TRAY_ITEMS.set(std::sync::Mutex::new(items));
}

/// 更新托盘菜单项（供 show_menu 使用）
pub fn update_tray_items(items: Vec<TrayItem>) {
    if let Some(m) = TRAY_ITEMS.get() {
        let mut guard = m.lock().unwrap();
        *guard = items;
    }
}
