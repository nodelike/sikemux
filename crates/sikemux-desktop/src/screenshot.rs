//! Append-only SHA-256 screenshot deduplication (KV-cache friendly).
//! When consecutive captures of the same window & crop have identical SHA-256 hashes,
//! omits duplicate image payloads up to MAX_DEDUP_STREAK times.

use std::collections::{HashMap, VecDeque};

use crate::tree::Rect;

const MAX_DEDUP_STREAK: u8 = 2;
const MAX_CACHE_ENTRIES: usize = 16;

#[derive(Clone, Debug, Default)]
pub struct ScreenshotCache {
    last: HashMap<(u64, String), (String, u8)>,
    order: VecDeque<(u64, String)>,
}

impl ScreenshotCache {
    pub fn check_and_record(&mut self, window_id: u64, crop: Option<Rect>, sha256: &str) -> bool {
        let crop_key = match crop {
            Some(c) => format!(
                "{}:{}:{}:{}",
                c.x.round() as i32,
                c.y.round() as i32,
                c.w.round() as i32,
                c.h.round() as i32
            ),
            None => "full".into(),
        };
        let key = (window_id, crop_key);
        if let Some((prev_hash, streak)) = self.last.get_mut(&key) {
            if prev_hash == sha256 && *streak < MAX_DEDUP_STREAK {
                *streak += 1;
                return true;
            }
        }
        if !self.last.contains_key(&key) {
            while self.last.len() >= MAX_CACHE_ENTRIES {
                if let Some(oldest) = self.order.pop_front() {
                    self.last.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(key.clone());
        }
        self.last.insert(key, (sha256.to_owned(), 0));
        false
    }
}
