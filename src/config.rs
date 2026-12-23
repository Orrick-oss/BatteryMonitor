//! 配置加载/保存

use std::fs;
use std::path::PathBuf;

use crate::types::Config;

pub fn config_path(app_dir: &PathBuf) -> PathBuf {
    app_dir.join("config.json")
}

pub fn load_config(app_dir: &PathBuf) -> Config {
    let path = config_path(app_dir);
    match fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}

pub fn save_config(app_dir: &PathBuf, cfg: &Config) {
    let path = config_path(app_dir);
    if let Ok(s) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(path, s);
    }
}
