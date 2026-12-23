//! 日志模块

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::Local;

pub struct Logger {
    path: PathBuf,
}

impl Logger {
    pub fn new(path: PathBuf) -> Self {
        Logger { path }
    }

    pub fn log(&self, msg: &str) {
        let ts = Local::now().format("%Y-%m-%dT%H:%M:%S%.3f");
        let line = format!("[{}] {}", ts, msg);
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{}", line);
        }
        // 也输出到控制台（有控制台时）
        println!("{}", line);
    }
}

// 全局 logger（通过 OnceLock 或 Mutex<Option> 共享）
pub static LOGGER: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();

pub fn init_logger(path: PathBuf) {
    let _ = LOGGER.set(Logger::new(path));
}

pub fn log(msg: &str) {
    if let Some(l) = LOGGER.get() {
        l.log(msg);
    } else {
        println!("[log] {}", msg);
    }
}

// 用于跨线程的日志（Mutex 保平安，实际 Logger::log 内部已 append 原子性靠 OS）
#[allow(dead_code)]
pub static LOG_MUTEX: Mutex<()> = Mutex::new(());
