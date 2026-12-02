//! Small watch page features kept out of `watch.rs`: the views and upload age
//! beside the channel, and Ctrl + wheel resizing of the up-next thumbnails.
use super::WatchPage;
use crate::api::json::{parse_relative_time, relative_from_ts};
use crate::api::types::{VideoItem, WatchInfo};
use crate::store;
use gpui_kit::prelude::*;
use gpui_kit::*;

/// Thumbnail width change, in px, per Ctrl + wheel notch.
const ZOOM_STEP: u32 = 12;
/// Line height that turns a line-based wheel delta into pixels; only the sign is used.
const WHEEL_LINE_HEIGHT: f32 = 20.;

/// The views and the upload age, in a column beside the subscribe button.
pub(super) fn views_and_age(w: &WatchInfo, card: &VideoItem, hide_views: bool, color: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .text_xs()
        .text_color(color)
        .when(!hide_views && !w.views_text.is_empty(), |d| d.child(w.views_text.clone()))
        .child(upload_age(w, card))
}

/// How long ago the video went up ("3 days ago"): from the exact upload time when
/// the WEB player gave one, else from the card that opened the video, else YouTube's text.
fn upload_age(w: &WatchInfo, card: &VideoItem) -> String {
    w.published_ts
        .or(card.published_ts)
        .or_else(|| card.published_text.as_deref().and_then(parse_relative_time))
        .map(relative_from_ts)
        .unwrap_or_else(|| w.date_text.clone())
}

impl WatchPage {
    /// Ctrl + wheel over the up-next list resizes its thumbnails; a plain wheel scrolls.
    pub(super) fn zoom_up_next(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.modifiers.control {
            return;
        }
        let dy: f32 = e.delta.pixel_delta(px(WHEEL_LINE_HEIGHT)).y.into();
        if dy != 0.0 {
            store::update_settings(|s| {
                let w = s.up_next_thumbnail_width;
                let next = if dy > 0.0 { w.saturating_add(ZOOM_STEP) } else { w.saturating_sub(ZOOM_STEP) };
                s.up_next_thumbnail_width = next.clamp(*store::UP_NEXT_THUMBNAIL_WIDTHS.start(), *store::UP_NEXT_THUMBNAIL_WIDTHS.end());
            });
            cx.notify();
        }
        cx.stop_propagation();
    }

    /// Ctrl + wheel over the comments resizes their text; a plain wheel scrolls the page.
    pub(super) fn zoom_comments(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.modifiers.control {
            return;
        }
        let dy: f32 = e.delta.pixel_delta(px(WHEEL_LINE_HEIGHT)).y.into();
        if dy != 0.0 {
            store::update_settings(|s| {
                let p = s.comment_text_percent;
                s.comment_text_percent = if dy > 0.0 { p + 10 } else { p.saturating_sub(10) }.clamp(60, 250);
            });
            cx.notify();
        }
        cx.stop_propagation();
    }
}
