# BatteryMonitor

Windows 外设电量常驻监视器 —— **Rust 原生实现（2.0）**。支持多品牌 2.4G 无线鼠标 / 键盘 / 耳机的实时电量查询、托盘常驻、悬浮卡片、低电量提醒与历史走势，全程无网页、无浏览器、无运行时依赖。

> 1.0 的 Node.js 版本仍保留在历史标签（`v1.0.x`）中；当前 `main` 分支为 2.0 Rust 重写版，升级安装会自动迁移 1.0 的配置与电量历史。

## 已支持的设备

| 设备 | 类型 | 连接 | 协议方案 |
|---|---|---|---|
| 迈从 MCHOSE A7 Pro | 鼠标 | 2.4G | Realtek，feature `0x11` + 取反编码（VID `0x5253` / `0x3837`） |
| 狼蛛 AULA F87 | 键盘 | 2.4G | Compx，report `0x13` 推送帧（VID `0x3554` & PID `0xFA09`） |
| ATK X1 V2 / X1 Pro / F1 / A9、VXE R1 系列 | 鼠标 | 2.4G | Nordic 双变体：`54L15`（64B，usagePage `0xFF05`）/ `52840`（17B，usagePage `0xFF02`） |

## 功能

- **托盘图标显示最低电量设备**：图标直接绘制百分比数字，绿 / 橙 / 红分级（低于阈值红色），一眼看到最该充电的设备。
- **左键弹出电量卡片**：点击托盘图标展开 / 收回圆角悬浮卡片；每台设备显示名称、状态、百分比与进度条；驻留 30 秒，点卡片外收起，点卡片打开主窗口。
- **原生主窗口**：每设备独立卡片（电量环、状态标签、类型与连接模式、走势图）；设置区可调低电提醒阈值、历史保留天数（1~365 天）、清理历史记录、打开程序目录；底部状态栏显示上次更新时间与各设备当前电量。
- **走势图悬停**：鼠标悬停曲线显示任意数据点的日期时间与电量。
- **低电量提醒**：低于阈值弹出 Windows 原生通知（WinRT Toast）；充电中不提醒，带充电冷却与连续 3 轮确认，避免误报。
- **自适应轮询**：设备齐全时 60 秒慢轮询；有设备离线 / 休眠 / 未连接时 12 秒快速探测，上线即识别。
- **历史记录**：电量历史以 JSONL 持久化在程序目录 `data\history.jsonl`，超期自动清理。
- **开机自启**：托盘右键菜单可开关，写入当前用户注册表 `Run` 项。
- **单二进制四角色**：同一 exe 按文件名 / 运行位置 / 参数判定为安装向导、卸载向导或守护进程；安装包即主程序副本。
- **无控制台闪窗**：GUI 子系统，后台子进程统一 `CREATE_NO_WINDOW`。
- **完全离线**：不联网、不依赖 WebView2 / Node / .NET 运行时。

## 下载与安装

到 [Releases](https://github.com/Orrick-oss/BatteryMonitor/releases) 下载 `BatteryMonitor-Setup-2.0.0.exe` 并双击运行：

1. 选择安装目录（默认 `%LOCALAPPDATA%\Programs\BatteryMonitor`，只装当前用户，无需管理员权限，也可装到其他磁盘）。
2. 勾选是否创建桌面快捷方式、是否开机自动启动。
3. 点击「安装」，完成后程序自动在后台运行，托盘出现电量图标。

安装目录结构：

```
BatteryMonitor\
  BatteryMonitor.exe   主程序（安装目录内即守护进程）
  Uninstall.exe        卸载程序（同一 exe 的硬链接副本）
  battery.ico          程序图标
  install.json         安装信息（版本、安装时间）
  config.json          用户配置（阈值、历史天数、轮询间隔）
  data\                电量历史、运行日志、动态托盘图标缓存
```

托盘图标 **左键** 弹出 / 收回电量卡片；**右键** 菜单：开机自启开关、立即刷新、打开程序目录、退出。

## 从 1.0 升级

直接运行 2.0 安装包覆盖安装即可。安装器会优先读取已有 2.0 数据（不覆盖），否则从以下位置迁移 1.0 配置与历史：

- `<安装目录>\app\`
- `%LOCALAPPDATA%\Programs\BatteryMonitor\app\`
- `%LOCALAPPDATA%\BatteryMonitor\app\`

配置键名兼容 1.0 的 camelCase（`pollMs` / `lowThreshold` / `autoOpen` / `historyDays`），写出统一为 snake_case；1.0 历史中缺少 `d` 字段的旧记录归入 `mchose`。

## 卸载

- 开始菜单 → BatteryMonitor → 卸载 BatteryMonitor
- Windows 设置 → 应用 → 已安装的应用 → BatteryMonitor → 卸载
- 或直接运行安装目录中的 `Uninstall.exe`

卸载会先结束运行中的程序，再删除程序文件、快捷方式与注册表项；默认同时删除配置与历史，卸载向导可勾选「保留电量历史与设置」。

## 命令行参数

```bash
# 静默安装 / 卸载
BatteryMonitor-Setup-2.0.0.exe --silent --dir=D:\Programs\BatteryMonitor
Uninstall.exe --silent --keep-data

# 强制指定角色
BatteryMonitor.exe --install | --uninstall

# 守护进程
BatteryMonitor.exe --open          # 启动并打开主窗口
BatteryMonitor.exe --no-open       # 仅托盘常驻（开机自启用）
BatteryMonitor.exe --no-tray       # 不创建托盘（调试）
BatteryMonitor.exe --card          # 启动后直接弹出卡片
```

## 构建

要求：Windows 10/11 x64、Rust 工具链（edition 2021）。源码运行调试：

```powershell
$env:PATH = "D:\Tools\cargo\bin;$env:PATH"
$env:CARGO_HOME = "D:\Tools\cargo"
$env:RUSTUP_HOME = "D:\Tools\rustup"

cargo build --release
# 产物: target\release\batterymonitor.exe
```

打包（生成安装包与主程序副本到 `dist\`）：

```bat
scripts\package.bat
REM dist\BatteryMonitor-Setup-2.0.0.exe
REM dist\BatteryMonitor.exe
```

> 源码直接运行时，程序目录即 exe 所在目录；没有 `install.json` 且非安装目录内时，双击会进入安装向导。调试守护进程请从安装目录运行，或使用 `--install` / `--uninstall` 显式指定角色。

## 项目结构

```
src\
  main.rs        入口：参数解析、单实例、托盘 / 卡片 / 轮询主循环
  daemon.rs      状态机：轮询调度、低电判定、历史落库、自适应间隔
  protocol.rs    HID 协议：迈从（Realtek）、狼蛛（Compx）、ATK/VXE（Nordic）
  history.rs     历史记录加载、归一化与裁剪
  types.rs       配置与共享数据结构
  config.rs      配置读写
  window.rs      原生主窗口（GDI+ 绘制、走势图、设置交互）
  hovercard.rs   悬浮电量卡片（分层窗口）
  tray.rs        托盘图标与右键菜单
  icontray.rs    托盘动态图标生成（按电量绘制百分比数字）
  icongen.rs     图标资源路径与程序图标
  ui.rs          GDI+ 绘制封装（圆角、路径、文本度量）
  toast.rs       WinRT Toast 通知
  startup.rs     开机自启（注册表 Run）
  installer.rs   安装 / 卸载逻辑与命令行角色分发
  wizard.rs      安装 / 卸载向导窗口
  logger.rs      运行日志
assets\          程序图标
docs\            设计文档与更新日志
scripts\         打包脚本
```

## 文档

- [更新日志](docs/CHANGELOG.md)
- [2.0 问题修复设计文档](docs/design/2026-12-22-fix-existing-issues.md)

## 已知限制

- 键盘 / 鼠标休眠时接收器可能读不到电量，界面显示「离线 / 休眠」，按任意键唤醒后恢复。
- 部分键盘固件电量为分档粗报（例如 90%~100% 均报 100%）。
- 迈从接收器首次读取为热身帧，可能需要重试；程序已内置重试逻辑。
- 仅支持 Windows 10/11 x64。

## 协议参考与致谢

协议细节参考了以下开源项目（仅作研究对照，未随仓库分发其代码）：

- [2.4G-battery-viewer](https://github.com/yszyszysz233/2.4G-battery-viewer)
- [FerrisPulse 灵脉](https://github.com/Ferris-echo/FerrisPulse)
- [vigil-watt](https://github.com/evren-oct/vigil-watt)
- [offline-mchose](https://github.com/Rapou7/offline-mchose)

## 许可

[MIT](LICENSE)
