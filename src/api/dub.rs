//! The dubbed audio track the user prefers in settings ("Preferred dubbed audio"
//! and "Backup dubbed audio"), for HLS and for adaptive streams.
use crate::api::types::{StreamFormat, StreamInfo};
use crate::store::Settings;

/// The dub languages the user asked for in settings, best first, lower-case ("uk", "ru").
pub fn dub_prefs(st: &Settings) -> Vec<String> {
    [&st.dub_lang, &st.dub_lang2].into_iter().filter(|l| !l.is_empty()).map(|l| l.to_lowercase()).collect()
}

/// The HLS rendition in the first preferred dub language the video has. HLS names
/// renditions by language code: "uk", or "uk-UA".
pub fn preferred_hls_track<'a>(info: &'a StreamInfo, st: &Settings) -> Option<&'a StreamFormat> {
    dub_prefs(st).into_iter().find_map(|lang| {
        info.audio.iter().find(|a| {
            let code = a.quality_label.to_lowercase();
            code == lang || code.starts_with(&format!("{lang}-"))
        })
    })
}

/// The first preferred dub language one of `tracks` speaks.
pub fn preferred_language(tracks: &[&StreamFormat], st: &Settings) -> Option<String> {
    dub_prefs(st).into_iter().find(|l| tracks.iter().any(|a| speaks(a, l)))
}

/// The adaptive track's language starts with `lang` ("uk" matches "uk" and "uk-UA").
pub fn speaks(track: &StreamFormat, lang: &str) -> bool {
    track.audio_language.as_deref().is_some_and(|x| x.to_lowercase().starts_with(lang))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_the_backup_dub() {
        let st = Settings { dub_lang: "UK".into(), dub_lang2: "ru".into(), ..Default::default() };
        let track = |code: &str, lang: &str| StreamFormat { quality_label: code.into(), audio_language: Some(lang.into()), ..Default::default() };
        let info = StreamInfo { audio: vec![track("en", "en-US"), track("ru-RU", "ru-RU")], ..Default::default() };
        assert_eq!(dub_prefs(&st), ["uk", "ru"]);
        assert_eq!(preferred_hls_track(&info, &st).and_then(|a| a.audio_language.as_deref()), Some("ru-RU"));
        let tracks: Vec<&StreamFormat> = info.audio.iter().collect();
        assert_eq!(preferred_language(&tracks, &st).as_deref(), Some("ru"));
        assert!(speaks(&info.audio[1], "ru") && !speaks(&info.audio[0], "ru"));
    }
}
