//! 原生主窗口（GDI+ 自绘），替代原来的网页状态页
//!
//! 完全去网页化：电量环、历史走势图（含悬停提示）、低电阈值、
//! 历史保留天数、清理历史等，全部用原生 Win32 窗口承载。
//! 数据从 SharedDaemon（Arc<Mutex<Daemon>>）进程内直接读取，不再走 HTTP。

use std::result::Result::Ok;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::daemon::SharedDaemon;
use crate::types::{DeviceKind, DeviceState, HistoryRecord};
use crate::ui::Gfx;

const WIN_W: i32 = 820;
const STATUS_H: i32 = 36;
const WIN_H: i32 = 756; // 内容区 720 + 底部状态栏 36
const CONTENT_H: i32 = WIN_H - STATUS_H;
const PAD: i32 = 24;
const HEADER_H: i32 = 84;
const CARD_H: i32 = 192;
const CARD_GAP: i32 = 12;
const SETTINGS_H: i32 = 190;
const REFRESH_MS: u64 = 2000;

/// 主题调色板（ARGB）
struct Pal {
    bg: u32,
    card: u32,
    border: u32,
    text: u32,
    sub: u32,
    faint: u32,
    track: u32,
    grid: u32,
    chart_bg: u32,
    chart_line: u32,
    chart_area: u32,
    hover_line: u32,
    green: u32,
    red: u32,
    blue: u32,
    green_bg: u32,
    red_bg: u32,
    blue_bg: u32,
    tooltip_bg: u32,
    tooltip_text: u32,
    danger_bg: u32,
}

fn palette(dark: bool) -> Pal {
    if dark {
        Pal {
            bg: 0xFF0B1220,
            card: 0xFF1E293B,
            border: 0xFF334155,
            text: 0xFFF1F5F9,
            sub: 0xFF94A3B8,
            faint: 0xFF64748B,
            track: 0xFF334155,
            grid: 0xFF2B3B52,
            chart_bg: 0xFF172033,
            chart_line: 0xFF60A5FA,
            chart_area: 0x2660A5FA,
            hover_line: 0xFF64748B,
            green: 0xFF4ADE80,
            red: 0xFFF87171,
            blue: 0xFF60A5FA,
            green_bg: 0x264ADE80,
            red_bg: 0x26F87171,
            blue_bg: 0x2660A5FA,
            tooltip_bg: 0xFFF8FAFC,
            tooltip_text: 0xFF0F172A,
            danger_bg: 0x26F87171,
        }
    } else {
        Pal {
            bg: 0xFFF3F4F6,
            card: 0xFFFFFFFF,
            border: 0xFFE5E7EB,
            text: 0xFF111827,
            sub: 0xFF6B7280,
            faint: 0xFF9CA3AF,
            track: 0xFFE5E7EB,
            grid: 0xFFE8EDF3,
            chart_bg: 0xFFF8FAFC,
            chart_line: 0xFF2563EB,
            chart_area: 0x1F2563EB,
            hover_line: 0xFF94A3B8,
            green: 0xFF16A34A,
            red: 0xFFDC2626,
            blue: 0xFF2563EB,
            green_bg: 0x1F16A34A,
            red_bg: 0x1FDC2626,
            blue_bg: 0x1F2563EB,
            tooltip_bg: 0xFF111827,
            tooltip_text: 0xFFFFFFFF,
            danger_bg: 0x14DC2626,
        }
    }
}

fn device_name(dv: &DeviceState) -> String {
    if !dv.device.trim().is_empty() {
        return dv.device.clone();
    }
    match dv.key.as_str() {
        "mchose" => "迈从设备".to_string(),
        "aula" => "狼蛛设备".to_string(),
        "atk" => "ATK 设备".to_string(),
        other => other.to_string(),
    }
}

/// 状态文案 + 前景色 + 背景色
fn status_style(dv: &DeviceState, pal: &Pal) -> (&'static str, u32, u32) {
    if !dv.linked {
        ("离线", pal.red, pal.red_bg)
    } else if dv.charging {
        ("充电中", pal.blue, pal.blue_bg)
    } else if dv.full {
        ("已充满", pal.green, pal.green_bg)
    } else {
        ("在线", pal.green, pal.green_bg)
    }
}

/// 主窗口
#[derive(Clone)]
pub struct MainWindow {
    ctrl_tx: std::sync::mpsc::Sender<WinCmd>,
}

enum WinCmd {
    Show,
    Quit,
}

impl MainWindow {
    pub fn new(daemon: SharedDaemon) -> Self {
        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel();
        let d = daemon.clone();
        std::thread::spawn(move || {
            window_thread_main(d, ctrl_rx);
        });
        MainWindow { ctrl_tx }
    }

    pub fn show(&self) {
        let _ = self.ctrl_tx.send(WinCmd::Show);
    }
    pub fn close(&self) {
        let _ = self.ctrl_tx.send(WinCmd::Quit);
    }
}

// ---------------------------------------------------------------------------
// 数据快照
// ---------------------------------------------------------------------------

struct Snapshot {
    devices: Vec<DeviceState>,
    history: Vec<HistoryRecord>,
    low_threshold: i32,
    history_days: i32,
    last_try: Option<u64>,
    dark_theme: bool,
}

fn take_snapshot(daemon: &SharedDaemon) -> Snapshot {
    let d = daemon.lock().unwrap();
    Snapshot {
        devices: d.device_list().into_iter().cloned().collect(),
        history: d.history.records().to_vec(),
        low_threshold: d.cfg.low_threshold,
        history_days: d.cfg.history_days,
        last_try: d.last_try,
        dark_theme: d.dark_theme,
    }
}

// ---------------------------------------------------------------------------
// 布局区域（点击命中）
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum Action {
    SaveLowThreshold,        // 保存低电阈值
    SaveHistoryDays,         // 保存历史天数
    ClearHistory,            // 清理历史
    OpenFolder,              // 打开程序目录
}

struct Region {
    rect: RECT,
    action: Action,
}

// ---------------------------------------------------------------------------
// 窗口状态
// ---------------------------------------------------------------------------

struct WinState {
    daemon: SharedDaemon,
    visible: bool,
    snapshot: Option<Snapshot>,
    regions: Vec<Region>,
    // 编辑中的输入框
    editing: Option<Editing>,
    // 原生 Edit 控件句柄（编辑期间非空）
    edit_hwnd: Option<HWND>,
    edit_rect: RECT,
    // Edit 控件背景 brush（按主题懒创建，销毁时释放）
    edit_brush: Option<HBRUSH>,
    edit_brush_dark: Option<bool>,
    // Edit 控件字体（懒创建，销毁时释放）
    edit_font: Option<HFONT>,
    hover_chart: Option<String>, // 悬停的走势图 key
    hover_pos: (i32, i32),
    chart_rects: Vec<(String, RECT)>, // 各走势图客户区矩形（随绘制更新）
    last_sig: String,
    content_h: i32,
    scroll: i32,
    // 输入框的值缓冲（编辑期间用）
    edit_low: String,
    edit_days: String,
}

struct Editing {
    action: Action,
}

impl WinState {
    fn new(daemon: SharedDaemon) -> Self {
        let snap = take_snapshot(&daemon);
        let mut s = WinState {
            daemon,
            visible: false,
            snapshot: Some(snap),
            regions: Vec::new(),
            editing: None,
            edit_hwnd: None,
            edit_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            edit_brush: None,
            edit_brush_dark: None,
            edit_font: None,
            hover_chart: None,
            hover_pos: (0, 0),
            chart_rects: Vec::new(),
            last_sig: String::new(),
            content_h: 0,
            scroll: 0,
            edit_low: "20".to_string(),
            edit_days: "30".to_string(),
        };
        s.sync_edit_buffers();
        s
    }

    fn sync_edit_buffers(&mut self) {
        if let Some(snap) = &self.snapshot {
            self.edit_low = snap.low_threshold.to_string();
            self.edit_days = snap.history_days.to_string();
        }
    }

    fn refresh(&mut self) -> bool {
        let snap = take_snapshot(&self.daemon);
        let mut sig = format!(
            "{}:{}:{}:{}",
            snap.low_threshold,
            snap.history_days,
            snap.last_try.unwrap_or(0),
            snap.dark_theme
        );
        for d in &snap.devices {
            sig.push_str(&format!(
                "|{}:{}:{}:{}:{}",
                d.key,
                d.battery.unwrap_or(-1),
                d.charging,
                d.linked,
                d.ok
            ));
        }
        // 历史记录长度变化也触发重绘
        sig.push_str(&format!(":h{}", snap.history.len()));
        let changed = sig != self.last_sig;
        self.last_sig = sig;
        self.snapshot = Some(snap);
        changed
    }
}

// ---------------------------------------------------------------------------
// 主线程
// ---------------------------------------------------------------------------

fn window_thread_main(daemon: SharedDaemon, ctrl_rx: std::sync::mpsc::Receiver<WinCmd>) {
    unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: BOOL(0),
            SuppressExternalCodecs: BOOL(0),
        };
        if GdiplusStartup(&mut token, &input, std::ptr::null_mut()).0 != 0 {
            return;
        }

        let hmodule = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);

        let class_name = w!("BatteryMonitorMainWnd");
        let (hicon_big, hicon_small) = load_app_icons();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: hicon_big.unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        // 固定尺寸窗口：不可拉伸/最大化，由客户区 WIN_W×WIN_H 反推外框尺寸
        let style = WINDOW_STYLE(
            WS_OVERLAPPED.0
                | WS_CAPTION.0
                | WS_SYSMENU.0
                | WS_MINIMIZEBOX.0
                | WS_CLIPCHILDREN.0,
        );
        let mut wrect = RECT { left: 0, top: 0, right: WIN_W, bottom: WIN_H };
        let _ = AdjustWindowRectEx(&mut wrect, style, false, WINDOW_EX_STYLE(0));

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("BatteryMonitor - 外设电量监视"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            wrect.right - wrect.left,
            wrect.bottom - wrect.top,
            None,
            None,
            hinstance,
            None,
        );
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(_) => {
                let _ = GdiplusShutdown(token);
                return;
            }
        };
        apply_app_icons(hwnd, hicon_big, hicon_small);

        // 把状态挂到窗口
        let state = Box::new(WinState::new(daemon.clone()));
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        let _ = ShowWindow(hwnd, SW_HIDE);

        let mut last_refresh = std::time::Instant::now();
        let mut running = true;

        while running {
            loop {
                match ctrl_rx.try_recv() {
                    Ok(WinCmd::Show) => {
                        let st = &mut *(state_ptr as *mut WinState);
                        st.visible = true;
                        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                        let _ = SetForegroundWindow(hwnd);
                        st.refresh();
                        invalidate(hwnd);
                    }
                    Ok(WinCmd::Quit) => {
                        running = false;
                        break;
                    }
                    Err(_) => break,
                }
            }
            if !running {
                break;
            }

            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    running = false;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !running {
                break;
            }

            if last_refresh.elapsed().as_millis() >= REFRESH_MS as u128 {
                last_refresh = std::time::Instant::now();
                let st = &mut *(state_ptr as *mut WinState);
                if st.visible && st.refresh() {
                    invalidate(hwnd);
                }
            }

            std::thread::sleep(std::time::Duration::from_millis(30));
        }

        let _ = DestroyWindow(hwnd);
        let _ = GdiplusShutdown(token);
        // 释放状态（含 Edit brush / 字体）
        let state = Box::from_raw(state_ptr as *mut WinState);
        if let Some(b) = state.edit_brush {
            let _ = DeleteObject(b);
        }
        if let Some(f) = state.edit_font {
            let _ = DeleteObject(f);
        }
        drop(state);
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, true);
    }
}

/// 从内嵌图标文件加载大/小两种尺寸的窗口图标
pub(crate) unsafe fn load_app_icons() -> (Option<HICON>, Option<HICON>) {
    let path = crate::icongen::tray_icon_path();
    let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let big = LoadImageW(
        None,
        PCWSTR(w.as_ptr()),
        IMAGE_ICON,
        GetSystemMetrics(SM_CXICON),
        GetSystemMetrics(SM_CYICON),
        LR_LOADFROMFILE,
    )
    .ok()
    .map(|h| HICON(h.0));
    let small = LoadImageW(
        None,
        PCWSTR(w.as_ptr()),
        IMAGE_ICON,
        GetSystemMetrics(SM_CXSMICON),
        GetSystemMetrics(SM_CYSMICON),
        LR_LOADFROMFILE,
    )
    .ok()
    .map(|h| HICON(h.0));
    (big, small)
}

pub(crate) unsafe fn apply_app_icons(hwnd: HWND, big: Option<HICON>, small: Option<HICON>) {
    if let Some(h) = big {
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(h.0 as isize));
    }
    if let Some(h) = small {
        let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(h.0 as isize));
    }
}

// ---------------------------------------------------------------------------
// 窗口过程
// ---------------------------------------------------------------------------

unsafe extern "system" fn main_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_window(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CTLCOLOREDIT => {
            // Edit 控件背景与文字颜色跟随当前主题（与胶囊输入区同色，避免白框突兀）
            let mut result = LRESULT(0);
            if let Some(st) = state_of(hwnd) {
                let dark = st.snapshot.as_ref().map(|s| s.dark_theme).unwrap_or(false);
                let pal = palette(dark);
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let _ = SetTextColor(hdc, COLORREF(c32(pal.text)));
                let _ = SetBkColor(hdc, COLORREF(c32(pal.chart_bg)));
                if st.edit_brush.is_none() || st.edit_brush_dark != Some(dark) {
                    if let Some(old) = st.edit_brush.take() {
                        let _ = DeleteObject(old);
                    }
                    st.edit_brush = Some(CreateSolidBrush(COLORREF(c32(pal.chart_bg))));
                    st.edit_brush_dark = Some(dark);
                }
                if let Some(b) = st.edit_brush {
                    result = LRESULT(b.0 as isize);
                }
            }
            result
        }
        WM_CLOSE => {
            // 关闭 → 隐藏（常驻托盘，不退出）
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Some(st) = state_of(hwnd) {
                st.visible = false;
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(st) = state_of(hwnd) {
                // 命中某个走势图矩形则记录悬停 key 与鼠标位置
                let key = st
                    .chart_rects
                    .iter()
                    .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
                    .map(|(k, _)| k.clone());
                let changed = st.hover_chart != key
                    || (key.is_some() && st.hover_pos != (x, y));
                st.hover_pos = (x, y);
                st.hover_chart = key;
                if changed {
                    invalidate(hwnd);
                }
                // 刷新悬停指针样式
                let cur = if st.hover_chart.is_some() { IDC_CROSS } else { IDC_ARROW };
                if let Ok(hc) = LoadCursorW(None, cur) {
                    let _ = SetCursor(hc);
                }
                // 请求离开消息，离开窗口时清除悬停提示
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(st) = state_of(hwnd) {
                if st.hover_chart.is_some() {
                    st.hover_chart = None;
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(st) = state_of(hwnd) {
                handle_click(st, x, y, hwnd);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            // 输入由原生 Edit 控件处理；若没有 Edit，转发给默认处理
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            // 主窗口不再处理编辑按键；Esc 取消编辑可在此兜底
            if wparam.0 as u32 == 0x1B {
                if let Some(st) = state_of(hwnd) {
                    if st.edit_hwnd.is_some() {
                        // 取消编辑：销毁 Edit，不提交
                        st.editing = None;
                        st.destroy_edit_without_commit(hwnd);
                        invalidate(hwnd);
                        return LRESULT(0);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => handle_command(hwnd, wparam, lparam),
        WM_MOUSEWHEEL => {
            let delta = (wparam.0 >> 16) as i16 as i32;
            if let Some(st) = state_of(hwnd) {
                // 编辑状态下滚轮会错位，先提交当前编辑
                if st.edit_hwnd.is_some() {
                    st.destroy_edit(hwnd);
                    if let Some(ed) = st.editing.take() {
                        commit_edit(st, ed.action);
                    }
                }
                st.scroll = (st.scroll - delta / 3).clamp(0, (st.content_h - CONTENT_H).max(0));
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn state_of(hwnd: HWND) -> Option<&'static mut WinState> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if p == 0 {
        return None;
    }
    Some(&mut *(p as *mut WinState))
}

fn handle_click(st: &mut WinState, x: i32, y: i32, hwnd: HWND) {
    // 点击别处：先提交当前编辑（读文本 → 回写 → 销毁 → 提交）
    if st.edit_hwnd.is_some() {
        unsafe {
            st.destroy_edit(hwnd);
        }
        if let Some(ed) = st.editing.take() {
            commit_edit(st, ed.action);
        }
        invalidate(hwnd);
    }

    // 找到命中的区域
    let action = st
        .regions
        .iter()
        .find(|r| x >= r.rect.left && x <= r.rect.right && y >= r.rect.top && y <= r.rect.bottom)
        .map(|r| r.action.clone());
    if let Some(action) = action {
        match action {
            Action::SaveLowThreshold => {
                st.editing = Some(Editing { action: Action::SaveLowThreshold });
            }
            Action::SaveHistoryDays => {
                st.editing = Some(Editing { action: Action::SaveHistoryDays });
            }
            Action::ClearHistory => {
                // 确认弹窗，避免误触清空历史数据
                let confirmed = unsafe {
                    MessageBoxW(
                        None,
                        w!("确定要清空所有电量历史记录吗？此操作不可恢复。"),
                        w!("清理历史记录"),
                        MB_YESNO | MB_ICONWARNING,
                    ) == IDYES
                };
                if confirmed {
                    let mut d = st.daemon.lock().unwrap();
                    d.history.clear();
                    drop(d);
                    st.refresh();
                    crate::logger::log("[窗口] 清理历史记录");
                }
            }
            Action::OpenFolder => {
                let d = st.daemon.lock().unwrap();
                let dir = d.app_dir.clone();
                drop(d);
                crate::installer::open_folder_path(&dir);
            }
        }
        // 如果进入了编辑状态，创建对应的原生 Edit 控件
        if st.editing.is_some() {
            unsafe {
                st.create_edit(hwnd);
            }
        }
    } else {
        st.editing = None;
    }
}

// 处理 Edit 控件的 WM_COMMAND 通知（Enter 提交 / Esc 取消 / 焦点丢失提交）
unsafe fn handle_command(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let code = (wparam.0 >> 16) & 0xFFFF;
    let id = (wparam.0 & 0xFFFF) as u32;

    let Some(st) = state_of(hwnd) else {
        return DefWindowProcW(hwnd, WM_COMMAND, wparam, lparam);
    };

    // 子类化自定义消息：id=1 提交，id=2 取消（code 为 0，lparam 为 Edit 句柄）
    if code == 0 && lparam.0 != 0 && st.edit_hwnd == Some(HWND(lparam.0 as *mut core::ffi::c_void)) {
        match id {
            1 => {
                // Enter → 提交
                let action = st.editing.as_ref().map(|e| e.action.clone());
                st.destroy_edit(hwnd);
                if let Some(a) = action {
                    commit_edit(st, a);
                }
                invalidate(hwnd);
                return LRESULT(0);
            }
            2 => {
                // Esc → 取消
                st.editing = None;
                st.destroy_edit_without_commit(hwnd);
                invalidate(hwnd);
                return LRESULT(0);
            }
            _ => {}
        }
    }

    // 标准 Edit 通知：只处理我们创建的 Edit 控件
    if lparam.0 != 0 && st.edit_hwnd == Some(HWND(lparam.0 as *mut core::ffi::c_void)) {
        // EN_KILLFOCUS = 0x0200：焦点丢失 → 提交
        if code == 0x0200 {
            let action = st.editing.as_ref().map(|e| e.action.clone());
            st.destroy_edit(hwnd);
            if let Some(a) = action {
                commit_edit(st, a);
            }
            invalidate(hwnd);
            return LRESULT(0);
        }
    }

    DefWindowProcW(hwnd, WM_COMMAND, wparam, lparam)
}

/// Edit 子类上下文：记录原窗口过程与父窗口，用于转发消息
struct EditSubclassCtx {
    orig_proc: isize,
    parent: HWND,
}

/// 子类化 Edit 控件：拦截 Enter（提交）与 Esc（取消）
unsafe fn subclass_edit(edit: HWND, parent: HWND) {
    let orig = GetWindowLongPtrW(edit, GWLP_WNDPROC);
    let ctx = Box::new(EditSubclassCtx {
        orig_proc: orig,
        parent,
    });
    let ctx_ptr = Box::into_raw(ctx);
    let _ = SetWindowLongPtrW(edit, GWLP_USERDATA, ctx_ptr as isize);
    let _ = SetWindowLongPtrW(
        edit,
        GWLP_WNDPROC,
        edit_subclass_proc as *const () as usize as isize,
    );
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    let (orig_proc, parent) = if p != 0 {
        let ctx = &*(p as *const EditSubclassCtx);
        (ctx.orig_proc, ctx.parent)
    } else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if key == 0x0D {
                // Enter → 提交：通知父窗口（自定义 id=1）
                let _ = SendMessageW(parent, WM_COMMAND, WPARAM(0x0001), LPARAM(hwnd.0 as isize));
                return LRESULT(0);
            } else if key == 0x1B {
                // Esc → 取消：通知父窗口（自定义 id=2）
                let _ = SendMessageW(parent, WM_COMMAND, WPARAM(0x0002), LPARAM(hwnd.0 as isize));
                return LRESULT(0);
            }
        }
        _ => {}
    }
    // 转发给原窗口过程
    let orig: WNDPROC = std::mem::transmute(orig_proc);
    CallWindowProcW(orig, hwnd, msg, wparam, lparam)
}

impl WinState {
    /// 创建原生 Edit 控件，覆盖到当前编辑项对应的位置
    unsafe fn create_edit(&mut self, parent: HWND) {
        let ed = match &self.editing {
            Some(e) => e,
            None => return,
        };
        // 计算 Edit 控件位置：与对应 region 对齐，内缩 2px 露出圆角胶囊边框
        let base = self
            .regions
            .iter()
            .find(|r| r.action == ed.action)
            .map(|r| r.rect)
            .unwrap_or(RECT { left: PAD + 150, top: 60, right: PAD + 220, bottom: 80 });
        let rect = RECT {
            left: base.left + 2,
            top: base.top + 2,
            right: base.right - 2,
            bottom: base.bottom - 2,
        };

        let initial_text = match &ed.action {
            Action::SaveLowThreshold => self.edit_low.clone(),
            Action::SaveHistoryDays => self.edit_days.clone(),
            _ => String::new(),
        };
        let text_w: Vec<u16> = initial_text.encode_utf16().chain(std::iter::once(0)).collect();

        // 无边框 + 居中数字，与胶囊输入区融为一体
        let style: i32 = ES_NUMBER | ES_AUTOHSCROLL | ES_CENTER;

        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR(text_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | (style as u32)),
            rect.left,
            rect.top,
            (rect.right - rect.left).max(60),
            (rect.bottom - rect.top).max(20),
            parent,
            None,
            GetModuleHandleW(PCWSTR::null()).unwrap_or_default(),
            None,
        );

        if let Ok(h) = edit {
            // 与界面一致的微软雅黑 UI 字体（懒创建）
            if self.edit_font.is_none() {
                self.edit_font = Some(CreateFontW(
                    -16,
                    0,
                    0,
                    0,
                    600,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
                    w!("Microsoft YaHei UI"),
                ));
            }
            if let Some(font) = self.edit_font {
                let _ = SendMessageW(h, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            }
            // 子类化：捕获 Enter（提交）/ Esc（取消）
            subclass_edit(h, parent);
            // 全选已有文本，方便直接覆盖
            let _ = SendMessageW(h, EM_SETSEL, WPARAM(0), LPARAM(-1isize as isize));
            let _ = SetFocus(h);
            self.edit_hwnd = Some(h);
            self.edit_rect = rect;
        } else {
            self.edit_hwnd = None;
        }
    }

    /// 从 Edit 控件读取文本并销毁它，随后提交
    unsafe fn destroy_edit(&mut self, parent: HWND) {
        if let Some(h) = self.edit_hwnd.take() {
            // 读回文本
            let len = GetWindowTextLengthW(h) as usize;
            let mut buf = vec![0u16; len + 1];
            let _ = GetWindowTextW(h, &mut buf);
            let s = String::from_utf16_lossy(&buf[..len]);
            // 回写进编辑缓冲
            if let Some(ed) = &self.editing {
                match &ed.action {
                    Action::SaveLowThreshold => self.edit_low = s.clone(),
                    Action::SaveHistoryDays => self.edit_days = s.clone(),
                    _ => {}
                }
            }
            // 先取消子类化（恢复原窗口过程），再销毁控件，最后释放上下文。
            let ctx_ptr = GetWindowLongPtrW(h, GWLP_USERDATA);
            if ctx_ptr != 0 {
                let ctx = &*(ctx_ptr as *const EditSubclassCtx);
                let _ = SetWindowLongPtrW(h, GWLP_WNDPROC, ctx.orig_proc);
                let _ = SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                let _ = Box::from_raw(ctx_ptr as *mut EditSubclassCtx);
            }
            let _ = DestroyWindow(h);
            let _ = parent;
        }
    }

    /// 取消编辑：仅销毁控件，不回写缓冲、不提交
    unsafe fn destroy_edit_without_commit(&mut self, parent: HWND) {
        if let Some(h) = self.edit_hwnd.take() {
            let ctx_ptr = GetWindowLongPtrW(h, GWLP_USERDATA);
            if ctx_ptr != 0 {
                let ctx = &*(ctx_ptr as *const EditSubclassCtx);
                let _ = SetWindowLongPtrW(h, GWLP_WNDPROC, ctx.orig_proc);
                let _ = SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                let _ = Box::from_raw(ctx_ptr as *mut EditSubclassCtx);
            }
            let _ = DestroyWindow(h);
            let _ = parent;
        }
    }
}

fn commit_edit(st: &mut WinState, action: Action) {
    // 提交即结束编辑状态
    st.editing = None;
    match action {
        Action::SaveLowThreshold => {
            let v = st.edit_low.parse::<i32>().unwrap_or(20).clamp(1, 99);
            let mut d = st.daemon.lock().unwrap();
            d.cfg.low_threshold = v;
            // 重置报警状态
            for ds in d.devices.values_mut() {
                ds.low_alerted = false;
                ds.low_streak = 0;
            }
            d.save_cfg();
            drop(d);
            st.refresh();
        }
        Action::SaveHistoryDays => {
            let v = st.edit_days.parse::<i32>().unwrap_or(30).clamp(1, 365);
            let mut d = st.daemon.lock().unwrap();
            d.cfg.history_days = v;
            d.save_cfg();
            // 立即按新天数清理过期历史
            let days = v.clamp(1, 365);
            d.history.apply_retention(days);
            drop(d);
            st.refresh();
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

fn paint_window(hwnd: HWND) {
    unsafe {
        let st = match state_of(hwnd) {
            Some(s) => s,
            None => return,
        };
        let snap = match &st.snapshot {
            Some(s) => s.clone_snapshot(),
            None => return,
        };
        let dark = snap.dark_theme;
        let pal = palette(dark);

        // 滚动位置不超出内容范围
        st.scroll = st.scroll.clamp(0, (st.content_h - CONTENT_H).max(0));

        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, WIN_W, WIN_H);
        let old = SelectObject(mem_dc, bmp);

        let mut regions: Vec<Region> = Vec::new();
        let mut chart_rects: Vec<(String, RECT)> = Vec::new();
        if let Some(gfx) = Gfx::new(mem_dc, true) {
            gfx.fill_rect(0.0, 0.0, WIN_W as f32, WIN_H as f32, pal.bg);
            let content_h = paint_content(&gfx, &snap, &pal, st, &mut regions, &mut chart_rects);
            st.content_h = content_h;
            paint_status_bar(&gfx, &snap, &pal);
        }
        st.regions = regions;
        st.chart_rects = chart_rects;

        // 复制到窗口
        let _ = BitBlt(hdc, 0, 0, WIN_W, WIN_H, mem_dc, 0, 0, SRCCOPY);

        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

/// 底部状态栏：左侧上次轮询时间，右侧当前各设备电量（名称为次要色，百分比加粗分色）
unsafe fn paint_status_bar(gfx: &Gfx, snap: &Snapshot, pal: &Pal) {
    let y = CONTENT_H as f32;
    gfx.fill_rect(0.0, y, WIN_W as f32, STATUS_H as f32, pal.bg);
    gfx.line(0.0, y + 0.5, WIN_W as f32, y + 0.5, 1.0, pal.border);

    let left = match snap.last_try {
        Some(ms) => chrono::DateTime::from_timestamp_millis(ms as i64)
            .map(|dt| {
                dt.with_timezone(&chrono::Local)
                    .format("上次更新 %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| "等待首次轮询".to_string()),
        None => "等待首次轮询".to_string(),
    };
    gfx.text(
        &left,
        PAD as f32,
        y + 4.0,
        200.0,
        (STATUS_H - 8) as f32,
        11.0,
        false,
        pal.sub,
        StringAlignmentNear,
        StringAlignmentCenter,
    );

    // 右侧：按段排版，数字加粗并使用状态色
    let devices: Vec<&DeviceState> = snap.devices.iter().filter(|d| d.present).collect();
    let mut segs: Vec<(String, u32, bool, f32)> = Vec::new();
    if devices.is_empty() {
        segs.push(("当前电量  暂无设备".to_string(), pal.sub, false, 11.5));
    } else {
        segs.push(("当前电量".to_string(), pal.sub, false, 11.5));
        segs.push(("  ".to_string(), pal.sub, false, 11.5));
        for (i, d) in devices.iter().enumerate() {
            if i > 0 {
                segs.push(("  ·  ".to_string(), pal.faint, false, 11.5));
            }
            let name = device_name(d);
            segs.push((name, pal.sub, false, 11.5));
            if d.ok {
                if let Some(b) = d.battery {
                    let color = if d.charging {
                        pal.blue
                    } else if b <= snap.low_threshold {
                        pal.red
                    } else {
                        pal.green
                    };
                    let suffix = if d.full {
                        " 已充满"
                    } else if d.charging {
                        " 充电中"
                    } else if !d.linked {
                        " 休眠"
                    } else {
                        ""
                    };
                    segs.push((format!(" {}%{}", b, suffix), color, true, 12.5));
                } else {
                    segs.push((" --".to_string(), pal.faint, true, 12.5));
                }
            } else {
                segs.push((" --".to_string(), pal.faint, true, 12.5));
            }
        }
    }

    let avail = (WIN_W - PAD - 200) as f32;
    let mut total = 0.0f32;
    let mut widths: Vec<f32> = Vec::with_capacity(segs.len());
    for (text, _, bold, px) in &segs {
        let (tw, _) = gfx.measure(text, *px, *bold);
        widths.push(tw);
        total += tw;
    }

    if total <= avail {
        let mut x = (WIN_W - PAD) as f32 - total;
        let top = y + 3.0;
        let h = (STATUS_H - 6) as f32;
        for (i, (text, color, bold, px)) in segs.iter().enumerate() {
            gfx.text(
                text,
                x,
                top,
                widths[i] + 8.0,
                h,
                *px,
                *bold,
                *color,
                StringAlignmentNear,
                StringAlignmentCenter,
            );
            x += widths[i];
        }
    } else {
        // 设备名过长时退回单行右对齐 + 省略号
        let right: String = segs.iter().map(|(t, _, _, _)| t.as_str()).collect();
        gfx.text(
            &right,
            200.0,
            y + 4.0,
            avail,
            (STATUS_H - 8) as f32,
            11.0,
            false,
            pal.text,
            StringAlignmentFar,
            StringAlignmentCenter,
        );
    }
}

impl Snapshot {
    fn clone_snapshot(&self) -> Snapshot {
        Snapshot {
            devices: self.devices.clone(),
            history: self.history.clone(),
            low_threshold: self.low_threshold,
            history_days: self.history_days,
            last_try: self.last_try,
            dark_theme: self.dark_theme,
        }
    }
}

// 绘制内容，返回内容总高度，并填充 regions
unsafe fn paint_content(
    gfx: &Gfx,
    snap: &Snapshot,
    pal: &Pal,
    st: &mut WinState,
    regions: &mut Vec<Region>,
    chart_rects: &mut Vec<(String, RECT)>,
) -> i32 {
    let scroll = st.scroll;
    let mut y = -scroll;

    // 顶部标题区
    gfx.text(
        "外设电量监视",
        PAD as f32,
        (y + 22) as f32,
        360.0,
        30.0,
        21.0,
        true,
        pal.text,
        StringAlignmentNear,
        StringAlignmentNear,
    );
    gfx.text(
        "自动轮询 · 数据仅保存在本机",
        PAD as f32,
        (y + 56) as f32,
        420.0,
        18.0,
        12.0,
        false,
        pal.sub,
        StringAlignmentNear,
        StringAlignmentNear,
    );

    let present: Vec<&DeviceState> = snap.devices.iter().filter(|d| d.present).collect();
    let count_text = if present.is_empty() {
        "未检测到设备".to_string()
    } else {
        format!("已发现 {} 台设备", present.len())
    };
    gfx.text(
        &count_text,
        (WIN_W - PAD - 240) as f32,
        (y + 32) as f32,
        240.0,
        18.0,
        12.0,
        false,
        pal.sub,
        StringAlignmentFar,
        StringAlignmentNear,
    );
    y += HEADER_H;

    // 设备卡片
    if present.is_empty() {
        let top = y;
        let x0 = PAD as f32;
        let w = (WIN_W - PAD * 2) as f32;
        gfx.fill_round(x0, top as f32, w, CARD_H as f32, 12.0, pal.card);
        gfx.stroke_round(x0 + 0.5, top as f32 + 0.5, w - 1.0, CARD_H as f32 - 1.0, 12.0, 1.0, pal.border);
        gfx.text(
            "暂未检测到受支持的外设",
            x0,
            (top + 62) as f32,
            w,
            24.0,
            15.0,
            true,
            pal.text,
            StringAlignmentCenter,
            StringAlignmentNear,
        );
        gfx.text(
            "请确认接收器已插入，或将鼠标/键盘切换到 2.4G 模式",
            x0,
            (top + 96) as f32,
            w,
            20.0,
            12.0,
            false,
            pal.sub,
            StringAlignmentCenter,
            StringAlignmentNear,
        );
        y += CARD_H + CARD_GAP;
    }

    let hover_chart = st.hover_chart.clone();
    let hover_pos = st.hover_pos;
    for dv in &present {
        let hover = if hover_chart.as_deref() == Some(dv.key.as_str()) {
            Some(hover_pos)
        } else {
            None
        };
        paint_device_card(gfx, dv, snap, pal, y, chart_rects, hover);
        y += CARD_H + CARD_GAP;
    }

    // 设置区
    paint_settings(gfx, snap, pal, st, y, regions);
    y += SETTINGS_H;

    y + 24 + scroll
}

// 设备卡片（圆环 + 信息 + 走势图）
#[allow(clippy::too_many_arguments)]
unsafe fn paint_device_card(
    gfx: &Gfx,
    dv: &DeviceState,
    snap: &Snapshot,
    pal: &Pal,
    top: i32,
    chart_rects: &mut Vec<(String, RECT)>,
    hover: Option<(i32, i32)>,
) {
    let x0 = PAD;
    let x1 = WIN_W - PAD;
    let w = (x1 - x0) as f32;
    let topf = top as f32;

    // 卡片底 + 细边框
    gfx.fill_round(x0 as f32, topf, w, CARD_H as f32, 12.0, pal.card);
    gfx.stroke_round(
        x0 as f32 + 0.5,
        topf + 0.5,
        w - 1.0,
        CARD_H as f32 - 1.0,
        12.0,
        1.0,
        pal.border,
    );

    let ok = dv.ok && dv.battery.is_some();
    let battery = dv.battery.unwrap_or(0).clamp(0, 100);
    let charging = dv.charging;
    let color = if !ok {
        pal.faint
    } else if charging {
        pal.blue
    } else if battery <= snap.low_threshold {
        pal.red
    } else {
        pal.green
    };

    // 电量圆环
    let cx = x0 as f32 + 68.0;
    let cy = topf + 96.0;
    let radius = 40.0;
    gfx.arc(cx, cy, radius, 0.0, 360.0, 9.0, pal.track, false);
    if ok && battery > 0 {
        let sweep = (battery as f32 / 100.0 * 360.0).min(359.9);
        gfx.arc(cx, cy, radius, -90.0, sweep, 9.0, color, true);
    }
    let pct_text = if ok { format!("{}%", battery) } else { "--".to_string() };
    gfx.text(
        &pct_text,
        cx - 38.0,
        cy - 17.0,
        76.0,
        34.0,
        20.0,
        true,
        color,
        StringAlignmentCenter,
        StringAlignmentCenter,
    );

    // 右侧内容区
    let rx = (x0 + 132) as f32;
    let rw = (x1 - 20) as f32 - rx;

    // 设备名 + 状态标签
    let name = device_name(dv);
    let (nw, _) = gfx.measure(&name, 15.0, true);
    gfx.text(
        &name,
        rx,
        topf + 15.0,
        (rw - 90.0).max(80.0),
        26.0,
        15.0,
        true,
        pal.text,
        StringAlignmentNear,
        StringAlignmentNear,
    );

    let (status_text, status_color, status_bg) = status_style(dv, pal);
    let (sw, _) = gfx.measure(status_text, 11.0, false);
    let pill_w = (sw + 16.0).max(42.0);
    let pill_x = (rx + nw + 8.0).min((x1 - 20) as f32 - pill_w);
    let pill_y = topf + 19.0;
    gfx.fill_round(pill_x, pill_y, pill_w, 22.0, 11.0, status_bg);
    gfx.text(
        status_text,
        pill_x,
        pill_y,
        pill_w,
        22.0,
        11.0,
        false,
        status_color,
        StringAlignmentCenter,
        StringAlignmentCenter,
    );

    // 设备信息行
    let mode = if dv.mode.is_empty() { "—".to_string() } else { dv.mode.clone() };
    let meta = format!("{} · {}", dv.kind.label(), mode);
    gfx.text(
        &meta,
        rx,
        topf + 48.0,
        rw,
        18.0,
        12.0,
        false,
        pal.sub,
        StringAlignmentNear,
        StringAlignmentNear,
    );

    // 走势图底板
    let bx = rx;
    let by = topf + 76.0;
    let bw = rw;
    let bh = 100.0;
    gfx.fill_round(bx, by, bw, bh, 10.0, pal.chart_bg);

    let plot_x = bx + 36.0;
    let plot_y = by + 12.0;
    let plot_w = bw - 48.0;
    let plot_h = bh - 24.0;
    chart_rects.push((
        dv.key.clone(),
        RECT {
            left: plot_x as i32,
            top: plot_y as i32,
            right: (plot_x + plot_w) as i32,
            bottom: (plot_y + plot_h) as i32,
        },
    ));
    paint_chart(
        gfx,
        &dv.key,
        snap,
        pal,
        plot_x,
        plot_y,
        plot_w,
        plot_h,
        hover,
    );
}

// 走势图（网格 + 面积 + 折线 + 悬停提示）
#[allow(clippy::too_many_arguments)]
unsafe fn paint_chart(
    gfx: &Gfx,
    key: &str,
    snap: &Snapshot,
    pal: &Pal,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    hover: Option<(i32, i32)>,
) {
    // y 轴刻度与网格线（100 / 50 / 0）
    for (label, ratio) in [("100", 0.0f32), ("50", 0.5), ("0", 1.0)] {
        let gy = py + ph * ratio;
        gfx.line(px, gy, px + pw, gy, 1.0, pal.grid);
        gfx.text(
            label,
            px - 32.0,
            gy - 8.0,
            26.0,
            16.0,
            10.0,
            false,
            pal.faint,
            StringAlignmentFar,
            StringAlignmentCenter,
        );
    }

    let mut pts: Vec<(i64, i32)> = snap
        .history
        .iter()
        .filter(|p| p.ok == 1 && p.b.is_some() && p.d == key)
        .map(|p| (p.t as i64, p.b.unwrap()))
        .collect();
    pts.sort_unstable_by_key(|p| p.0);

    // 抽稀，避免上千点时悬停重绘卡顿
    const MAX_PTS: usize = 240;
    if pts.len() > MAX_PTS {
        let step = (pts.len() as f64 / MAX_PTS as f64).ceil() as usize;
        let mut sampled: Vec<(i64, i32)> = pts.iter().step_by(step.max(1)).copied().collect();
        if sampled.last() != pts.last() {
            if let Some(last) = pts.last() {
                sampled.push(*last);
            }
        }
        pts = sampled;
    }

    if pts.len() >= 2 {
        let t0 = pts[0].0;
        let t1 = pts[pts.len() - 1].0;
        let span = (t1 - t0).max(1) as f32;
        let bottom = py + ph;

        let map = |t: i64, b: i32| -> PointF {
            let x = px + ((t - t0) as f32 / span) * pw;
            let y = bottom - (b.clamp(0, 100) as f32 / 100.0) * ph;
            PointF { X: x, Y: y }
        };

        // 面积填充
        let mut area: Vec<PointF> = Vec::with_capacity(pts.len() + 2);
        area.push(PointF { X: map(pts[0].0, 0).X, Y: bottom });
        for (t, b) in &pts {
            area.push(map(*t, *b));
        }
        area.push(PointF { X: map(pts[pts.len() - 1].0, 0).X, Y: bottom });
        gfx.fill_polygon(&area, pal.chart_area);

        // 折线
        let line: Vec<PointF> = pts.iter().map(|(t, b)| map(*t, *b)).collect();
        gfx.polyline(&line, 2.0, pal.chart_line);

        // 末端圆点
        if let Some(last) = line.last() {
            gfx.fill_circle(last.X, last.Y, 4.5, pal.card);
            gfx.fill_circle(last.X, last.Y, 3.0, pal.chart_line);
        }

        // 悬停提示：取时间戳最近的点
        if let Some((mx, _)) = hover {
            let mxf = mx as f32;
            if mxf >= px - 1.0 && mxf <= px + pw + 1.0 && pw > 0.0 {
                let tc = t0 as f32 + ((mxf - px) / pw) * span;
                let mut best = pts[0];
                let mut best_d = (best.0 as f32 - tc).abs();
                for p in pts.iter().skip(1) {
                    let d = (p.0 as f32 - tc).abs();
                    if d < best_d {
                        best = *p;
                        best_d = d;
                    }
                }
                let (bt, bb) = best;
                let hp = map(bt, bb);

                // 参考线
                gfx.line(hp.X, py, hp.X, py + ph, 1.0, pal.hover_line);
                // 高亮圆点
                gfx.fill_circle(hp.X, hp.Y, 5.0, pal.card);
                gfx.fill_circle(hp.X, hp.Y, 3.5, pal.chart_line);

                // 提示框
                let ts = chrono::DateTime::from_timestamp_millis(bt)
                    .map(|dt| {
                        dt.with_timezone(&chrono::Local)
                            .format("%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|| "--".to_string());
                let label = format!("{} · {}%", ts, bb);
                let (tw, th) = gfx.measure(&label, 11.0, false);
                let box_w = (tw + 18.0).max(70.0);
                let box_h = th.max(16.0) + 8.0;
                let mut bx = hp.X + 10.0;
                if bx + box_w > px + pw {
                    bx = hp.X - 10.0 - box_w;
                }
                bx = bx.clamp(px, (px + pw - box_w).max(px));
                let mut by = hp.Y - box_h - 8.0;
                if by < py {
                    by = hp.Y + 10.0;
                }
                by = by.clamp(py, (py + ph - box_h).max(py));
                gfx.fill_round(bx, by, box_w, box_h, 6.0, pal.tooltip_bg);
                gfx.text(
                    &label,
                    bx,
                    by,
                    box_w,
                    box_h,
                    11.0,
                    false,
                    pal.tooltip_text,
                    StringAlignmentCenter,
                    StringAlignmentCenter,
                );
            }
        }
    } else {
        gfx.text(
            "记录积累中 · 每 10 分钟记录一次",
            px,
            py,
            pw,
            ph,
            11.0,
            false,
            pal.faint,
            StringAlignmentCenter,
            StringAlignmentCenter,
        );
    }
}

// 设置区
unsafe fn paint_settings(
    gfx: &Gfx,
    snap: &Snapshot,
    pal: &Pal,
    st: &mut WinState,
    top: i32,
    regions: &mut Vec<Region>,
) {
    let x0 = PAD;
    let x1 = WIN_W - PAD;
    let w = (x1 - x0) as f32;
    let topf = top as f32;

    gfx.fill_round(x0 as f32, topf, w, SETTINGS_H as f32, 12.0, pal.card);
    gfx.stroke_round(
        x0 as f32 + 0.5,
        topf + 0.5,
        w - 1.0,
        SETTINGS_H as f32 - 1.0,
        12.0,
        1.0,
        pal.border,
    );

    gfx.text(
        "设置",
        (x0 + 20) as f32,
        topf + 14.0,
        120.0,
        24.0,
        15.0,
        true,
        pal.text,
        StringAlignmentNear,
        StringAlignmentNear,
    );

    let chip_w = 96;
    let chip_h = 30;
    let chip_x = x1 - 20 - chip_w;

    // 低电量提醒阈值
    let row1 = top + 52;
    gfx.text(
        "低电量提醒阈值",
        (x0 + 20) as f32,
        row1 as f32,
        240.0,
        chip_h as f32,
        13.0,
        false,
        pal.text,
        StringAlignmentNear,
        StringAlignmentCenter,
    );
    let low_editing = st
        .editing
        .as_ref()
        .map(|e| e.action == Action::SaveLowThreshold)
        .unwrap_or(false);
    let low_val = if low_editing {
        st.edit_low.clone()
    } else {
        snap.low_threshold.to_string()
    };
    let low_disp = format!("{} %", low_val);
    gfx.fill_round(chip_x as f32, row1 as f32, chip_w as f32, chip_h as f32, 8.0, pal.chart_bg);
    gfx.stroke_round(
        chip_x as f32 + 0.5,
        row1 as f32 + 0.5,
        chip_w as f32 - 1.0,
        chip_h as f32 - 1.0,
        8.0,
        if low_editing { 1.5 } else { 1.0 },
        if low_editing { pal.blue } else { pal.border },
    );
    if !low_editing {
        gfx.text(
            &low_disp,
            chip_x as f32,
            row1 as f32,
            chip_w as f32,
            chip_h as f32,
            12.0,
            true,
            pal.text,
            StringAlignmentCenter,
            StringAlignmentCenter,
        );
    }
    regions.push(Region {
        rect: RECT { left: chip_x, top: row1, right: chip_x + chip_w, bottom: row1 + chip_h },
        action: Action::SaveLowThreshold,
    });

    // 历史保留天数
    let row2 = top + 90;
    gfx.text(
        "历史保留天数",
        (x0 + 20) as f32,
        row2 as f32,
        240.0,
        chip_h as f32,
        13.0,
        false,
        pal.text,
        StringAlignmentNear,
        StringAlignmentCenter,
    );
    let days_editing = st
        .editing
        .as_ref()
        .map(|e| e.action == Action::SaveHistoryDays)
        .unwrap_or(false);
    let days_val = if days_editing {
        st.edit_days.clone()
    } else {
        snap.history_days.to_string()
    };
    let days_disp = format!("{} 天", days_val);
    gfx.fill_round(chip_x as f32, row2 as f32, chip_w as f32, chip_h as f32, 8.0, pal.chart_bg);
    gfx.stroke_round(
        chip_x as f32 + 0.5,
        row2 as f32 + 0.5,
        chip_w as f32 - 1.0,
        chip_h as f32 - 1.0,
        8.0,
        if days_editing { 1.5 } else { 1.0 },
        if days_editing { pal.blue } else { pal.border },
    );
    if !days_editing {
        gfx.text(
            &days_disp,
            chip_x as f32,
            row2 as f32,
            chip_w as f32,
            chip_h as f32,
            12.0,
            true,
            pal.text,
            StringAlignmentCenter,
            StringAlignmentCenter,
        );
    }
    regions.push(Region {
        rect: RECT { left: chip_x, top: row2, right: chip_x + chip_w, bottom: row2 + chip_h },
        action: Action::SaveHistoryDays,
    });

    // 分隔线
    gfx.line((x0 + 20) as f32, (top + 134) as f32, (x1 - 20) as f32, (top + 134) as f32, 1.0, pal.border);

    // 按钮行
    let btn_y = top + 146;
    let btn_w = 112;
    let btn_h = 30;

    let clear_x = x0 + 20;
    gfx.fill_round(clear_x as f32, btn_y as f32, btn_w as f32, btn_h as f32, 8.0, pal.danger_bg);
    gfx.text(
        "清理历史记录",
        clear_x as f32,
        btn_y as f32,
        btn_w as f32,
        btn_h as f32,
        12.0,
        false,
        pal.red,
        StringAlignmentCenter,
        StringAlignmentCenter,
    );
    regions.push(Region {
        rect: RECT { left: clear_x, top: btn_y, right: clear_x + btn_w, bottom: btn_y + btn_h },
        action: Action::ClearHistory,
    });

    let open_x = x1 - 20 - btn_w;
    gfx.fill_round(open_x as f32, btn_y as f32, btn_w as f32, btn_h as f32, 8.0, pal.chart_bg);
    gfx.stroke_round(
        open_x as f32 + 0.5,
        btn_y as f32 + 0.5,
        btn_w as f32 - 1.0,
        btn_h as f32 - 1.0,
        8.0,
        1.0,
        pal.border,
    );
    gfx.text(
        "打开程序目录",
        open_x as f32,
        btn_y as f32,
        btn_w as f32,
        btn_h as f32,
        12.0,
        false,
        pal.text,
        StringAlignmentCenter,
        StringAlignmentCenter,
    );
    regions.push(Region {
        rect: RECT { left: open_x, top: btn_y, right: open_x + btn_w, bottom: btn_y + btn_h },
        action: Action::OpenFolder,
    });
}

/// ARGB(0xAARRGGBB) → GDI COLORREF(0x00BBGGRR)：交换 R/B 字节（供 Edit 深色配色使用）
fn c32(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (b << 16) | (g << 8) | r
}

// 保持 DeviceKind 引用（clipboard 提示等未来扩展），避免未使用告警
#[allow(dead_code)]
fn _kind_label(k: DeviceKind) -> &'static str {
    k.label()
}
