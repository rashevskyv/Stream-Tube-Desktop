//! The speed and voice-over translation buttons of the control bar.
use super::{speed_label, Menu, PlayerView};
use crate::i18n::t as translate;
use crate::player::controller::Vot;
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::time::Duration;

/// The speeds one click on the speed button steps through; the full range is in the settings menu.
const SPEED_STEPS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

impl PlayerView {
    /// Shows the speed; a click goes to the next of `SPEED_STEPS`, from the last back to 1x.
    pub(super) fn speed_button(&self, compact: bool, cx: &Context<Self>) -> Stateful<Div> {
        let speed = self.player.read(cx).speed;
        let size = if compact { px(32.) } else { px(40.) };
        div()
            .id("c-speed")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(size)
            .min_w(size)
            .px_1()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
            .text_color(white())
            .text_sm()
            .child(speed_label(speed))
            .tooltip(|window, cx| component::tooltip::Tooltip::new(translate("Playback speed")).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.player.update(cx, |p, cx| {
                    let next = SPEED_STEPS.into_iter().find(|s| *s > p.speed + 0.001).unwrap_or(1.0);
                    p.set_speed(next);
                    cx.notify();
                });
            }))
    }

    /// Makes `button` the translation button: lit while the translation plays, dimmed
    /// while it is on its way or after it failed. A click opens the language menu.
    pub(super) fn vot_button(&self, button: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let vot = self.player.read(cx).vot.clone();
        let tip = vot_tooltip(&vot);
        button
            .when(matches!(vot, Vot::On(_)), |b| b.bg(hsla(0., 0., 1., 0.3)))
            .when(matches!(vot, Vot::Working(_)), |b| b.opacity(0.5))
            .when(matches!(vot, Vot::Failed(_)), |b| b.opacity(0.35))
            .tooltip(move |window, cx| component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                // a mouse-down here already closed an open menu (outside click); don't reopen it
                let just_closed = this.menu_closed_at.elapsed() < Duration::from_millis(400);
                this.menu = if this.menu.is_some() || just_closed { None } else { Some(Menu::Voice) };
                cx.notify();
            }))
    }
}

fn vot_tooltip(vot: &Vot) -> String {
    match vot {
        Vot::Off => translate("Voice-over translation").to_string(),
        Vot::Working(None) => translate("Translating…").to_string(),
        Vot::Working(Some(s)) => format!("{} (~{s} s)", translate("Translating…")),
        Vot::On(_) => translate("Turn off voice-over translation").to_string(),
        Vot::Failed(e) => format!("{}: {e}", translate("Translation failed")),
    }
}
