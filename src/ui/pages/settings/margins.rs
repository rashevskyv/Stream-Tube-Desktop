//! The "Page margins" setting: a small picture of the window with two handles
//! that are dragged to set the empty space left and right of every page.
use super::{row, SettingsPage};
use crate::store::{self, MAX_MARGIN_PCT};
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// A handle is being dragged: the window draws guide lines where the margins fall.
static DRAGGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn margins_dragging() -> bool {
    DRAGGING.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_dragging(on: bool, cx: &mut App) {
    DRAGGING.store(on, std::sync::atomic::Ordering::Relaxed);
    cx.refresh_windows();
}

const PREVIEW_W: f32 = 360.;
const PREVIEW_H: f32 = 72.;
/// Where the picture was drawn last, and which handle is being dragged.
#[derive(Clone, Default)]
pub struct MarginEditor {
    bounds: Rc<Cell<Bounds<Pixels>>>,
    dragging: Rc<Cell<Option<bool>>>,
}

impl MarginEditor {
    /// Sets the dragged side from the pointer's x (window coordinates).
    fn apply(&self, x: Pixels, cx: &mut App) {
        let Some(left) = self.dragging.get() else { return };
        let b = self.bounds.get();
        let w: f32 = b.size.width.into();
        if w <= 0. {
            return;
        }
        let f = ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0., 1.);
        store::update_settings(|s| {
            if left {
                s.margin_left_pct = ((f * 100.).round() as u32).min(MAX_MARGIN_PCT);
            } else {
                s.margin_right_pct = (((1. - f) * 100.).round() as u32).min(MAX_MARGIN_PCT);
            }
        });
        cx.refresh_windows();
    }

    /// Picks the handle nearest to the pointer.
    fn grab(&self, x: Pixels, cx: &mut App) {
        let b = self.bounds.get();
        let w: f32 = b.size.width.into();
        if w <= 0. {
            return;
        }
        let f = (f32::from(x) - f32::from(b.origin.x)) / w;
        let s = store::settings_snapshot();
        let (l, r) = (s.margin_left_pct as f32 / 100., 1. - s.margin_right_pct as f32 / 100.);
        self.dragging.set(Some((f - l).abs() <= (f - r).abs()));
        set_dragging(true, cx);
        self.apply(x, cx);
    }
}

impl SettingsPage {
    /// The "Page margins" row.
    pub(super) fn margins_row(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let ed = self.margin_editor.clone();
        let (l, r) = (s.margin_left_pct as f32 / 100. * PREVIEW_W, s.margin_right_pct as f32 / 100. * PREVIEW_W);
        let content_w = (PREVIEW_W - l - r).max(0.);
        let handle = |id: &'static str, x: f32| {
            div().id(id).absolute().top_0().bottom_0().left(px(x - 3.)).w(px(6.)).rounded_sm().bg(p.accent).cursor_col_resize()
        };
        let mock_card = || div().flex_1().h(px(22.)).rounded_sm().bg(p.hover);
        let picture = div()
            .id("margin-picture")
            .relative()
            .w(px(PREVIEW_W))
            .h(px(PREVIEW_H))
            .rounded_md()
            .border_1()
            .border_color(p.border)
            .bg(p.surface)
            .overflow_hidden()
            .cursor_col_resize()
            .child({
                let bounds = ed.bounds.clone();
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().size_full()
            })
            // the area the pages use
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(l))
                    .w(px(content_w))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .overflow_hidden()
                    .child(mock_card())
                    .child(mock_card())
                    .child(mock_card()),
            )
            .child(handle("margin-handle-l", l))
            .child(handle("margin-handle-r", PREVIEW_W - r))
            .child(div().absolute().left_1().top_1().text_xs().text_color(p.text2).child(format!("{}%", s.margin_left_pct)))
            .child(div().absolute().right_1().top_1().text_xs().text_color(p.text2).child(format!("{}%", s.margin_right_pct)))
            .on_mouse_down(MouseButton::Left, {
                let ed = ed.clone();
                move |e, _, cx| ed.grab(e.position.x, cx)
            })
            .on_mouse_move({
                let ed = ed.clone();
                move |e, _, cx| {
                    if e.pressed_button == Some(MouseButton::Left) {
                        ed.apply(e.position.x, cx);
                    }
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let ed = ed.clone();
                move |_, _, cx| {
                    ed.dragging.set(None);
                    set_dragging(false, cx);
                }
            })
            .on_mouse_up_out(MouseButton::Left, {
                let ed = ed.clone();
                move |_, _, cx| {
                    ed.dragging.set(None);
                    set_dragging(false, cx);
                }
            });
        row(
            "Page margins",
            "Empty space left and right of the pages, for wide monitors. Drag the handles; the video page keeps the full width",
            div().flex().items_center().gap_3().child(picture).child(pill("margins-reset", None, "Reset", cx).on_click(|_, _, cx| {
                store::update_settings(|s| {
                    s.margin_left_pct = 0;
                    s.margin_right_pct = 0;
                });
                cx.refresh_windows();
            })),
            cx,
        )
    }
}
