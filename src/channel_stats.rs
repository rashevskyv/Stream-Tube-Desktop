//! When each subscribed channel last uploaded, and its country, for cleaning up subscriptions.
use crate::api::types::Item;
use crate::api::{innertube, services};
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

const KEY: &str = "channel_stats";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChannelStat {
    /// newest upload; `Some(0)`: the channel has no videos; `None`: couldn't find out
    pub last_upload: Option<i64>,
    /// `Some("")`: the channel names no country; `None`: not fetched yet
    pub country: Option<String>,
}

pub type Stats = HashMap<String, ChannelStat>;

pub fn load() -> Stats {
    store::kv_get(KEY).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

fn save(s: &Stats) {
    if let Ok(j) = serde_json::to_string(s) {
        store::kv_set(KEY, &j);
    }
}

/// A channel nobody could check is never called inactive.
pub fn is_inactive(last_upload: Option<i64>, now: i64, days: u32) -> bool {
    last_upload.is_some_and(|t| now - t > i64::from(days) * 86400)
}

fn last_upload(id: &str) -> Option<i64> {
    // the RSS feed lists videos, Shorts and streams with exact dates
    let found = match services::channel_rss(id) {
        Ok((_, v)) => Some(v.iter().filter_map(|v| v.published_ts).max().unwrap_or(0)),
        Err(_) => innertube::channel(id, Some(crate::feed::VIDEOS_TAB)).ok().and_then(|p| {
            p.page
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Video(v) => v.published_ts,
                    _ => None,
                })
                .max()
        }),
    };
    let cached = store::feed_cache_get(id).and_then(|(v, _)| v.iter().filter(|v| !v.is_short).filter_map(|v| v.published_ts).max());
    found.map(|f| f.max(cached.unwrap_or(0)))
}

/// Checks every subscribed channel. `progress(done, total)` is called from worker threads.
pub fn scan(progress: impl Fn(usize, usize) + Send + Sync) {
    let subs = store::subscriptions();
    let stats = parking_lot::Mutex::new(load());
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    progress(0, subs.len());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while let Some(sub) = subs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let id = &sub.channel_id;
                    let known = stats.lock().get(id).and_then(|s| s.country.clone());
                    let stat = ChannelStat {
                        last_upload: last_upload(id),
                        country: known.or_else(|| innertube::channel_country(id).ok()),
                    };
                    let n = done.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut all = stats.lock();
                    all.insert(id.clone(), stat);
                    if n % 50 == 0 {
                        save(&all);
                    }
                    drop(all);
                    progress(n, subs.len());
                }
            });
        }
    });
    save(&stats.lock());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_only_when_known_and_older_than_the_limit() {
        let now = 1000 * 86400;
        assert!(is_inactive(Some(now - 366 * 86400), now, 365));
        assert!(!is_inactive(Some(now - 364 * 86400), now, 365));
        assert!(is_inactive(Some(0), now, 365));
        assert!(!is_inactive(None, now, 365));
    }

    #[test]
    #[ignore = "network"]
    fn reads_a_channel_country_and_last_upload() {
        let id = "UCX6OQ3DkcsbYNE6H8uQQuVA";
        let country = innertube::channel_country(id).unwrap();
        assert!(!country.is_empty(), "no country");
        assert!(services::channel_rss(id).is_ok_and(|(_, v)| !v.is_empty()));
    }
}
