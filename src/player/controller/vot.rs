//! The voice-over translation of the current video: asks Yandex for it
//! (`crate::api::vot`) and mixes it over the quieted original in mpv.
use super::Player;
use crate::api::{dub, vot::{self as yandex, Poll}};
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
            !i.is_live && !i.is_music && (s.vot_auto || (s.vot_fallback && yandex::lacks_dub(i, &dub::dub_prefs(s), &s.vot_lang)))
        });
        if wanted {
            self.toggle_vot(cx);
        }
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
        let original = store::settings_snapshot().vot_original_volume.min(100) as f64 / 100.0;
        // audio-add waits on the network: keep it off the UI thread
        std::thread::spawn(move || mix_translation(&mpv, url, original));
    }
}

/// Drops any earlier translation track, then (with a `url`) adds the translation
/// and plays it over the original turned down to `original` (0–1).
fn mix_translation(mpv: &Mpv, url: Option<String>, original: f64) {
    mpv.set("lavfi-complex", "");
    for id in external_audio_tracks(mpv) {
        let _ = mpv.command_sync(&["audio-remove", &id]);
    }
    let Some(url) = url else {
        // with lavfi-complex gone mpv can be left with no audio track selected
        if !mpv.get_string("aid").is_some_and(|a| a.parse::<u32>().is_ok()) {
            mpv.set("aid", "auto");
        }
        return;
    };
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
