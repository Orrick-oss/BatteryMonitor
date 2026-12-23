//! 电量历史存储（JSONL），含保留天数自动清理

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::HistoryRecord;

const MAX_HISTORY: usize = 20000;

pub struct HistoryStore {
    path: PathBuf,
    records: Vec<HistoryRecord>,
    queue: Vec<HistoryRecord>,
}

impl HistoryStore {
    pub fn new(path: PathBuf) -> Self {
        let records = Self::load(&path);
        HistoryStore {
            path,
            records,
            queue: Vec::new(),
        }
    }

    fn load(path: &PathBuf) -> Vec<HistoryRecord> {
        let mut result = Vec::new();
        if let Ok(s) = fs::read_to_string(path) {
            for line in s.lines().skip(0) {
                if let Ok(mut r) = serde_json::from_str::<HistoryRecord>(line) {
                    // 1.0 早期记录没有 d 字段（只来自迈从），在内存中归一化
                    if r.d.is_empty() {
                        r.d = "mchose".to_string();
                    }
                    result.push(r);
                }
            }
            // 只保留最后 20000 条
            if result.len() > MAX_HISTORY {
                result = result.split_off(result.len() - MAX_HISTORY);
            }
        }
        result
    }

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    pub fn record(&mut self, mut rec: HistoryRecord) {
        rec.t = Self::now_ms();
        self.records.push(rec.clone());
        if self.records.len() > MAX_HISTORY {
            self.records.drain(0..self.records.len() - 18000);
        }
        self.queue.push(rec);
        self.flush_queue();
    }

    fn flush_queue(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let lines: Vec<String> = self
            .queue
            .drain(..)
            .map(|r| serde_json::to_string(&r).unwrap_or_default())
            .collect();
        let content = lines.join("\n") + "\n";
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = f.write_all(content.as_bytes());
        }
    }

    pub fn records(&self) -> &[HistoryRecord] {
        &self.records
    }

    /// 保留天数清理，返回移除条数
    pub fn apply_retention(&mut self, days: i32) -> usize {
        let cutoff = Self::now_ms() - (days.max(1) as u64) * 86400_000;
        let before = self.records.len();
        self.records.retain(|r| r.t >= cutoff);
        let removed = before - self.records.len();
        if removed > 0 {
            self.flush_queue();
            self.rewrite_file();
        }
        removed
    }

    pub fn clear(&mut self) {
        self.flush_queue();
        self.records.clear();
        self.queue.clear();
        let _ = fs::write(&self.path, "");
    }

    fn rewrite_file(&self) {
        let content: String = self
            .records
            .iter()
            .map(|r| serde_json::to_string(r).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        let content = if content.is_empty() {
            String::new()
        } else {
            content + "\n"
        };
        let _ = fs::write(&self.path, content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_normalizes_missing_device_to_mchose() {
        let p = std::env::temp_dir().join(format!(
            "bm-hist-test-{}.jsonl",
            std::process::id()
        ));
        let content = "{\"t\":100,\"ok\":1,\"b\":50}\n{\"d\":\"atk\",\"t\":200,\"ok\":1,\"b\":70}\n";
        fs::write(&p, content).unwrap();
        let hs = HistoryStore::new(p.clone());
        let recs = hs.records();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].d, "mchose");
        assert_eq!(recs[1].d, "atk");
        let _ = fs::remove_file(&p);
    }
}
