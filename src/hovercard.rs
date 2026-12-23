//! 悬浮电量卡片（GDI+ 分层窗口 + UpdateLayeredWindow）
//!
//! 移植自 hovercard.js。左键托盘图标弹出，驻留 30s，点外收起，点卡片开详情页。
//! 关键坑（1.0.x 踩过的）：
//! - 位图 scan0 Buffer 必须保活到下一次 render（Rust 的 Vec 天然安全）
//! - 卡片窗口必须定期泵消息（否则被系统判定未响应 → 悬停转圈/黑框）
//! - 全屏判断排除 shell 壳窗口（前台=任务栏时会误判全屏 → 秒消失）

use std::sync::Arc;

use std::result::Result::Ok;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::types::DeviceState;

const PIN_MS: u64 = 30000;
const GRACE_MS: u64 = 500;
const TICK_MS: u64 = 180;
const CARD_W: i32 = 320;
const HEAD_H: i32 = 46;
const ROW_H: i32 = 68;
const FOOT_H: i32 = 36;
const EMPTY_H: i32 = 104;

pub struct HoverCard {
    ctrl_tx: std::sync::mpsc::Sender<CardCmd>,
}

enum CardCmd {
    Toggle,
    SetData(Vec<DeviceState>, i32, bool), // devices, low_threshold, dark_theme
    Quit,
}

pub struct CardData {
    pub devices: Vec<DeviceState>,
    pub low_threshold: i32,
    pub dark_theme: bool,
}

impl HoverCard {
    pub fn new(on_open: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel();

        let thread = std::thread::spawn(move || {
            card_thread_main(ctrl_rx, on_open);
        });
        let _ = thread;

        HoverCard { ctrl_tx }
    }

    /// 左键托盘图标：未显示则弹出，已显示则收起
    pub fn toggle(&self) {
        let _ = self.ctrl_tx.send(CardCmd::Toggle);
    }

    #[allow(dead_code)]
    pub fn show(&self) {
        let _ = self.ctrl_tx.send(CardCmd::Toggle);
    }
    pub fn set_data(&self, devices: Vec<DeviceState>, low_threshold: i32, dark_theme: bool) {
        let _ = self.ctrl_tx.send(CardCmd::SetData(devices, low_threshold, dark_theme));
    }
    pub fn close(&self) {
        let _ = self.ctrl_tx.send(CardCmd::Quit);
    }
}

fn card_thread_main(
    ctrl_rx: std::sync::mpsc::Receiver<CardCmd>,
    on_open: Arc<dyn Fn() + Send + Sync>,
) {
    unsafe {
        // GDI+ 初始化
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: BOOL(0),
            SuppressExternalCodecs: BOOL(0),
        };
        let status = GdiplusStartup(&mut token, &input, std::ptr::null_mut());
        if status.0 != 0 {
            return;
        }

        let _ = SetProcessDPIAware();

        // 创建窗口（分层 + 工具窗口 + 不激活 + 置顶）
        let hmodule = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0),
            w!("Static"),
            w!("BatteryMonitorCard"),
            WINDOW_STYLE(WS_POPUP.0),
            -32000,
            -32000,
            1,
            1,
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

        let mut visible = false;
        let mut pinned_until: u64 = 0;
        let mut leave_at: u64 = 0;
        let mut prev_down = false;
        let mut data = CardData {
            devices: Vec::new(),
            low_threshold: 20,
            dark_theme: false,
        };
        let mut last_sig = String::new();
        let mut rect = RECT::default();

        let mut running = true;
        let mut last_tick = std::time::Instant::now();

        while running {
            // 处理控制消息
            loop {
                match ctrl_rx.try_recv() {
                    Ok(CardCmd::Toggle) => {
                        if visible {
                            visible = false;
                            pinned_until = 0;
                            leave_at = 0;
                            let _ = ShowWindow(hwnd, SW_HIDE);
                            crate::logger::log("[卡片] toggle → 收起");
                        } else {
                            crate::logger::log("[卡片] toggle → 展开");
                            show_card(
                                hwnd,
                                &mut visible,
                                &mut pinned_until,
                                &mut leave_at,
                                &mut prev_down,
                                &data,
                                &mut last_sig,
                                &mut rect,
                            );
                        }
                    }
                    Ok(CardCmd::SetData(devices, low, dark)) => {
                        data = CardData {
                            devices,
                            low_threshold: low,
                            dark_theme: dark,
                        };
                        if visible {
                            render_card(hwnd, &data, &mut last_sig, &mut rect);
                        }
                    }
                    Ok(CardCmd::Quit) => {
                        running = false;
                        break;
                    }
                    Err(_) => break,
                }
            }

            if !running {
                break;
            }

            // 泵消息（保持窗口响应）
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            // tick 逻辑（每 TICK_MS 一次）
            if last_tick.elapsed().as_millis() >= TICK_MS as u128 {
                last_tick = std::time::Instant::now();
                if visible {
                    let _ = tick_card(
                        hwnd,
                        &mut visible,
                        &mut pinned_until,
                        &mut leave_at,
                        &mut prev_down,
                        &data,
                        &mut last_sig,
                        &mut rect,
                        &on_open,
                    );
                }
            }

            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let _ = DestroyWindow(hwnd);
        let _ = GdiplusShutdown(token);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn show_card(
    hwnd: HWND,
    visible: &mut bool,
    pinned_until: &mut u64,
    leave_at: &mut u64,
    prev_down: &mut bool,
    data: &CardData,
    last_sig: &mut String,
    rect: &mut RECT,
) {
    *visible = true;
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    *pinned_until = now_ms() + PIN_MS;
    *leave_at = 0;
    *prev_down = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0;
    render_card(hwnd, data, last_sig, rect);
}

fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[allow(clippy::too_many_arguments)]
fn tick_card(
    hwnd: HWND,
    visible: &mut bool,
    pinned_until: &mut u64,
    leave_at: &mut u64,
    prev_down: &mut bool,
    data: &CardData,
    last_sig: &mut String,
    rect: &mut RECT,
    on_open: &Arc<dyn Fn() + Send + Sync>,
) -> Result<()> {
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
        if taskbar.is_invalid() {
            *visible = false;
            let _ = ShowWindow(hwnd, SW_HIDE);
            return Ok(());
        }

        let mut tb_rect = RECT::default();
        let _ = GetWindowRect(taskbar, &mut tb_rect);

        let mut cp = POINT::default();
        let _ = GetCursorPos(&mut cp);

        // 全屏判断（排除任务栏自身）
        // 注意：Win11 上最大化的普通窗口带 8px 不可见边框，矩形会略微压到任务栏，
        // 不能只看“盖住任务栏”，必须完整覆盖任务栏所在显示器的整个物理区域才算全屏。
        let mut fs = false;
        let fg = GetForegroundWindow();
        if !fg.is_invalid() && fg != taskbar && fg != hwnd {
            let mut fr = RECT::default();
            let _ = GetWindowRect(fg, &mut fr);
            let same = fr.left == tb_rect.left
                && fr.top == tb_rect.top
                && fr.right == tb_rect.right
                && fr.bottom == tb_rect.bottom;
            let mon = MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !same && GetMonitorInfoW(mon, &mut mi).as_bool() {
                let mr = mi.rcMonitor;
                if fr.left <= mr.left
                    && fr.top <= mr.top
                    && fr.right >= mr.right
                    && fr.bottom >= mr.bottom
                {
                    fs = true;
                }
            }
        }

        let over_card = cp.x >= rect.left
            && cp.x <= rect.right
            && cp.y >= rect.top
            && cp.y <= rect.bottom;
        let now = now_ms();
        let keep = !fs && (over_card || now < *pinned_until);
        if !keep {
            // 第一次不 keep 时记录离开时刻，持续超过宽限才收起（抗抖动）
            if *leave_at == 0 {
                *leave_at = now;
            } else if now - *leave_at >= GRACE_MS {
                crate::logger::log(&format!(
                    "[卡片] 自动收起: fs={} over_card={} pinned_rem={} cursor=({},{})",
                    fs,
                    over_card,
                    (*pinned_until as i64 - now as i64),
                    cp.x,
                    cp.y
                ));
                *visible = false;
                *leave_at = 0;
                let _ = ShowWindow(hwnd, SW_HIDE);
                return Ok(());
            }
        } else {
            *leave_at = 0;
        }

        // 左键按下沿
        let l_down = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0;
        let press_edge = l_down && !*prev_down;
        // 任务栏区域（含托盘图标）的点击交给托盘事件统一切换，避免“先收起又被点击展开”
        let over_taskbar = cp.x >= tb_rect.left
            && cp.x <= tb_rect.right
            && cp.y >= tb_rect.top
            && cp.y <= tb_rect.bottom;
        if press_edge {
            if over_card {
                on_open();
                *prev_down = l_down;
                *visible = false;
                let _ = ShowWindow(hwnd, SW_HIDE);
                return Ok(());
            }
            if !over_taskbar {
                crate::logger::log("[卡片] 外部点击收起");
                *prev_down = l_down;
                *visible = false;
                let _ = ShowWindow(hwnd, SW_HIDE);
                return Ok(());
            }
        }
        *prev_down = l_down;

        // 数据变化重绘
        let sig = signature(data);
        if sig != *last_sig {
            render_card(hwnd, data, last_sig, rect);
        }
        Ok(())
    }
}

fn signature(data: &CardData) -> String {
    let mut s = format!("{}:{}", data.low_threshold, data.dark_theme);
    for d in &data.devices {
        s.push_str(&format!(
            "|{}:{}:{}:{}:{}:{}:{}",
            d.key,
            d.device,
            d.battery.unwrap_or(-1),
            d.charging,
            d.full,
            d.linked,
            d.ok
        ));
    }
    s
}

// 渲染卡片（GDI+ 绘制到内存位图，再 UpdateLayeredWindow）
unsafe fn render_card(
    hwnd: HWND,
    data: &CardData,
    last_sig: &mut String,
    rect: &mut RECT,
) {
    let dark = data.dark_theme;
    let (
        bg,
        border,
        text,
        sub,
        faint,
        track,
        green,
        red,
        blue,
    ) = if dark {
        (
            0xFF1E293Bu32,
            0xFF334155u32,
            0xFFF1F5F9u32,
            0xFF94A3B8u32,
            0xFF64748Bu32,
            0xFF334155u32,
            0xFF4ADE80u32,
            0xFFF87171u32,
            0xFF60A5FAu32,
        )
    } else {
        (
            0xFFFFFFFFu32,
            0xFFE5E7EBu32,
            0xFF111827u32,
            0xFF6B7280u32,
            0xFF9CA3AFu32,
            0xFFE5E7EBu32,
            0xFF16A34Au32,
            0xFFDC2626u32,
            0xFF2563EBu32,
        )
    };

    let rows: Vec<&DeviceState> = data.devices.iter().filter(|d| d.present).collect();
    let rows = &rows[..rows.len().min(4)];
    let body_h = if rows.is_empty() {
        EMPTY_H
    } else {
        rows.len() as i32 * ROW_H
    };
    let card_h = HEAD_H + body_h + FOOT_H;
    let w = CARD_W;
    let h = card_h;

    // 内存 DC + 位图
    let hdc = GetDC(None);
    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem_dc, bmp);

    if let Some(gfx) = crate::ui::Gfx::new(mem_dc, false) {
        gfx.fill_rect(0.0, 0.0, w as f32, h as f32, bg);

        // 头部
        gfx.text(
            "设备电量",
            18.0,
            13.0,
            180.0,
            20.0,
            14.0,
            true,
            text,
            StringAlignmentNear,
            StringAlignmentNear,
        );
        let count_text = if rows.is_empty() {
            "未检测到设备".to_string()
        } else {
            format!("{} 台设备", rows.len())
        };
        gfx.text(
            &count_text,
            (w - 18 - 110) as f32,
            14.0,
            110.0,
            18.0,
            11.0,
            false,
            sub,
            StringAlignmentFar,
            StringAlignmentNear,
        );
        gfx.line(
            18.0,
            HEAD_H as f32,
            (w - 18) as f32,
            HEAD_H as f32,
            1.0,
            border,
        );

        if rows.is_empty() {
            // 空状态：电池轮廓 + 提示
            let by = HEAD_H as f32 + 26.0;
            let cx = w as f32 / 2.0;
            gfx.stroke_round(cx - 20.0, by, 36.0, 18.0, 4.0, 1.5, faint);
            gfx.fill_round(cx + 15.0, by + 5.0, 4.0, 8.0, 1.5, faint);
            gfx.text(
                "未检测到设备",
                0.0,
                by + 28.0,
                w as f32,
                20.0,
                13.0,
                true,
                text,
                StringAlignmentCenter,
                StringAlignmentNear,
            );
            gfx.text(
                "请确认接收器已插入",
                0.0,
                by + 50.0,
                w as f32,
                18.0,
                11.0,
                false,
                sub,
                StringAlignmentCenter,
                StringAlignmentNear,
            );
        } else {
            for (i, dv) in rows.iter().enumerate() {
                let y = HEAD_H as f32 + i as f32 * ROW_H as f32;
                let ok = dv.ok && dv.battery.is_some();
                let (pct_text, pct_color) = match (ok, dv.battery) {
                    (true, Some(b)) => {
                        let color = if dv.charging {
                            blue
                        } else if b <= data.low_threshold {
                            red
                        } else {
                            green
                        };
                        (format!("{}%", b), color)
                    }
                    _ => ("--".to_string(), faint),
                };

                // 设备名
                let name = device_display_name(dv);
                gfx.text(
                    &name,
                    18.0,
                    y + 10.0,
                    200.0,
                    20.0,
                    13.0,
                    true,
                    text,
                    StringAlignmentNear,
                    StringAlignmentNear,
                );

                // 右侧大号百分比
                gfx.text(
                    &pct_text,
                    (w - 18 - 96) as f32,
                    y + 8.0,
                    96.0,
                    26.0,
                    20.0,
                    true,
                    pct_color,
                    StringAlignmentFar,
                    StringAlignmentNear,
                );

                // 状态副标题
                let state = if !dv.linked {
                    "离线/休眠"
                } else if dv.charging {
                    "充电中"
                } else if dv.full {
                    "已充满"
                } else {
                    "在线"
                };
                let sub_line = format!("{} · {}", dv.kind.label(), state);
                gfx.text(
                    &sub_line,
                    18.0,
                    y + 33.0,
                    190.0,
                    16.0,
                    11.0,
                    false,
                    sub,
                    StringAlignmentNear,
                    StringAlignmentNear,
                );

                // 电量进度条
                let bar_x = 18.0;
                let bar_y = y + 54.0;
                let bar_w = (w - 36) as f32;
                let bar_h = 6.0;
                gfx.fill_round(bar_x, bar_y, bar_w, bar_h, 3.0, track);
                if ok {
                    if let Some(b) = dv.battery {
                        let fw = bar_w * (b.clamp(0, 100) as f32 / 100.0);
                        if fw > 0.5 {
                            gfx.fill_round(bar_x, bar_y, fw.max(bar_h), bar_h, 3.0, pct_color);
                        }
                    }
                }

                if i + 1 < rows.len() {
                    gfx.line(
                        18.0,
                        y + ROW_H as f32,
                        (w - 18) as f32,
                        y + ROW_H as f32,
                        1.0,
                        border,
                    );
                }
            }
        }

        // 底部提示
        let foot_y = (HEAD_H + body_h) as f32;
        gfx.line(18.0, foot_y, (w - 18) as f32, foot_y, 1.0, border);
        gfx.text(
            "左键点击卡片打开主窗口",
            0.0,
            foot_y,
            w as f32,
            FOOT_H as f32,
            11.0,
            false,
            sub,
            StringAlignmentCenter,
            StringAlignmentCenter,
        );
    }

    // UpdateLayeredWindow 提交
    let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
    let mut tb_rect = RECT::default();
    let _ = GetWindowRect(taskbar, &mut tb_rect);
    let mut px = tb_rect.right - 12 - w;
    let mut py = tb_rect.top - 10 - h;
    if tb_rect.top < 80 {
        py = tb_rect.bottom + 10;
    }
    if px < 8 {
        px = 8;
    }
    if py < 8 {
        py = 8;
    }

    let _ = SetWindowPos(
        hwnd,
        None,
        px,
        py,
        w,
        h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );

    let pt_src = POINT { x: 0, y: 0 };
    let size = windows::Win32::Foundation::SIZE { cx: w, cy: h };
    let blend = BLENDFUNCTION {
        BlendOp: 0,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: 0,
    };
    let _ = UpdateLayeredWindow(
        hwnd,
        hdc,
        Some(&POINT { x: px, y: py }),
        Some(&size),
        mem_dc,
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    // 圆角裁剪（与绘制圆角一致）
    let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, 24, 24);
    let _ = SetWindowRgn(hwnd, rgn, true);

    // 清理
    let _ = SelectObject(mem_dc, old);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
    let _ = ReleaseDC(None, hdc);

    rect.left = px;
    rect.top = py;
    rect.right = px + w;
    rect.bottom = py + h;
    *last_sig = signature(data);
}

fn device_display_name(dv: &DeviceState) -> String {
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
