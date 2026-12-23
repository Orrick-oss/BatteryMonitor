//! 原生 Win32 安装/卸载向导窗口（GDI+ 自绘）
//!
//! 替代原来的 tiny_http + HTML 向导。彻底去网页化。
//! 安装向导：目录输入 + 三个勾选项 + 进度条 + 完成页
//! 卸载向导：确认信息 + 保留数据勾选 + 进度条 + 完成页

use std::result::Result::Ok;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::installer::{InstallOpts, SharedState};

const WIN_W: i32 = 560;
const WIN_H: i32 = 420;
const PAD: i32 = 28;

// 目录输入框（原生 Edit）布局
const DIR_EDIT_X: i32 = PAD + 110;
const DIR_EDIT_Y: i32 = 86;
const DIR_EDIT_W: i32 = 294;
const DIR_EDIT_H: i32 = 30;

// 颜色（ARGB）
const BG: u32 = 0xFFF3F5F9;
const CARD: u32 = 0xFFFFFFFF;
const TEXT: u32 = 0xFF1F2937;
const SUB: u32 = 0xFF6B7280;
const ACCENT: u32 = 0xFF2563EB;
const GREEN: u32 = 0xFF22C55E;
const RED: u32 = 0xFFDC2626;
const LINE: u32 = 0xFFE5E7EB;
const INPUT_BG: u32 = 0xFFF8FAFC;

/// ARGB(0xAARRGGBB) → GDI COLORREF(0x00BBGGRR)：交换 R/B 字节
fn c32(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (b << 16) | (g << 8) | r
}

pub enum WizardKind {
    Install,
    Uninstall,
}

pub fn run_wizard(kind: WizardKind, opts: InstallOpts, state: SharedState) {
    let _ = kind;
    unsafe {
        // 文件夹选择对话框需要 COM
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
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

        let class_name = w!("BatteryMonitorWizard");
        let (hicon_big, hicon_small) = crate::window::load_app_icons();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wizard_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: hicon_big.unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = if matches!(kind, WizardKind::Install) {
            w!("BatteryMonitor 安装程序")
        } else {
            w!("卸载 BatteryMonitor")
        };

        // 根据客户区尺寸反推窗口外框尺寸（含标题栏/边框），确保客户区正好 WIN_W x WIN_H
        let style = WINDOW_STYLE(
            WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0,
        );
        let mut wrect = RECT { left: 0, top: 0, right: WIN_W, bottom: WIN_H };
        let _ = AdjustWindowRectEx(&mut wrect, style, false, WINDOW_EX_STYLE(0));

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            title,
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
        crate::window::apply_app_icons(hwnd, hicon_big, hicon_small);

        // 向导状态
        let initial_dir = opts.dir.clone();
        let wiz = Box::new(WizardUi {
            kind,
            state,
            phase: Phase::Config, // install: config → progress → done; uninstall: confirm → progress → done
            progress_msg: String::new(),
            dir_input: initial_dir.clone(),
            dir_hwnd: None,
            edit_font: None,
            edit_brush: None,
            error_msg: None,
            opt_desktop: true,
            opt_autostart: true,
            opt_launch: true,
            opt_keepdata: false,
            done_text: String::new(),
        });
        let wiz_ptr = Box::into_raw(wiz);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, wiz_ptr as isize);

        // 安装向导：目录输入使用原生 Edit 控件（支持中文输入法、粘贴、选中）
        let wiz_ref = &mut *(wiz_ptr as *mut WizardUi);
        if matches!(wiz_ref.kind, WizardKind::Install) {
            let (h, font) = create_dir_edit(hwnd, &initial_dir);
            wiz_ref.dir_hwnd = h;
            wiz_ref.edit_font = font;
        }

        // 居中
        center_window(hwnd);

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        if let Some(h) = wiz_ref.dir_hwnd {
            let _ = SetFocus(h);
        }

        // 消息循环
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            // 进度轮询：progress 阶段定时刷新
            let wiz = &mut *(wiz_ptr as *mut WizardUi);
            if matches!(wiz.phase, Phase::Progress) {
                wiz.poll_progress();
                invalidate(hwnd);
            }
        }

        let _ = GdiplusShutdown(token);
        let wiz = Box::from_raw(wiz_ptr as *mut WizardUi);
        if let Some(b) = wiz.edit_brush {
            let _ = DeleteObject(b);
        }
        if let Some(f) = wiz.edit_font {
            let _ = DeleteObject(f);
        }
        drop(wiz);
    }
}

unsafe fn create_dir_edit(parent: HWND, initial: &str) -> (Option<HWND>, Option<HFONT>) {
    let text_w: Vec<u16> = initial.encode_utf16().chain(std::iter::once(0)).collect();
    let font = CreateFontW(
        -16,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
        w!("Microsoft YaHei UI"),
    );
    let h = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        PCWSTR(text_w.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32),
        DIR_EDIT_X,
        DIR_EDIT_Y,
        DIR_EDIT_W,
        DIR_EDIT_H,
        parent,
        None,
        GetModuleHandleW(PCWSTR::null()).unwrap_or_default(),
        None,
    );
    match h {
        Ok(h) => {
            let _ = SendMessageW(h, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            (Some(h), Some(font))
        }
        Err(_) => {
            let _ = DeleteObject(font);
            (None, None)
        }
    }
}

unsafe fn set_edit_text(h: HWND, s: &str) {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
}

/// 原生文件夹选择对话框；取消或失败返回 None
unsafe fn pick_folder(owner: HWND, initial: &str) -> Option<String> {
    let mut display = [0u16; 260];
    let title: Vec<u16> = format!("选择安装位置（当前：{}）", initial)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let bi = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: PWSTR(display.as_mut_ptr()),
        lpszTitle: PCWSTR(title.as_ptr()),
        ulFlags: 0x0001 | 0x0010 | 0x0040, // RETURNONLYFSDIRS | EDITBOX | NEWDIALOGSTYLE
        lpfn: None,
        lParam: LPARAM(0),
        iImage: 0,
    };
    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
    CoTaskMemFree(Some(pidl as *const std::ffi::c_void));
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn center_window(hwnd: HWND) {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let mut wrect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wrect);
        let ww = wrect.right - wrect.left;
        let wh = wrect.bottom - wrect.top;
        let x = (sw - ww) / 2;
        let y = (sh - wh) / 2;
        let _ = SetWindowPos(hwnd, None, x, y, ww, wh, SWP_NOZORDER);
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, true);
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Config,   // 安装：配置页；卸载：确认页
    Progress, // 进度页
    Done,     // 完成页
}

struct WizardUi {
    kind: WizardKind,
    state: SharedState,
    phase: Phase,
    progress_msg: String,
    dir_input: String,
    dir_hwnd: Option<HWND>,
    edit_font: Option<HFONT>,
    edit_brush: Option<HBRUSH>,
    error_msg: Option<String>,
    opt_desktop: bool,
    opt_autostart: bool,
    opt_launch: bool,
    opt_keepdata: bool,
    done_text: String,
}

impl WizardUi {
    fn dir_text(&self) -> String {
        if let Some(h) = self.dir_hwnd {
            unsafe {
                let len = GetWindowTextLengthW(h) as usize;
                let mut buf = vec![0u16; len + 1];
                let _ = GetWindowTextW(h, &mut buf);
                return String::from_utf16_lossy(&buf[..len]).trim().to_string();
            }
        }
        self.dir_input.trim().to_string()
    }

    fn show_dir_edit(&self, show: bool) {
        if let Some(h) = self.dir_hwnd {
            unsafe {
                let _ = ShowWindow(h, if show { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    fn poll_progress(&mut self) {
        let s = self.state.lock().unwrap();
        self.progress_msg = s.msg.clone();
        if let Some(err) = s.error.clone() {
            // 出错回到配置页，并保留错误原因供页面显示
            self.phase = Phase::Config;
            self.error_msg = Some(err);
            self.show_dir_edit(true);
        } else if s.done {
            self.phase = Phase::Done;
            let result = s.result.as_ref();
            self.done_text = match self.kind {
                WizardKind::Install => result
                    .and_then(|r| r.get("dir").and_then(|d| d.as_str()))
                    .map(|d| format!("已安装到 {}", d))
                    .unwrap_or_default(),
                WizardKind::Uninstall => {
                    let keep = result
                        .and_then(|r| r.get("keepData").and_then(|v| v.as_bool()))
                        .unwrap_or(false);
                    if keep {
                        "已卸载，电量历史与设置已保留".to_string()
                    } else {
                        "已卸载，程序文件已清理".to_string()
                    }
                }
            };
        }
    }

    fn start_install(&mut self) {
        let dir = self.dir_text();
        if dir.is_empty() {
            self.error_msg = Some("请填写安装位置".to_string());
            return;
        }
        self.dir_input = dir.clone();
        self.error_msg = None;
        self.show_dir_edit(false);
        let opts = InstallOpts {
            dir,
            desktop: self.opt_desktop,
            auto_start: self.opt_autostart,
            launch_after: self.opt_launch,
        };
        let state = self.state.clone();
        self.phase = Phase::Progress;
        std::thread::spawn(move || {
            crate::installer::do_install(&state, &opts);
        });
    }

    fn start_uninstall(&mut self) {
        let keep = self.opt_keepdata;
        let state = self.state.clone();
        let dir = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|p| p.to_path_buf()))
            .unwrap_or_default();
        self.error_msg = None;
        self.show_dir_edit(false);
        self.phase = Phase::Progress;
        std::thread::spawn(move || {
            crate::installer::do_uninstall(&state, &dir, keep);
        });
    }
}

unsafe fn wizard_of(hwnd: HWND) -> Option<&'static mut WizardUi> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if p == 0 {
        return None;
    }
    Some(&mut *(p as *mut WizardUi))
}

unsafe extern "system" fn wizard_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_wizard(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CTLCOLOREDIT => {
            // 目录输入框：与自绘输入区同色、微软雅黑字体，去掉系统白底凹陷边框
            let mut result = LRESULT(0);
            if let Some(w) = wizard_of(hwnd) {
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let _ = SetTextColor(hdc, COLORREF(c32(TEXT)));
                let _ = SetBkColor(hdc, COLORREF(c32(INPUT_BG)));
                if w.edit_brush.is_none() {
                    w.edit_brush = Some(CreateSolidBrush(COLORREF(c32(INPUT_BG))));
                }
                if let Some(b) = w.edit_brush {
                    result = LRESULT(b.0 as isize);
                }
            }
            result
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(w) = wizard_of(hwnd) {
                handle_click(w, x, y, hwnd);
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

// 布局：按钮/勾选框的矩形区域
#[derive(Clone, Copy)]
struct Hit {
    rect: RECT,
    id: HitId,
}

#[derive(Clone, Copy, PartialEq)]
enum HitId {
    Browse,
    Install,
    Cancel,
    DesktopChk,
    AutostartChk,
    LaunchChk,
    KeepDataChk,
    Uninstall,
    Done,
}

fn hit_at(hits: &[Hit], x: i32, y: i32) -> Option<HitId> {
    hits.iter()
        .find(|h| x >= h.rect.left && x <= h.rect.right && y >= h.rect.top && y <= h.rect.bottom)
        .map(|h| h.id)
}

fn handle_click(w: &mut WizardUi, x: i32, y: i32, hwnd: HWND) {
    let hits = build_hits(w);
    match hit_at(&hits, x, y) {
        Some(HitId::Browse) => {
            // 打开文件夹选择对话框，选中结果写回原生 Edit
            let cur = w.dir_text();
            if let Some(dir) = unsafe { pick_folder(hwnd, &cur) } {
                w.dir_input = dir;
                if let Some(h) = w.dir_hwnd {
                    unsafe {
                        set_edit_text(h, &w.dir_input);
                    }
                }
            }
        }
        Some(HitId::DesktopChk) => w.opt_desktop = !w.opt_desktop,
        Some(HitId::AutostartChk) => w.opt_autostart = !w.opt_autostart,
        Some(HitId::LaunchChk) => w.opt_launch = !w.opt_launch,
        Some(HitId::KeepDataChk) => w.opt_keepdata = !w.opt_keepdata,
        Some(HitId::Install) => w.start_install(),
        Some(HitId::Uninstall) => w.start_uninstall(),
        Some(HitId::Cancel) | Some(HitId::Done) => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            std::process::exit(0);
        }
        None => {}
    }
    invalidate(hwnd);
}

fn build_hits(w: &WizardUi) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut y = 90;

    match w.phase {
        Phase::Config => {
            if matches!(w.kind, WizardKind::Install) {
                // “浏览…”按钮（目录输入框是原生 Edit，覆盖在左侧输入区）
                hits.push(Hit {
                    rect: RECT { left: WIN_W - PAD - 84, top: DIR_EDIT_Y, right: WIN_W - PAD, bottom: DIR_EDIT_Y + DIR_EDIT_H },
                    id: HitId::Browse,
                });
                y += 44;
                // 三个勾选项
                hits.push(Hit { rect: RECT { left: PAD + 10, top: y, right: PAD + 300, bottom: y + 22 }, id: HitId::DesktopChk });
                y += 30;
                hits.push(Hit { rect: RECT { left: PAD + 10, top: y, right: PAD + 300, bottom: y + 22 }, id: HitId::AutostartChk });
                y += 30;
                hits.push(Hit { rect: RECT { left: PAD + 10, top: y, right: PAD + 300, bottom: y + 22 }, id: HitId::LaunchChk });
            } else {
                // 卸载：保留数据勾选
                hits.push(Hit { rect: RECT { left: PAD + 10, top: y + 20, right: PAD + 300, bottom: y + 42 }, id: HitId::KeepDataChk });
            }
        }
        _ => {}
    }

    // 底部按钮
    let by = WIN_H - 60;
    match w.phase {
        Phase::Config => {
            hits.push(Hit { rect: RECT { left: WIN_W - PAD - 200, top: by, right: WIN_W - PAD - 100, bottom: by + 34 }, id: HitId::Cancel });
            if matches!(w.kind, WizardKind::Install) {
                hits.push(Hit { rect: RECT { left: WIN_W - PAD - 90, top: by, right: WIN_W - PAD, bottom: by + 34 }, id: HitId::Install });
            } else {
                hits.push(Hit { rect: RECT { left: WIN_W - PAD - 90, top: by, right: WIN_W - PAD, bottom: by + 34 }, id: HitId::Uninstall });
            }
        }
        Phase::Progress => {}
        Phase::Done => {
            hits.push(Hit { rect: RECT { left: WIN_W - PAD - 90, top: by, right: WIN_W - PAD, bottom: by + 34 }, id: HitId::Done });
        }
    }
    hits
}

// 绘制
unsafe fn paint_wizard(hwnd: HWND) {
    let w = match wizard_of(hwnd) {
        Some(w) => w,
        None => return,
    };
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, WIN_W, WIN_H);
    let old = SelectObject(mem_dc, bmp);

    // 背景
    let bg = CreateSolidBrush(COLORREF(c32(BG)));
    let _ = FillRect(mem_dc, &RECT { left: 0, top: 0, right: WIN_W, bottom: WIN_H }, bg);

    // 顶部卡片式标题
    let card = CreateSolidBrush(COLORREF(c32(CARD)));
    let head_rect = RECT { left: 0, top: 0, right: WIN_W, bottom: 64 };
    let _ = FillRect(mem_dc, &head_rect, card);
    let line = CreateSolidBrush(COLORREF(c32(LINE)));
    let _ = FillRect(mem_dc, &RECT { left: 0, top: 64, right: WIN_W, bottom: 65 }, line);

    let _ = SetBkMode(mem_dc, TRANSPARENT);
    let title_text = match w.kind {
        WizardKind::Install => "BatteryMonitor 安装程序".to_string(),
        WizardKind::Uninstall => "卸载 BatteryMonitor".to_string(),
    };
    let title_w = title_text.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(mem_dc, COLORREF(c32(TEXT)));
    let _ = TextOutW(mem_dc, PAD, 20, &title_w);
    let sub_text = "外设电量监视 · 版本 2.0.0".to_string();
    let sub_w = sub_text.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(mem_dc, COLORREF(c32(SUB)));
    let _ = TextOutW(mem_dc, PAD, 40, &sub_w);

    match w.phase {
        Phase::Config => paint_config(mem_dc, w),
        Phase::Progress => paint_progress(mem_dc, w),
        Phase::Done => paint_done(mem_dc, w),
    }

    // 底部按钮
    paint_buttons(mem_dc, w);

    let _ = BitBlt(hdc, 0, 0, WIN_W, WIN_H, mem_dc, 0, 0, SRCCOPY);
    let _ = SelectObject(mem_dc, old);
    let _ = DeleteObject(bmp);
    let _ = DeleteObject(bg);
    let _ = DeleteObject(card);
    let _ = DeleteObject(line);
    let _ = DeleteDC(mem_dc);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_config(dc: HDC, w: &WizardUi) {
    let _ = SetBkMode(dc, TRANSPARENT);
    match w.kind {
        WizardKind::Install => {
            let mut y = 90;
            // 目录输入
            let label = "安装位置".encode_utf16().collect::<Vec<u16>>();
            let _ = SetTextColor(dc, COLORREF(c32(TEXT)));
            let _ = TextOutW(dc, PAD, y, &label);

            // 输入框外描边（Edit 子控件覆盖内部，仅露出 1px 边框）
            let border = CreateSolidBrush(COLORREF(c32(LINE)));
            let _ = FrameRect(
                dc,
                &RECT {
                    left: DIR_EDIT_X - 1,
                    top: DIR_EDIT_Y - 1,
                    right: DIR_EDIT_X + DIR_EDIT_W + 1,
                    bottom: DIR_EDIT_Y + DIR_EDIT_H + 1,
                },
                border,
            );
            let _ = DeleteObject(border);

            // 目录输入区由原生 Edit 子控件承担（见 create_dir_edit），这里只画“浏览…”按钮
            let btn = CreateSolidBrush(COLORREF(c32(ACCENT)));
            let btn_rect = RECT { left: WIN_W - PAD - 84, top: DIR_EDIT_Y, right: WIN_W - PAD, bottom: DIR_EDIT_Y + DIR_EDIT_H };
            let _ = FillRect(dc, &btn_rect, btn);
            let _ = SetTextColor(dc, COLORREF(c32(0xFFFFFFFF)));
            let mut btn_w = "浏览…".encode_utf16().collect::<Vec<u16>>();
            let mut btn_text = btn_rect;
            btn_text.top += 1;
            btn_text.bottom -= 1;
            let _ = DrawTextW(dc, &mut btn_w, &mut btn_text, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            y += 48;
            // 勾选项
            draw_check(dc, PAD + 10, y, w.opt_desktop, "创建桌面快捷方式");
            y += 30;
            draw_check(dc, PAD + 10, y, w.opt_autostart, "开机自动启动");
            y += 30;
            draw_check(dc, PAD + 10, y, w.opt_launch, "安装完成后立即运行");

            // 提示
            let hint = "安装后可卸载：开始菜单 → BatteryMonitor → 卸载，或设置 → 应用。".encode_utf16().collect::<Vec<u16>>();
            let _ = SetTextColor(dc, COLORREF(c32(SUB)));
            let _ = TextOutW(dc, PAD, y + 44, &hint);
            paint_error(dc, w, y + 72);
            let _ = DeleteObject(btn);
        }
        WizardKind::Uninstall => {
            let mut y = 96;
            let t1 = "即将从这台电脑上移除 BatteryMonitor。".encode_utf16().collect::<Vec<u16>>();
            let _ = SetTextColor(dc, COLORREF(c32(TEXT)));
            let _ = TextOutW(dc, PAD, y, &t1);
            y += 26;
            let t2 = "卸载会停止程序、删除文件与快捷方式，并从「设置 → 应用」移除条目。".encode_utf16().collect::<Vec<u16>>();
            let _ = SetTextColor(dc, COLORREF(c32(SUB)));
            let _ = TextOutW(dc, PAD, y, &t2);
            y += 40;
            draw_check(dc, PAD + 10, y, w.opt_keepdata, "保留电量历史与设置");
            paint_error(dc, w, y + 34);
        }
    }
}

/// 配置页错误提示（红色单行，过长省略号截断）
unsafe fn paint_error(dc: HDC, w: &WizardUi, y: i32) {
    let Some(err) = w.error_msg.as_ref() else { return };
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, COLORREF(c32(RED)));
    let mut rect = RECT { left: PAD, top: y, right: WIN_W - PAD, bottom: y + 20 };
    let mut text: Vec<u16> = format!("错误：{}", err).encode_utf16().collect();
    let _ = DrawTextW(
        dc,
        &mut text,
        &mut rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn draw_check(dc: HDC, x: i32, y: i32, checked: bool, label: &str) {
    let border = CreateSolidBrush(COLORREF(c32(if checked { ACCENT } else { LINE })));
    let box_rect = RECT { left: x, top: y, right: x + 16, bottom: y + 16 };
    let _ = FrameRect(dc, &box_rect, border);
    if checked {
        // 填充勾
        let fill = CreateSolidBrush(COLORREF(c32(ACCENT)));
        let _ = FillRect(dc, &RECT { left: x + 3, top: y + 3, right: x + 13, bottom: y + 13 }, fill);
        let _ = DeleteObject(fill);
    }
    let _ = SetBkMode(dc, TRANSPARENT);
    let label_w = label.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(dc, COLORREF(c32(TEXT)));
    let _ = TextOutW(dc, x + 24, y - 2, &label_w);
    let _ = DeleteObject(border);
}

unsafe fn paint_progress(dc: HDC, w: &WizardUi) {
    let _ = SetBkMode(dc, TRANSPARENT);
    let mut y = 110;
    let t = "正在处理，请稍候…".encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(dc, COLORREF(c32(TEXT)));
    let _ = TextOutW(dc, PAD, y, &t);
    y += 30;

    // 进度条
    let track = CreateSolidBrush(COLORREF(c32(LINE)));
    let track_rect = RECT { left: PAD, top: y, right: WIN_W - PAD, bottom: y + 10 };
    let _ = FillRect(dc, &track_rect, track);
    // 进度填充（从 state 取 pct）
    let pct = w.state.lock().unwrap().pct;
    let fill_w = ((WIN_W - PAD * 2) as f64 * (pct as f64 / 100.0)) as i32;
    if fill_w > 0 {
        let fill = CreateSolidBrush(COLORREF(c32(ACCENT)));
        let _ = FillRect(dc, &RECT { left: PAD, top: y, right: PAD + fill_w, bottom: y + 10 }, fill);
        let _ = DeleteObject(fill);
    }
    let _ = DeleteObject(track);

    y += 24;
    let msg = if w.progress_msg.is_empty() { "…".to_string() } else { w.progress_msg.clone() };
    let msg_w = msg.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(dc, COLORREF(c32(SUB)));
    let _ = TextOutW(dc, PAD, y, &msg_w);
}

unsafe fn paint_done(dc: HDC, w: &WizardUi) {
    let _ = SetBkMode(dc, TRANSPARENT);
    let y = 120;
    // 对勾
    let tick = CreateSolidBrush(COLORREF(c32(GREEN)));
    let _ = FillRect(dc, &RECT { left: PAD, top: y, right: PAD + 32, bottom: y + 32 }, tick);
    let _ = DeleteObject(tick);

    let title = match w.kind {
        WizardKind::Install => "安装完成".to_string(),
        WizardKind::Uninstall => "卸载完成".to_string(),
    };
    let title_w = title.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(dc, COLORREF(c32(TEXT)));
    let _ = TextOutW(dc, PAD + 48, y, &title_w);

    let desc = if !w.done_text.is_empty() {
        w.done_text.clone()
    } else {
        "操作已完成，可关闭此窗口。".to_string()
    };
    let desc_w = desc.encode_utf16().collect::<Vec<u16>>();
    let _ = SetTextColor(dc, COLORREF(c32(SUB)));
    let _ = TextOutW(dc, PAD + 48, y + 24, &desc_w);
}

unsafe fn paint_buttons(dc: HDC, w: &WizardUi) {
    let by = WIN_H - 60;
    match w.phase {
        Phase::Config => {
            // 取消
            let cancel = CreateSolidBrush(COLORREF(c32(LINE)));
            let cancel_rect = RECT { left: WIN_W - PAD - 200, top: by, right: WIN_W - PAD - 100, bottom: by + 34 };
            let _ = FillRect(dc, &cancel_rect, cancel);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(c32(SUB)));
            let cw = "取消".encode_utf16().collect::<Vec<u16>>();
            let _ = TextOutW(dc, WIN_W - PAD - 180, by + 8, &cw);
            let _ = DeleteObject(cancel);

            // 安装/卸载
            let primary = CreateSolidBrush(COLORREF(c32(if matches!(w.kind, WizardKind::Uninstall) { RED } else { ACCENT })));
            let p_rect = RECT { left: WIN_W - PAD - 90, top: by, right: WIN_W - PAD, bottom: by + 34 };
            let _ = FillRect(dc, &p_rect, primary);
            let _ = SetTextColor(dc, COLORREF(c32(0xFFFFFFFF)));
            let label = match w.kind {
                WizardKind::Install => "安装",
                WizardKind::Uninstall => "卸载",
            };
            let lw = label.encode_utf16().collect::<Vec<u16>>();
            let _ = TextOutW(dc, WIN_W - PAD - 70, by + 8, &lw);
            let _ = DeleteObject(primary);
        }
        Phase::Progress => {}
        Phase::Done => {
            let primary = CreateSolidBrush(COLORREF(c32(ACCENT)));
            let p_rect = RECT { left: WIN_W - PAD - 90, top: by, right: WIN_W - PAD, bottom: by + 34 };
            let _ = FillRect(dc, &p_rect, primary);
            let _ = SetTextColor(dc, COLORREF(c32(0xFFFFFFFF)));
            let lw = "完成".encode_utf16().collect::<Vec<u16>>();
            let _ = TextOutW(dc, WIN_W - PAD - 70, by + 8, &lw);
            let _ = DeleteObject(primary);
        }
    }
}
