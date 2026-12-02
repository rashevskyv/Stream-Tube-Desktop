//! Auto quality: drops a step when the cache is running dry faster than it fills,
//! goes back up when a lot is buffered and the connection has room for the next step.
use super::Player;
use crate::api::streams;
use crate::api::types::StreamInfo;
use gpui_kit::*;
use std::time::{Duration, Instant};

/// How often the tick looks at the cache.
const CHECK_EVERY: Duration = Duration::from_secs(3);
/// A cache speed under this (bytes/s) means the cache isn't filling: it says nothing about the connection.
const MIN_SPEED_SAMPLE: f64 = 50_000.0;
/// Bits/s of the audio that plays beside the picture.
const AUDIO_BITRATE: f64 = 160_000.0;
/// Starving: less than this many seconds are buffered...
const LOW_BUFFER_SECS: f64 = 6.0;
/// ...and the download is slower than this many times what the picture needs.
const STARVING_MARGIN: f64 = 1.2;
/// A step down waits this long after the last switch, so one stall can't drop several steps.
const DOWN_AFTER: Duration = Duration::from_secs(10);
/// After a step down, no step up for this long.
const NO_UP_AFTER_DOWN: Duration = Duration::from_secs(90);
/// A step up needs this many seconds buffered...
const UP_BUFFER_SECS: f64 = 25.0;
/// ...this long since the last switch...
const UP_AFTER: Duration = Duration::from_secs(45);
/// ...and a connection this many times faster than the next step needs.
const UP_MARGIN: f64 = 1.8;

/// Auto quality's state for the current video.
pub(super) struct AutoQuality {
    /// the tallest picture it allows right now (0 = no limit)
    cap: u32,
    checked: Instant,
    switched: Instant,
    no_up_until: Instant,
    /// smoothed download speed seen while the cache was filling, bytes/s
    net_est: f64,
}

impl Default for AutoQuality {
    fn default() -> Self {
        let now = Instant::now();
        Self { cap: 0, checked: now, switched: now, no_up_until: now, net_est: 0.0 }
    }
}

impl AutoQuality {
    /// A new video starts Auto at full quality again.
    pub(super) fn reset(&mut self) {
        self.cap = 0;
        self.net_est = 0.0;
    }

    /// Adds a cache speed reading (bytes/s) to the smoothed estimate, 40% weight on the newest.
    fn add_speed_sample(&mut self, dl: f64) {
        if dl > MIN_SPEED_SAMPLE {
            self.net_est = if self.net_est == 0.0 { dl } else { 0.6 * self.net_est + 0.4 * dl };
        }
    }
}

impl Player {
    /// The tallest picture to load: the user's pick, or for Auto (0) the best
    /// picture the connection has been keeping up with.
    pub(super) fn quality_to_load(&self) -> u32 {
        if self.quality == 0 { self.auto.cap } else { self.quality }
    }

    /// Runs on every playback position update; looks at the cache every few seconds
    /// and reloads at the next lower or higher quality when the connection calls for it.
    pub(super) fn auto_quality_tick(&mut self, cx: &mut Context<Self>) {
        if self.quality != 0 || self.loading || self.paused || self.seeking || self.audio_only || self.auto.checked.elapsed() < CHECK_EVERY {
            return;
        }
        let Some(info) = self.streams.clone() else { return };
        let Some(mpv) = self.mpv.clone() else { return };
        if info.is_live || info.hls_only {
            return;
        }
        self.auto.checked = Instant::now();
        let dl = mpv.get_f64("cache-speed").unwrap_or(0.0); // bytes/s
        self.auto.add_speed_sample(dl);
        let ahead = (self.cache_time - self.time).max(0.0);
        let heights = self.available_qualities(); // tallest first
        let cur = self.current_height();
        let Some(idx) = heights.iter().position(|&h| h == cur) else { return };
        let speed = self.speed;
        let need = |h: u32| needed_rate(&info, h, speed);
        let now = Instant::now();
        let starving = self.buffering || (ahead < LOW_BUFFER_SECS && dl > 0.0 && dl < need(cur) * STARVING_MARGIN);
        let target = if starving && idx + 1 < heights.len() && self.auto.switched.elapsed() > DOWN_AFTER {
            self.auto.no_up_until = now + NO_UP_AFTER_DOWN;
            Some(heights[idx + 1])
        } else if idx > 0
            && ahead >= UP_BUFFER_SECS
            && now >= self.auto.no_up_until
            && self.auto.switched.elapsed() > UP_AFTER
            && self.auto.net_est > need(heights[idx - 1]) * UP_MARGIN
        {
            Some(heights[idx - 1])
        } else {
            None
        };
        if let Some(h) = target {
            self.auto.cap = h;
            self.auto.switched = now;
            let t = self.time;
            self.load_current(Some(t), true, cx);
        }
    }
}

/// Bytes/s the picture at height `h` (plus audio) needs at playback speed `speed`.
fn needed_rate(info: &StreamInfo, h: u32, speed: f64) -> f64 {
    let video = info.video.iter().filter(|f| streams::fmt_class(f) == h).map(|f| f.bitrate as f64).fold(0.0, f64::max);
    (video + AUDIO_BITRATE) / 8.0 * speed
}
