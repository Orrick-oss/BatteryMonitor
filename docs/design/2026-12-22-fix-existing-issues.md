# BatteryMonitor 2.0 现有问题修复 设计文档

**日期：** 2026-12-22
**适用仓库：** `D:\BatteryMonitor2`（Rust 2.0，单二进制四角色：安装向导 / 卸载向导 / 守护进程 / 主程序）

**Intent & Why：** 2.0 重写已具备完整功能（原生主窗口、托盘、悬浮卡片、WinRT Toast、安装/卸载向导），但代码走查发现一批已确认的缺陷：从 1.0 升级会丢配置与历史、走势图数据串台、卸载「保留设置」却删除配置、卸载完成页文案错误、安装失败无提示、轮询期间界面卡顿、GDI 对象泄漏、主窗口缩放异常、走势图悬停是死代码。目标是在不改变界面结构与交互方式的前提下，把这些已确认的问题修掉，让 2.0 可以放心替换 1.0 并对外发布。

## Goals / Non-goals / Anti-goals

**Goals**

1. 1.0（Node 版）用户升级到 2.0 时，配置（低电阈值、历史天数、偏移、开机自启等）与电量历史完整保留。
2. 各设备走势图只显示本设备数据；1.0 历史中缺 `d` 字段的旧记录归入 `mchose`。
3. 卸载向导「保留电量历史与设置」真正保留 `config.json` 与 `data\`；完成页按安装/卸载显示正确文案。
4. 安装/卸载失败时在向导配置页显示错误原因，不再静默退回。
5. 轮询（最长约 14 秒）不再持有全局互斥量，主窗口/悬浮卡片/托盘在轮询期间保持响应。
6. 修复绘制资源泄漏与主窗口尺寸、滚动上限问题；恢复 1.0 状态页已有的走势图悬停查看（时间 + 电量）。

**Non-goals（本次不做）**

- 不改整体 UI 风格（不重做圆角卡片、图标、配色、字体）。
- 不把向导的目录输入框改成原生 Edit 控件（中文输入法/粘贴不在本次范围）。
- 不引入新依赖、不改协议实现（`protocol.rs` 的 HID 查询逻辑不动）。
- 不做多语言、不做自动更新、不改安装/卸载的命令行角色判定规则。
- 不为既有死代码做无关重构（仅删除本次改动产生的孤立代码）。

**Anti-goals（做了也算失败）**

- 升级迁移时覆盖/损坏 2.0 已有的 `config.json` 或 `data\history.jsonl`。
- 清理旧版 `app\` 目录时误删用户自己的同名目录（必须确认含 1.0 特征文件才删）。
- 为修卡顿而让轮询结果丢失、历史记录漏写或低电提醒重复触发。
- 修复引入新的编译警告，或让 release 体积明显增大。

## Constraints

- Windows 10/11 x64，Rust edition 2021，`windows` 0.58，`hidapi` 2，`panic = "abort"`，release 启用 LTO + strip。
- 工具链在 `D:\Tools\cargo`（`PATH` 需包含 `D:\Tools\cargo\bin`，`CARGO_HOME=D:\Tools\cargo`，`RUSTUP_HOME=D:\Tools\rustup`）；本机未装 clippy。
- 当前机器状态：1.0 仍装在 `%LOCALAPPDATA%\Programs\BatteryMonitor`（含 `app\config.json`、`app\data\history.jsonl`）；2.0 已装在 `D:\Programs\BatteryMonitor` 且有正在运行的实例（`BatteryMonitor.exe`）。
- 单二进制按文件名/位置/参数分角色；安装目录结构为 `BatteryMonitor.exe`、`Uninstall.exe`、`install.json`、`config.json`、`battery.ico`、`data\`。

## 已确认的问题清单（证据）

| # | 问题 | 证据 |
|---|---|---|
| 1 | 1.0→2.0 迁移源不对：只读 `%LOCALAPPDATA%\BatteryMonitor\app`，而 1.0 默认装在 `%LOCALAPPDATA%\Programs\BatteryMonitor\app`（本机两处都在，实际升级目录 `dir\app` 也不读） | `installer.rs:458-482`；1.0 `scripts/bootstrap.js:59,330-340` |
| 2 | 配置键名不兼容：1.0 与安装器预写默认配置用 `pollMs/batteryOffset/lowThreshold/autoOpen/historyDays`，Rust `Config` 只认 snake_case（无 alias），升级后这些设置静默回落默认值 | `installer.rs:596-600`，`types.rs:79-95` |
| 3 | 1.0 早期历史记录没有 `d` 字段，`HistoryRecord.d` 无默认值，加载时被静默丢弃 | `types.rs:177-179`，`history.rs:28-42`；本机 1.0 history 2018 行中有 25 行无 `d` |
| 4 | 走势图串台：`p.d.is_empty() || p.d == key || key == "mchose"` 让 `mchose` 卡片包含所有设备记录 | `window.rs:1091-1096` |
| 5 | 卸载勾选「保留电量历史与设置」时清理脚本仍删除 `config.json` | `installer.rs:674-682` |
| 6 | 卸载完成页显示「已安装到 <目录>」（`paint_done` 不区分安装/卸载） | `wizard.rs:590-594`，`installer.rs:748-751` |
| 7 | 安装/卸载出错后 `phase` 回到配置页，但错误文本从不显示 | `wizard.rs:190-208, 460-526` |
| 8 | 轮询在持有 `daemon` 互斥量时执行 HID 查询（AULA 最长 ~5.2s、ATK 最长 ~9s）；主窗口线程每 2s 取快照也要锁同一互斥量 → 轮询期间窗口/卡片/托盘事件卡顿 | `main.rs:174-185`，`daemon.rs:147-278`，`window.rs:92-102`，`protocol.rs:267-309, 589-634` |
| 9 | `paint_ring` / `paint_chart` 在画笔仍被选入 DC 时 `DeleteObject` → 删除失败、画笔句柄泄漏；且恢复旧画笔顺序错误 | `window.rs:1047-1068, 1098-1129` |
| 10 | 主窗口样式含 `WS_THICKFRAME/WS_MAXIMIZEBOX`，但绘制固定 780×620 内存位图，外框尺寸直接传 `WIN_W×WIN_H`（客户区实际约 764×581），最大化/拉伸后未绘制区域花屏；滚动上限多减了 `TITLE_H` | `window.rs:256-269, 840-882, 439-455` |
| 11 | 走势图悬停提示是死代码：`chart_key_for` 恒返回 `None`，`hover_chart/hover_pos` 绘制时从未使用（1.0 状态页有该功能） | `window.rs:396-405, 472-475` |
| 12 | 托盘「立即刷新」会在刷新时顺带弹出主窗口 | `main.rs:311-317` |

顺带清理（低风险、一并处理）：`Config.port` 已无用途；`wizard.rs` 副标题硬编码版本号可保留不动；`window.rs` 副标题「每分钟自动轮询」与实际自适应 12s/60s 不符；`hovercard` 隐藏时 `!keep` 日志每 180ms 一条。

## Approaches

**方案 A：只修数据与文案层缺陷（#1–#7、#12）**
改动集中在 `installer.rs` / `types.rs` / `history.rs` / `wizard.rs` / `window.rs` 的过滤行，机械、易验证。代价：轮询卡顿（#8）、GDI 泄漏（#9）、窗口花屏（#10）、悬停缺失（#11）仍在，问题清单只解决一半。

**方案 B（推荐）：A + 线程/绘制层修正（#8–#11）**
在 A 的基础上：把轮询拆成后台线程（HID 查询不持锁，结果回主线程短暂加锁落库），修 GDI 释放顺序，主窗口改固定客户区尺寸并修正滚动上限，补回走势图悬停提示。覆盖全部已确认缺陷；改动局限在 `main.rs`/`daemon.rs`/`window.rs`，不改变界面布局与交互方式，也不动 `protocol.rs`。

**方案 C：B + 体验打磨**
再做向导原生目录输入框、悬浮卡片圆角与进度条、设备固定排序、安装向导可调整等。观感提升但扩大回归面，且与「修问题」目标无关。

**选择：方案 C（B + 体验打磨）** —— 用户于 2026-12-22 批准方案 C。实际纳入的打磨项：
1. 安装向导目录输入改为原生 Edit 控件（支持中文输入法/粘贴/选中），原「默认」按钮改为「浏览…」，调用系统文件夹选择对话框；窗口加 `WS_CLIPCHILDREN` 防止自绘覆盖子控件。
2. 悬浮卡片圆角（`SetWindowRgn` + 圆角矩形区域）与每行电量进度条。
3. 设备固定排序：迈从 → 狼蛛 → ATK → 其它（`Daemon::device_list` 统一排序，主窗口/卡片/托盘/提示共享）。
4. 安装向导路径可调整（原生输入 + 文件夹浏览），并保留错误可见、完成页文案修正。

## How（已定部分）

### 1. 配置兼容与 1.0 迁移（`types.rs` / `config.rs` / `installer.rs` / `history.rs`）

- `Config` 每个字段加 serde `alias`：`pollMs`、`batteryOffset`、`lowThreshold`、`autoOpen`、`historyDays`；删除 `port` 字段（旧文件里的 `port` 被 serde 忽略）。保存时仍写 snake_case。
- 安装器预写默认配置改用 canonical snake_case（与 `Config` 字段一致），内容仍为默认值。
- `HistoryRecord.d` 加 `#[serde(default)]`；`HistoryStore::new/load` 时把 `d` 为空的记录在内存中归一化为 `d = "mchose"`（1.0 早期记录只来自迈从）。**只改内存，不新增写盘路径**；后续正常重写文件（如保留天数清理）时自然落盘。
- 迁移源按优先级查找 `app` 目录：
  1. `<安装目录>\app`（同目录覆盖升级 1.0）
  2. `%LOCALAPPDATA%\Programs\BatteryMonitor\app`（1.0 默认安装位置）
  3. `%LOCALAPPDATA%\BatteryMonitor\app`（1.0 旧解包位置）
- 迁移规则（**按文件各自回退**，设计者定）：`config.json` 与 `data\history.jsonl` 各自从「第一个包含该文件的候选源」复制；候选源缺少其中一个文件不影响另一个文件继续向后找。
  - `config.json`：目标不存在且候选源存在 → 复制原始 JSON（靠 alias 解析）。**目标已存在一律不覆盖。**
  - `data\history.jsonl`：目标不存在或字节数为 0，且候选源存在该文件 → 复制。目标已有非空内容（例如 2.0 已运行写入新记录）则不合并、不覆盖 1.0 历史。空白/无有效记录不视为空，只认「不存在或 0 字节」。
  - 先迁移、后写默认配置。
- 迁移完成后，若安装目录下存在 `app\` 且包含 `daemon.js` 或 `battery.js`（1.0 特征），删除该 `app\` 目录（仅限安装目录自身，不碰其它位置）；其它候选源目录保持原样不删。

### 2. 走势图数据归属（`window.rs` / `history.rs`）

- `paint_chart` 过滤条件改为 `p.ok == 1 && p.b.is_some() && p.d == key`。
- 不再用 `key == "mchose"` 通配；旧记录归属统一靠加载时归一化 `d`。

### 3. 卸载保留设置与完成页文案（`installer.rs` / `wizard.rs`）

- `schedule_cleanup(keep_data = true)`：删除 `BatteryMonitor.exe`、`Uninstall.exe`、`install.json`、`battery.ico`；**保留** `config.json`、`data\`；若存在 1.0 残留 `app\`（含 `daemon.js`/`battery.js`）则删除。
- `keep_data = false`：保持现有整目录删除逻辑（`rd /s /q` + 重试）。
- `do_uninstall` 的 `result` 增加 `keepData` 语义已在；`wizard.rs::poll_progress` 按 `kind` 生成 `done_text`：
  - 安装：`已安装到 <dir>`（result.dir）
  - 卸载：`已卸载，电量历史与设置已保留` / `已卸载，程序文件已清理`
- `paint_done` 直接显示 `done_text`，为空时回退「操作已完成，可关闭此窗口。」。

### 4. 向导错误可见（`wizard.rs`）

- `WizardUi` 增加 `error_msg: Option<String>`；`poll_progress` 读到 `state.error` 时记录并回到 `Config` 阶段；`start_install/start_uninstall` 时清空。
- 配置页在按钮上方（或提示行位置）用红色显示 `error_msg`；错误文本单行，过长用 `DrawTextW` + `DT_END_ELLIPSIS` 截断。

### 5. 轮询不再持锁（`daemon.rs` / `main.rs`）

- `Daemon::poll(trigger)` 拆为 `Daemon::apply_results(results: Vec<BatteryResult>, trigger: &str)`，内部逻辑与现在完全一致（设备更新、历史落盘、充电/低电 Toast、未出现设备标记离线、`boot_done`）。
- 启动时：先 `protocol::query_all()` 再 `apply_results(..., "boot")`，然后创建窗口/卡片/托盘（保证首屏即有数据）。
- 启动后创建轮询工作线程：持有 `SharedDaemon`、触发通道（`"auto"` / `"manual"`）、完成通知通道。循环逻辑：等到「触发」或「距上次轮询达到当前 `poll_interval_ms()`」→ 调 `query_all()`（不持锁）→ 短暂加锁 `apply_results` → 通知主线程。
- 主线程循环：收到 `"manual"` 触发发送到工作线程；收到完成通知后调用 `update_card_data` 与 `update_tray`；主线程自身不再执行 HID 查询。
- 「立即刷新」不再弹出主窗口。
- 退出流程不变（托盘 `Quit` → 删图标 → 关卡片/主窗口 → 退出进程）。

### 6. GDI 资源释放（`window.rs`）

- `paint_ring`：底环画完后先 `SelectObject` 恢复旧画笔再删底环画笔；前景弧同理。
- `paint_chart`：网格线画完恢复并删除；前景折线画完恢复并删除；不在「画笔仍选入 DC」时调用 `DeleteObject`。
- 删除 `paint_content` 中未使用的 `title_brush`。

### 7. 主窗口尺寸与滚动（`window.rs`）

- 主窗口改为固定尺寸：样式 `WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX`，用 `AdjustWindowRectEx` 由客户区 780×620 反推外框尺寸，保证客户区正好 780×620。
- 滚动上限改为 `(content_h - WIN_H).max(0)`；`content_h` 由布局函数返回，保持现有「整页滚动」行为。
- 副标题改为「自动轮询 · 数据仅保存在本机」。

### 8. 走势图悬停提示（`window.rs`）

- `WinState` 增加 `chart_rects: Vec<(String, RECT)>`，每次绘制时记录各设备走势图的客户区矩形（随滚动偏移同步）。
- `WM_MOUSEMOVE`：命中某个走势图矩形时记录 `hover_chart` 与 `hover_pos`，并在悬停点变化时 `InvalidateRect`；移出时清空并重绘。
- `paint_chart`：该卡片处于悬停且有效数据点 ≥ 2 时，按鼠标 x 沿时间轴线性映射，取**时间戳最近**的数据点；竖向参考线画在该点实际像素位置（与高亮圆点对齐），并画小提示框显示本地时间（`MM-DD HH:MM`）与电量百分比；提示框限制在图表矩形内不越界。
- 数据点少于 2 个（显示「记录积累中…」）或鼠标在图表外时不画悬停。

### 9. 小清理

- `Config.port` 移除（连同安装器默认配置里的 `port`）。
- `hovercard.rs` 隐藏卡片时不再每 tick 打 `!keep` 日志（删除该行日志语句）。
- `daemon.rs` 中 `tooltip_text` / 卡片 / 主窗口对设备排序不强制改造（本次不做，避免牵动界面）。

**验证目标（实现阶段按此逐条验证）**

1. 单元测试：v1 `camelCase` 配置 → `Config` 字段值正确；安装器默认配置写出后能被 `load_config` 解析且数值符合默认；`d` 为空的 v1 记录能加载并归到 `mchose`；`chart points` 过滤（mchose 不含 atk/aula）；迁移候选源顺序与「目标已存在不覆盖」；清理脚本内容（保留/不保留两种分支，用临时目录断言）。
2. `cargo test` 全通过；`cargo build --release` 0 警告 0 错误，产物大小与当前 584KB 同量级。
3. 真机验证：安装到临时目录 + 指向含模拟 1.0 `app\` 的目录，确认 config/history 被迁移且 1.0 `app\` 被清理；启动后主窗口可滚动、缩放被禁止；悬停走势图出现时间/电量提示；轮询进行时拖动/悬停窗口不卡顿；卸载向导完成页文案正确；勾选保留数据后 `config.json` 与 `data\` 仍在。
4. 更新 `dist\BatteryMonitor.exe`、`dist\BatteryMonitor-Setup-2.0.0.exe`，并替换 `D:\Programs\BatteryMonitor\BatteryMonitor.exe` 后重启验证。

## Left to the builder（实现者自决）

- 工作线程的具体同步原语（`mpsc` + `recv_timeout` 或 `Condvar`），只要保证轮询不持锁、手动触发不丢。
- 悬停提示框的像素尺寸、留白与配色细节（沿用现有深/浅主题色板）。
- 单元测试文件放置位置（`#[cfg(test)]` 模块或 `tests/`）。
- 错误行在配置页的具体 y 坐标，只要不遮挡现有控件且不超出窗口。
