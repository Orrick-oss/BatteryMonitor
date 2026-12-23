@echo off
REM ============================================================
REM  BatteryMonitor 2.0 打包脚本（Rust 重写版）
REM  产物: dist\BatteryMonitor-Setup-2.0.0.exe  （安装包）
REM        dist\BatteryMonitor.exe              （主程序，与安装包同体）
REM
REM  说明: Rust 版是单二进制。同一 exe 按「运行位置」判定角色：
REM        下载目录双击 → 安装向导；安装目录内 → 守护进程。
REM        因此「安装包」就是主程序的一份副本。
REM ============================================================
@echo off
setlocal

set VER=2.0.0
set ROOT=%~dp0..
set DIST=%ROOT%\dist
set EXE=%ROOT%\target\release\batterymonitor.exe

if not exist "%EXE%" (
  echo [错误] 未找到 %EXE%，请先运行 cargo build --release
  exit /b 1
)

echo [1/3] 创建 dist 目录
if not exist "%DIST%" mkdir "%DIST%"

echo [2/3] 复制主程序与安装包
copy /Y "%EXE%" "%DIST%\BatteryMonitor.exe" >nul
copy /Y "%EXE%" "%DIST%\BatteryMonitor-Setup-%VER%.exe" >nul

echo [3/3] 完成
echo    安装包  %DIST%\BatteryMonitor-Setup-%VER%.exe
echo    主程序  %DIST%\BatteryMonitor.exe
for %%F in ("%DIST%\BatteryMonitor-Setup-%VER%.exe") do echo    大小    %%~zF 字节

endlocal
