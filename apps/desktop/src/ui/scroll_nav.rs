//! Circled up/down arrows over a chat's scroll area, shown only for the direction that has more
//! to scroll to. A click leaves a request in egui memory that the next frame's area consumes
//! (`take` before building it), so the jump lands inside the area and keeps `stick_to_bottom`.

use egui::{Id, Rect, Sense, Stroke, Vec2};

use crate::settings::theme;
use crate::ui::edge_fade;

const DIAMETER: f32 = 28.0;
/// Space between the two arrows.
const GAP: f32 = 10.0;
/// Right gap clears the floating scroll bar.
const INSET: Vec2 = Vec2::new(22.0, 10.0);
/// Slack for sub-pixel offsets.
const EDGE: f32 = 2.0;

/// A jump asked for last frame.
#[derive(Clone, Copy, Default)]
pub struct Jump {
    pub top: bool,
    pub bottom: bool,
    /// The area's content margin when something floats over its top (`set_top_inset`).
    margin: Option<egui::Margin>,
}

impl Jump {
    /// A chat's scroll area; the jumps happen inside it (`jump_top`, and the caller's
    /// `scroll_to_cursor` for the bottom) because only an in-area request unsticks
    /// `stick_to_bottom`.
    fn area(self, id_salt: impl egui::AsIdSalt) -> egui::ScrollArea {
        let area = egui::ScrollArea::vertical()
            .id_salt(id_salt)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            // Unanimated: egui's scroll-to animation clears `scroll_stuck_to_end` until the target
            // settles (even with `ScrollAnimation::none()`), so output arriving on the next frame
            // would leave the chat unstuck.
            .animated(false);
        match self.margin {
            Some(margin) => area.content_margin(margin),
            None => area,
        }
    }

    /// Shows the chat's area (`area`) without egui's edge fade, which paints the window's plain
    /// color over what is behind the chat, such as the message box's halo: [`show`] dissolves the
    /// content instead. What the area holds keeps its own fades.
    pub fn show_viewport<R>(
        self,
        ui: &mut egui::Ui,
        id_salt: impl egui::AsIdSalt,
        add: impl FnOnce(&mut egui::Ui, Rect) -> R,
    ) -> (egui::scroll_area::ScrollAreaOutput<R>, Drawn) {
        let fade = ui.spacing().scroll.fade;
        ui.spacing_mut().scroll.fade.strength = 0.0;
        // Up to the end of the content, so the scroll bar stays whole.
        let mut drawn = 0..0;
        let out = self.area(id_salt).show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().scroll.fade = fade;
            drawn.start = edge_fade::mark(ui);
            let inner = add(ui, viewport);
            drawn.end = edge_fade::mark(ui);
            inner
        });
        ui.spacing_mut().scroll.fade = fade;
        let inset = self.margin.map_or(0.0, |m| f32::from(m.top));
        (
            out,
            Drawn {
                shapes: drawn,
                inset,
            },
        )
    }

    /// Scrolls to the content's origin (`ui.cursor().min` read before adding any content) if asked.
    pub fn jump_top(self, ui: &mut egui::Ui, content_top: egui::Pos2) {
        if self.top {
            let inset = self.margin.map_or(0.0, |m| f32::from(m.top));
            let rect = Rect::from_min_size(content_top - Vec2::new(0.0, inset), Vec2::splat(1.0));
            ui.scroll_to_rect(rect, Some(egui::Align::TOP));
        }
    }
}

fn key(scroll_id: Id) -> Id {
    scroll_id.with("scroll_nav")
}

fn inset_key(ui: &egui::Ui) -> Id {
    ui.scope_id().with("scroll_nav_top_inset")
}

/// Lets a chat area built directly in `ui` scroll under a bar floating over its top `height`
/// points: the content starts below the bar and slides behind it. Set it every frame.
pub fn set_top_inset(ui: &egui::Ui, height: f32) {
    ui.ctx().data_mut(|d| d.insert_temp(inset_key(ui), height));
}

/// Takes the pending jump; call before building the scroll area in `ui`. `scroll_id` is any id
/// the caller keeps per area and also gives to `show`.
pub fn take(ui: &egui::Ui, scroll_id: Id) -> Jump {
    let (top, bottom) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<(bool, bool)>(key(scroll_id)))
        .unwrap_or_default();
    let inset: f32 = ui
        .ctx()
        .data(|d| d.get_temp(inset_key(ui)))
        .unwrap_or_default();
    let margin = (inset > 0.0).then(|| {
        let mut margin = ui.spacing().scroll.content_margin;
        // The margin is in whole points that fit an i8.
        margin.top = margin.top.saturating_add(inset.round().min(127.0) as i8);
        margin
    });
    Jump {
        top,
        bottom,
        margin,
    }
}

/// Whether there is content above and below the viewport.
fn away(offset: f32, viewport: f32, content: f32) -> (bool, bool) {
    (offset > EDGE, offset + viewport < content - EDGE)
}

/// What a chat's area drew, for [`show`].
#[derive(Default)]
pub struct Drawn {
    shapes: std::ops::Range<usize>,
    /// How much of the top lies under a floating bar.
    inset: f32,
}

/// Dissolves what the area drew at its edges and draws the arrows in the bottom-right corner of
/// its viewport; call after `show_viewport` and whatever looks for the text on screen.
pub fn show<R>(
    ui: &egui::Ui,
    out: &egui::scroll_area::ScrollAreaOutput<R>,
    drawn: Drawn,
    nav_id: Id,
) {
    let (above, shown) = (out.state.clamped_offset().y, out.inner_rect.height());
    let hidden = (above, out.content_size.y - shown - above);
    edge_fade::soften(ui, drawn.shapes, out.inner_rect, drawn.inset, hidden);
    let (up, down) = away(above, shown, out.content_size.y);
    let mut jump = (false, false);
    let mut corner = out.inner_rect.right_bottom() - INSET;
    for (visible, is_up) in [(down, false), (up, true)] {
        if !visible {
            continue;
        }
        let rect = Rect::from_min_size(corner - Vec2::splat(DIAMETER), Vec2::splat(DIAMETER));
        let id = out.id.with(("scroll_nav", is_up));
        let resp = ui
            // Senses drags too: egui hands a click-only widget's drag to what is behind it, and a
            // press that wanders over chat text would select it and open the Copy / Quote popup.
            .interact(rect, id, Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if is_up {
                crate::i18n::t().ui.scroll_to_top
            } else {
                crate::i18n::t().ui.scroll_to_bottom
            });
        paint(ui, rect, is_up, resp.hovered());
        if resp.clicked() {
            jump = if is_up { (true, false) } else { (false, true) };
        }
        corner.y -= DIAMETER + GAP;
    }
    if jump != (false, false) {
        let key = key(nav_id);
        ui.ctx().data_mut(|d| d.insert_temp(key, jump));
        ui.ctx().request_repaint();
    }
}

fn paint(ui: &egui::Ui, rect: Rect, up: bool, hovered: bool) {
    let p = ui.painter();
    let c = rect.center();
    let (fill, line) = if hovered {
        (theme::bg_hover(), theme::text())
    } else {
        (theme::bg_raised(), theme::text_muted())
    };
    p.circle(
        c,
        DIAMETER / 2.0,
        fill,
        Stroke::new(1.5, theme::border_strong()),
    );
    paint_arrow(p, c, up, 10.0, Stroke::new(1.8, line));
}

/// An arrow `height` tall centered on `c`, a stem and a chevron head, pointing up or down.
/// `stroke` must be opaque, as its lines overlap.
pub fn paint_arrow(p: &egui::Painter, c: egui::Pos2, up: bool, height: f32, stroke: Stroke) {
    let half = height / 2.0 * if up { -1.0 } else { 1.0 };
    let tip = c + Vec2::new(0.0, half);
    let wing = 0.9 * half;
    p.line_segment([c - Vec2::new(0.0, half), tip], stroke);
    // One path, so the tip is a clean corner.
    let head = [
        tip + Vec2::new(-wing, -wing),
        tip,
        tip + Vec2::new(wing, -wing),
    ];
    p.line(head.to_vec(), stroke);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_follow_the_scroll_position() {
        // Short content: nothing to scroll to.
        assert_eq!(away(0.0, 400.0, 300.0), (false, false));
        // Top: only down. Middle: both. Bottom: only up.
        assert_eq!(away(0.0, 400.0, 1000.0), (false, true));
        assert_eq!(away(200.0, 400.0, 1000.0), (true, true));
        assert_eq!(away(600.0, 400.0, 1000.0), (true, false));
        // Sub-pixel drift at the edges does not show an arrow.
        assert_eq!(away(0.5, 400.0, 1000.0), (false, true));
        assert_eq!(away(599.5, 400.0, 1000.0), (true, false));
    }

    /// Drives a tall chat-like area headlessly: returns the scroll offset after each pass.
    struct Rig {
        ctx: egui::Context,
        inner: Rect,
        offset: f32,
        frames: u32,
        /// `TextSelectionSettled` outputs seen, which open the Copy / Quote popup.
        settled: usize,
    }

    impl Rig {
        fn new() -> Self {
            Rig {
                ctx: egui::Context::default(),
                inner: Rect::NOTHING,
                offset: 0.0,
                frames: 0,
                settled: 0,
            }
        }

        fn pass(&mut self, events: Vec<egui::Event>) {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
            self.frames += 1;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(f64::from(self.frames) * 0.05),
                events,
                ..Default::default()
            };
            let (mut inner, mut offset) = (self.inner, self.offset);
            let out = self.ctx.run_pass(input, |ctx| {
                egui::Window::new("w")
                    .title_bar(false)
                    .fixed_size([380.0, 280.0])
                    .show(ctx, |ui| {
                        let nav_id = ui.make_persistent_id("chat");
                        let nav = take(ui, nav_id);
                        let out = nav.area("chat").show(ui, |ui| {
                            let top = ui.cursor().min;
                            for _ in 0..100 {
                                ui.label("words to select in a chat message ".repeat(12));
                            }
                            nav.jump_top(ui, top);
                            if nav.bottom {
                                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                            }
                        });
                        show(ui, &out, Drawn::default(), nav_id);
                        inner = out.inner_rect;
                        offset = out.state.clamped_offset().y;
                    });
            });
            self.settled += out
                .platform_output
                .commands
                .iter()
                .filter(|c| matches!(c, egui::OutputCommand::TextSelectionSettled(_)))
                .count();
            out.drop_without_applying_deltas();
            self.inner = inner;
            self.offset = offset;
        }

        fn click(&mut self, pos: egui::Pos2) {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.pass(vec![egui::Event::PointerMoved(pos)]);
            self.pass(vec![button(true)]);
            self.pass(vec![button(false)]);
            for _ in 0..40 {
                self.pass(vec![]);
            }
        }

        /// Center of the nth arrow from the bottom-right corner (0 = lowest).
        fn arrow(&self, nth: f32) -> egui::Pos2 {
            self.inner.right_bottom()
                - INSET
                - Vec2::splat(DIAMETER / 2.0)
                - Vec2::new(0.0, nth * (DIAMETER + GAP))
        }
    }

    #[test]
    fn arrows_jump_to_the_top_and_back_to_the_bottom() {
        let mut rig = Rig::new();
        for _ in 0..4 {
            rig.pass(vec![]);
        }
        let bottom = rig.offset;
        assert!(bottom > 1000.0, "a stuck chat starts at the bottom");

        // At the bottom only "up" is drawn, in the lowest slot.
        rig.click(rig.arrow(0.0));
        assert_eq!(rig.offset, 0.0, "up jumps to the top");

        // At the top only "down" is drawn, in the lowest slot.
        rig.click(rig.arrow(0.0));
        assert_eq!(rig.offset, bottom, "down jumps back to the bottom");
    }

    #[test]
    fn pressing_an_arrow_never_selects_the_chat_text_under_it() {
        let mut rig = Rig::new();
        for _ in 0..4 {
            rig.pass(vec![]);
        }
        let pos = rig.arrow(0.0);
        // A double-click selects a word of the label beneath, as does a short drag.
        rig.click(pos);
        rig.click(pos);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let moved = pos + Vec2::new(-14.0, 0.0);
        rig.pass(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
        rig.pass(vec![egui::Event::PointerMoved(moved)]);
        rig.pass(vec![button(moved, false)]);
        for _ in 0..5 {
            rig.pass(vec![]);
        }
        assert_eq!(
            rig.settled, 0,
            "an arrow press must not open the selection popup"
        );
    }

    #[test]
    fn control_dragging_over_text_settles_a_selection() {
        let mut rig = Rig::new();
        for _ in 0..4 {
            rig.pass(vec![]);
        }
        let a = egui::pos2(rig.inner.left() + 20.0, rig.inner.top() + 40.0);
        let b = a + Vec2::new(120.0, 30.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        rig.pass(vec![egui::Event::PointerMoved(a), button(a, true)]);
        rig.pass(vec![egui::Event::PointerMoved(b)]);
        rig.pass(vec![button(b, false)]);
        for _ in 0..5 {
            rig.pass(vec![]);
        }
        assert!(rig.settled > 0, "settled={}", rig.settled);
    }
}
