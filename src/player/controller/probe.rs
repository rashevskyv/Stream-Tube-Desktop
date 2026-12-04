//! Playback diagnostics, printed every 2 s while STREAMTUBE_PERF is set.
use super::Player;
use gpui_kit::*;

impl Player {
    pub(super) fn probe_tick(&mut self, _cx: &mut Context<Self>) {
        if !crate::perf::on() || self.probe_at.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
        self.probe_at = std::time::Instant::now();
        let Some(m) = &self.mpv else { return };
        let f = |n: &str| m.get_f64(n).map_or("-".to_string(), |v| format!("{v:.2}"));
        eprintln!(
            "[probe] speed {} | container {} fps | filtered {} fps | display {} Hz | sync {} | avsync {} s | dropped: decoder {} vo {} | delayed {} | mistimed {}",
            self.speed,
            f("container-fps"),
            f("estimated-vf-fps"),
            f("display-fps"),
            m.get_string("video-sync").unwrap_or_default(),
            f("avsync"),
            f("decoder-frame-drop-count"),
            f("frame-drop-count"),
            f("vo-delayed-frame-count"),
            f("mistimed-frame-count"),
        );
    }
}
