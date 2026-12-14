//! The voice-over translation of the current video: asks Yandex for it
//! (`crate::api::vot`) and mixes it over the quieted original in mpv.
use super::Player;
use crate::api::{dub, vot::{self as yandex, Poll}};
use crate::i18n::tf;
use crate::player::mpv::Mpv;
use crate::store::{self, Settings};
use crate::ui::blocking;
use gpui_kit::*;
use std::time::Duration;

/// The voice-over translation's state for the current video.
#[derive(Clone, PartialEq)]
pub enum Vot {
    Off,
    /// asked for; Yandex said to come back in this many seconds
    Working(Option<u64>),
    /// playing, from this audio URL
    On(String),
    Failed(String),
}

impl Player {
    pub fn vot_active(&self) -> bool {
        matches!(self.vot, Vot::Working(_) | Vot::On(_))
    }

    /// Turns the translation on as a video starts, when the settings ask for it.
    pub(super) fn auto_start_vot(&mut self, s: &Settings, cx: &mut Context<Self>) {
        let wanted = self.streams.as_ref().is_some_and(|i| {
            !i.is_live && !i.is_music && !yandex::plays_as_is(i) && (s.vot_auto || (s.vot_fallback && yandex::lacks_dub(i, &dub::dub_prefs(s), &s.vot_lang)))
        });
        if wanted {
            self.vot_hold = true;
            self.toggle_vot(cx);
        }
    }

    /// While an automatic translation is on its way the video waits for it, paused.
    /// A Watch later video in a queue gives its place to the next one instead.
    pub(super) fn vot_hold_update(&mut self, cx: &mut Context<Self>) {
        if !self.vot_hold {
            return;
        }
        match self.vot {
            Vot::Working(wait) => {
                // Some(_): Yandex answered "not ready yet"; None: the first request is still out
                if wait.is_some() && self.let_next_play_first(cx) {
                    return;
                }
                if !self.paused {
                    self.set_paused(true, cx);
                }
            }
            _ => {
                self.vot_hold = false;
                if self.paused {
                    self.set_paused(false, cx);
                }
            }
        }
    }

    /// Swaps the current Watch later video with the next queue entry and plays that one;
    /// Yandex keeps rendering the translation meanwhile.
    fn let_next_play_first(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(pos), Some(v)) = (self.queue_pos, self.video.clone()) else { return false };
        if pos + 1 >= self.queue.len() || self.queue[pos].id != v.id || !store::in_watch_later(&v.id) {
            return false;
        }
        self.queue.swap(pos, pos + 1);
        crate::ui::toast(cx, tf!("The translation of \"{0}\" is not ready yet: the next video plays first", v.title));
        self.play_queue_index(pos, cx);
        cx.emit(super::PlayerEvent::QueueChanged);
        true
    }

    /// Picks the translation language and starts (or restarts) the translation in it.
    pub fn start_vot(&mut self, lang: &str, cx: &mut Context<Self>) {
        store::update_settings(|s| s.vot_lang = lang.to_string());
        if self.vot_active() {
            self.toggle_vot(cx); // off first; the old poll loop stops on its own
        }
        self.toggle_vot(cx);
    }

    /// Turns the translation off if it is on or on its way.
    pub fn stop_vot(&mut self, cx: &mut Context<Self>) {
        if self.vot_active() {
            self.toggle_vot(cx);
        }
    }

    /// Turns the voice-over translation on (asking Yandex for it) or off.
    pub fn toggle_vot(&mut self, cx: &mut Context<Self>) {
        // a new round even when turning off: it stops the old poll loop
        self.vot_gen += 1;
        let round = self.vot_gen;
        if self.vot_active() {
            self.vot = Vot::Off;
            self.apply_vot_mix();
            self.vot_hold_update(cx);
            cx.notify();
            return;
        }
        let Some(info) = self.streams.clone() else { return };
        let serial = self.load_serial;
        let lang = store::settings_snapshot().vot_lang.clone();
        self.vot = Vot::Working(None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let (info2, lang2) = (info.clone(), lang.clone());
                let step = blocking(move || yandex::translate(&info2, &lang2, first)).await;
                first = false;
                // what the round turns into, unless the user or a new video got there first
                let next = match step {
                    Ok(Poll::Wait(s)) => Vot::Working(Some(s)),
                    Ok(Poll::Ready(url)) => Vot::On(url),
                    Err(e) => Vot::Failed(e.to_string()),
                };
                let going = this
                    .update(cx, |p, cx| {
                        if !p.vot_round_current(serial, round) {
                            return false;
                        }
                        p.vot = next.clone();
                        if matches!(next, Vot::On(_)) {
                            p.apply_vot_mix();
                        }
                        p.vot_hold_update(cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                let Vot::Working(Some(wait)) = next else { return };
                if !going {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(wait)).await;
            }
        })
        .detach();
    }

    /// The translation round `round`, started for the video `serial`, is still waiting for Yandex.
    fn vot_round_current(&self, serial: u64, round: u64) -> bool {
        self.load_serial == serial && self.vot_gen == round && matches!(self.vot, Vot::Working(_))
    }

    /// Called on playback time updates: mpv drops the mix when the translation stream
    /// fails or the video track changes; put it back (checked at most every 10 s).
    pub(super) fn vot_watchdog(&mut self) {
        if !matches!(self.vot, Vot::On(_)) || self.loading || self.vot_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.vot_checked = Some(std::time::Instant::now());
        if self.mpv.as_ref().and_then(|m| m.get_string("lavfi-complex")).is_some_and(|s| s.is_empty()) {
            eprintln!("[vot] the translation mix was dropped; adding it again");
            self.apply_vot_mix();
        }
    }

    /// Mixes the translation over the quieted original (mpv plays one audio track
    /// at a time, so both go through `lavfi-complex`), or takes it out again.
    pub(super) fn apply_vot_mix(&self) {
        let Some(mpv) = self.mpv.clone() else { return };
        if self.loading {
            return; // FileLoaded applies it
        }
        let url = match &self.vot {
            Vot::On(url) => Some(url.clone()),
            _ => None,
        };
        // audio-add waits on the network: keep it off the UI thread
        std::thread::spawn(move || mix_translation(&mpv, url));
    }

    /// Sets how loud the original stays under the translation; a playing mix changes
    /// at once, without loading the translation again.
    pub fn set_vot_original_volume(&self, percent: u32) {
        store::update_settings(|s| s.vot_original_volume = percent);
        let Some(mpv) = &self.mpv else { return };
        if let Some(graph) = mpv.get_string("lavfi-complex").and_then(|g| with_original_volume(&g, original_volume())) {
            mpv.set("lavfi-complex", &graph);
        }
    }
}

/// The original voice's volume under the translation, 0–1.
fn original_volume() -> f64 {
    store::settings_snapshot().vot_original_volume.min(100) as f64 / 100.0
}

/// The mix `graph` with the original track (its first `volume`) set to `original`.
fn with_original_volume(graph: &str, original: f64) -> Option<String> {
    let (head, tail) = graph.split_once("volume=")?;
    let (_, rest) = tail.split_once("[a0]")?;
    Some(format!("{head}volume={original}[a0]{rest}"))
}

/// Drops any earlier translation track, then (with a `url`) adds the translation
/// and plays it over the turned-down original.
fn mix_translation(mpv: &Mpv, url: Option<String>) {
    let externals = external_audio_tracks(mpv);
    let had_mix = !externals.is_empty() || mpv.get_string("lavfi-complex").is_some_and(|s| !s.is_empty());
    mpv.set("lavfi-complex", "");
    for id in externals {
        let _ = mpv.command_sync(&["audio-remove", &id]);
    }
    let aid = mpv.get_string("aid").filter(|a| a.parse::<u32>().is_ok());
    let Some(url) = url else {
        // with lavfi-complex gone mpv keeps the old aid but plays nothing: select it again,
        // only when a mix was actually removed (a plain file load must keep its audio as it is)
        if had_mix {
            mpv.set("aid", "no");
            mpv.set("aid", aid.as_deref().unwrap_or("auto"));
        } else if aid.is_none() {
            mpv.set("aid", "auto");
        }
        return;
    };
    if aid.is_none() {
        mpv.set("aid", "auto"); // a failed mix can leave no audio track selected
    }
    let Some(aid) = mpv.get_string("aid").filter(|a| a.parse::<u32>().is_ok()) else { return };
    let path = mpv.get_string("path");
    if mpv.command_sync(&["audio-add", &url, "auto", "Translation"]).is_err() {
        return;
    }
    let Some(tid) = external_audio_tracks(mpv).pop() else { return };
    if mpv.get_string("path") != path {
        // another video loaded while audio-add waited on the network
        let _ = mpv.command_sync(&["audio-remove", &tid]);
        return;
    }
    let original = original_volume(); // read now: it may have changed while audio-add waited
    mpv.set(
        "lavfi-complex",
        &format!("[aid{aid}]volume={original}[a0];[aid{tid}]volume=1[a1];[a0][a1]amix=inputs=2:duration=first:normalize=0[ao]"),
    );
}

/// The ids of the audio tracks added from outside the file (the translation).
fn external_audio_tracks(mpv: &Mpv) -> Vec<String> {
    let count = mpv.get_string("track-list/count").and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
    (0..count)
        .filter(|i| {
            mpv.get_string(&format!("track-list/{i}/type")).as_deref() == Some("audio")
                && mpv.get_string(&format!("track-list/{i}/external")).as_deref() == Some("yes")
        })
        .filter_map(|i| mpv.get_string(&format!("track-list/{i}/id")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::with_original_volume;

    #[test]
    fn only_the_original_volume_changes() {
        let graph = "[aid1]volume=0.2[a0];[aid2]volume=1[a1];[a0][a1]amix=inputs=2[ao]";
        assert_eq!(with_original_volume(graph, 0.5).unwrap(), graph.replace("volume=0.2", "volume=0.5"));
        assert_eq!(with_original_volume("", 0.5), None);
    }
}
