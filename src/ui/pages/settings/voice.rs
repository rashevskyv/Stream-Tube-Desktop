//! Settings rows for dubbed audio tracks and the voice-over translation.
use super::{row, switch, SettingsPage};
use crate::store::Settings;
use gpui_kit::*;

/// The dub languages offered: code ("" = off) and English name.
const DUB_LANGUAGES: &[(&str, &str)] = &[("", "Off"), ("uk", "Ukrainian"), ("ru", "Russian"), ("en", "English")];
/// `(code, name)` pairs with owned codes, as `SettingsPage::choice` takes them for a `String` setting.
fn owned(list: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
    list.iter().map(|&(code, name)| (code.to_string(), name)).collect()
}

impl SettingsPage {
    /// Adds the dub and voice-over rows to the end of `card`.
    pub(super) fn dub_and_voice_rows(&self, card: Div, s: &Settings, cx: &mut Context<Self>) -> Div {
        card.child(row(
            "Preferred dubbed audio",
            "Play the dubbed track in this language when the video has one (made by the author or auto-dubbed by YouTube)",
            self.choice("dub-lang", &owned(DUB_LANGUAGES), s.dub_lang.clone(), |s, v| s.dub_lang = v, cx),
            cx,
        ))
        .child(row(
            "Backup dubbed audio",
            "Used when the video has no dub in the preferred language",
            self.choice("dub-lang2", &owned(DUB_LANGUAGES), s.dub_lang2.clone(), |s, v| s.dub_lang2 = v, cx),
            cx,
        ))
        .child(row(
            "Voice-over when there is no dub",
            "Turn on the voice-over translation only if the video has no dubbed track in your language and isn't in it already",
            switch("vot-fallback", s.vot_fallback, |s, v| s.vot_fallback = v, cx),
            cx,
        ))
        .child(row(
            "Voice-over translation for every video",
            "Turn on Yandex's voice-over translation as each video starts (otherwise use the button in the player)",
            switch("vot-auto", s.vot_auto, |s, v| s.vot_auto = v, cx),
            cx,
        ))
        .child(row(
            "Voice-over language",
            "Yandex voices translations in these languages only",
            self.choice("vot-lang", &owned(crate::api::vot::LANGUAGES), s.vot_lang.clone(), |s, v| s.vot_lang = v, cx),
            cx,
        ))
        .child(row(
            "Original audio under the translation",
            "Volume of the original voice while the translation plays",
            self.choice("vot-vol", crate::api::vot::ORIGINAL_VOLUMES,s.vot_original_volume, |s, v| s.vot_original_volume = v, cx),
            cx,
        ))
    }
}
