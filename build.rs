//! 构建脚本：把 exe 图标、版本信息、公司名等写入 Windows 资源段
//! （资源管理器/任务栏/快捷方式显示用）

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/battery.ico");
    res.set("FileDescription", "BatteryMonitor 外设电量监视");
    res.set("ProductName", "BatteryMonitor");
    res.set("CompanyName", "BatteryMonitor");
    res.set("LegalCopyright", "BatteryMonitor");
    res.set_version_info(winres::VersionInfo::PRODUCTVERSION, 0x0002_0000_0000_0000);

    if let Err(e) = res.compile() {
        eprintln!("资源嵌入失败: {}", e);
    }
}
