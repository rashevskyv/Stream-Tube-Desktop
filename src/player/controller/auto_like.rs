//! Automatic likes and comments: a video watched to 80% or more, or one from a
//! channel the user is subscribed to, gets a like (and a comment) on the user's own account.
use super::{Player, PlayerEvent};
use crate::store;
use gpui_kit::*;

/// Share of the video that counts as watched.
const WATCHED: f64 = 0.8;
/// Seconds of a subscribed channel's video to play before it is liked, so skipping it doesn't like it.
const SUBSCRIBED_AFTER: f64 = 15.0;

impl Player {
    /// Called on every playback time update; likes and comments at most once per video.
    pub(super) fn auto_like_tick(&mut self, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        let comment_on = s.auto_comment && !s.llm_model.trim().is_empty();
        if !(s.auto_like_watched || s.auto_like_subscribed || comment_on) || self.paused || self.duration <= 0.0 {
            return;
        }
        let Some(v) = &self.video else { return };
        if self.auto_liked.as_deref() == Some(v.id.as_str()) {
            return;
        }
        let watched = self.time / self.duration >= WATCHED;
        let subscribed = self.time >= SUBSCRIBED_AFTER && v.channel_id.as_deref().is_some_and(store::is_subscribed);
        let id = v.id.clone();
        let like = (s.auto_like_watched && watched) || (s.auto_like_subscribed && subscribed);
        let comment = comment_on && (watched || subscribed);
        if !(like || comment) {
            return;
        }
        self.auto_liked = Some(id.clone());
        // a like or dislike the user already gave stays as it is
        if like && store::rating(&id) == 0 {
            crate::ui::pages::watch::set_rating(&id, 1, cx);
        }
        let key = format!("autocomment:{id}");
        if comment && store::kv_get(&key).is_none() {
            store::kv_set(&key, "1");
            cx.emit(PlayerEvent::AutoComment(id));
        }
    }
}

impl Player {
    /// Called on every playback time update: a video watched past the "counts as watched"
    /// share leaves Watch later, once per video, when that setting is on.
    pub(super) fn watch_later_tick(&mut self, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        if !s.watch_later_remove_watched || self.duration <= 0.0 || self.time / self.duration < s.watched_percent / 100.0 {
            return;
        }
        let Some(v) = self.video.clone() else { return };
        if self.wl_removed.as_deref() == Some(v.id.as_str()) {
            return;
        }
        self.wl_removed = Some(v.id.clone());
        if store::in_watch_later(&v.id) {
            crate::ui::cards::remove_from_watch_later_now(&v, cx);
        }
    }
}

impl Player {
    /// Takes a queue entry out; when the queue is Watch later, out of Watch later too.
    pub fn remove_queue_item(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.queue.len() {
            return;
        }
        let v = self.queue.remove(i);
        if let Some(cur) = self.queue_pos.filter(|c| *c > i) {
            self.queue_pos = Some(cur - 1);
        }
        if self.queue_is_watch_later {
            crate::ui::cards::remove_from_watch_later_now(&v, cx);
        }
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }

    /// Moves a queue entry; the playing video keeps playing.
    pub fn move_queue_item(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.queue.len() || to >= self.queue.len() {
            return;
        }
        let v = self.queue.remove(from);
        self.queue.insert(to, v);
        self.queue_pos = self.queue_pos.map(|c| match c {
            c if c == from => to,
            c if from < c && to >= c => c - 1,
            c if from > c && to <= c => c + 1,
            c => c,
        });
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }

    /// Drops watched videos from the queue (when the setting is on), except `keep`; returns where `keep` ended up.
    pub(super) fn sweep_watched(&mut self, keep: usize) -> usize {
        let s = store::settings_snapshot();
        if !s.queue_remove_watched {
            return keep;
        }
        let limit = s.watched_percent / 100.0;
        let history = store::progress_map();
        let current = self.queue_pos.and_then(|p| self.queue.get(p)).map(|v| v.id.clone());
        let live = if self.duration > 0.0 { self.time / self.duration } else { 0.0 };
        let keep_id = self.queue.get(keep).map(|v| v.id.clone());
        let before = self.queue.len();
        self.queue.retain(|v| {
            if Some(&v.id) == keep_id.as_ref() {
                return true;
            }
            let seen = if Some(&v.id) == current.as_ref() {
                live.max(history.get(&v.id).filter(|h| h.1 > 0.0).map_or(0.0, |h| h.0 / h.1))
            } else {
                history.get(&v.id).filter(|h| h.1 > 0.0).map_or(0.0, |h| h.0 / h.1)
            };
            seen < limit
        });
        let new_keep = keep_id.and_then(|id| self.queue.iter().position(|v| v.id == id)).unwrap_or(keep.min(self.queue.len().saturating_sub(1)));
        if self.queue.len() != before {
            self.queue_pos = Some(new_keep);
        }
        new_keep
    }
}

/// How the queue can be sorted.
#[derive(Clone, Copy)]
pub enum QueueSort {
    Newest,
    Oldest,
    Added,
}

impl Player {
    /// Sorts the queue; the playing video keeps playing, wherever it lands.
    pub fn sort_queue(&mut self, by: QueueSort, cx: &mut Context<Self>) {
        let added = self.queue_added.get_or_insert_with(|| self.queue.iter().map(|v| v.id.clone()).collect()).clone();
        let cur = self.queue_pos.and_then(|p| self.queue.get(p)).map(|v| v.id.clone());
        // videos without a date go last
        let date = |v: &crate::api::types::VideoItem| v.published_ts.or_else(|| v.published_text.as_deref().and_then(crate::api::json::parse_relative_time));
        match by {
            QueueSort::Newest => self.queue.sort_by_key(|v| std::cmp::Reverse(date(v).unwrap_or(i64::MIN))),
            QueueSort::Oldest => self.queue.sort_by_key(|v| date(v).unwrap_or(i64::MAX)),
            QueueSort::Added => self.queue.sort_by_key(|v| added.iter().position(|id| *id == v.id).unwrap_or(usize::MAX)),
        }
        self.queue_pos = cur.and_then(|id| self.queue.iter().position(|v| v.id == id));
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }
}
