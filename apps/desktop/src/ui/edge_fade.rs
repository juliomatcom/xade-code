//! Lets what scrolls out of a chat blur and dissolve at the top and bottom edges, as if it slid
//! behind frosted glass. The drawn shapes themselves turn see-through, so whatever is behind the
//! chat (a picture, a moving effect, the message box's halo) stays as it is.

use egui::layers::ShapeIdx;
use egui::{vec2, Rect, Shape, Ui};

/// Height of the dissolving band at an edge.
const BAND: f32 = 48.0;
/// The most of the chat's height one band takes, for small panes.
const MAX_SHARE: f32 = 0.2;
/// Height of the slices a band is drawn in, each with one opacity.
const SLICE: f32 = 2.0;
/// How far a copy is moved for the blur next to the edge.
const BLUR: f32 = 1.0;
/// Where the copies of blurred text go, in steps of the blur.
const COATS: [(f32, f32); 5] = [(0.0, 0.0), (-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)];
/// Below this nothing is seen.
const INVISIBLE: f32 = 0.02;

/// The place in `ui`'s layer where the next shape goes: take it before drawing the content.
pub fn mark(ui: &Ui) -> usize {
    ui.ctx()
        .graphics(|g| g.get(ui.layer_id()).map_or(0, |list| list.next_idx().0))
}

/// One edge of the content's window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    /// Where the band is fully clear, and where everything is gone.
    clear: f32,
    gone: f32,
    /// From 0 (nothing is hidden past this edge) to 1.
    strength: f32,
}

impl Edge {
    fn new(gone: f32, clear: f32, hidden: f32) -> Option<Edge> {
        let strength = (hidden / BAND).clamp(0.0, 1.0);
        (strength > 0.0 && gone != clear).then_some(Edge {
            clear,
            gone,
            strength,
        })
    }

    /// How much of the content is seen at `y`, and how blurred it is, both from 0 to 1.
    fn at(self, y: f32) -> (f32, f32) {
        let inside = ((y - self.gone) / (self.clear - self.gone)).clamp(0.0, 1.0);
        let seen = inside * inside * (3.0 - 2.0 * inside);
        (
            1.0 - self.strength * (1.0 - seen),
            self.strength * (1.0 - inside),
        )
    }
}

/// Dissolves the `drawn` shapes (from one [`mark`] to another) at the edges of `window`, where the scrolled content
/// shows, with `above` and `below` points of it hidden past each. `inset` is how much of the top
/// lies under a floating bar.
pub fn soften(
    ui: &Ui,
    drawn: std::ops::Range<usize>,
    window: Rect,
    inset: f32,
    (above, below): (f32, f32),
) {
    let band = BAND.min(window.height() * MAX_SHARE);
    let top = Edge::new(window.top(), window.top() + inset + band, above);
    let bottom = Edge::new(window.bottom(), window.bottom() - band, below);
    if top.is_none() && bottom.is_none() {
        return;
    }
    let whole = window.x_range();
    let clear = Rect::from_x_y_ranges(
        whole,
        top.map_or(window.top(), |e| e.clear)..=bottom.map_or(window.bottom(), |e| e.clear),
    );
    let pixel = 1.0 / ui.pixels_per_point();
    ui.ctx().graphics_mut(|g| {
        let Some(list) = g.get_mut(ui.layer_id()) else {
            return;
        };
        // What a band shows is drawn again in it, and stays as it is between the bands. The
        // shapes keep their places, which egui remembers for the text selection.
        let mut in_bands: Vec<(Rect, Rect, Shape)> = Vec::new();
        for i in drawn.start..drawn.end.min(list.next_idx().0) {
            list.mutate_shape(ShapeIdx(i), |drawn| {
                // The program of a callback draws its own pixels.
                if matches!(drawn.shape, Shape::Noop | Shape::Callback(_)) {
                    return;
                }
                let seen = drawn.shape.visual_bounding_rect();
                let seen = seen.expand(BLUR * 2.0).intersect(drawn.clip_rect);
                if !seen.is_positive() || clear.contains_rect(seen) {
                    return;
                }
                in_bands.push((seen, drawn.clip_rect, drawn.shape.clone()));
                drawn.clip_rect = drawn.clip_rect.intersect(clear);
            });
        }
        for edge in [top, bottom].into_iter().flatten() {
            let (low, high) = (edge.clear.min(edge.gone), edge.clear.max(edge.gone));
            let slices = ((high - low) / SLICE).ceil() as usize;
            for n in 0..slices {
                let start = low + n as f32 * SLICE;
                let slice = Rect::from_x_y_ranges(whole, start..=(start + SLICE).min(high));
                let (opacity, blur) = edge.at(slice.center().y);
                if opacity < INVISIBLE {
                    continue;
                }
                // Text sits on whole pixels, so a copy moves by whole pixels too.
                let step = (blur * BLUR / pixel).round() * pixel;
                for (seen, clip, shape) in in_bands.iter().filter(|(s, ..)| s.intersects(slice)) {
                    debug_assert!(clip.contains_rect(*seen));
                    let clip = clip.intersect(slice);
                    // Only text blurs. A fill has nothing to blur, and laid down in several faint
                    // coats its color would round to another one.
                    if step == 0.0 || !matches!(shape, Shape::Text(_)) {
                        list.add(clip, faded(shape, opacity));
                        continue;
                    }
                    // Together the coats are as opaque as one at `opacity`.
                    let coat = faded(shape, 1.0 - (1.0 - opacity).powf(1.0 / COATS.len() as f32));
                    for (x, y) in COATS {
                        let mut coat = coat.clone();
                        coat.translate(vec2(x, y) * step);
                        list.add(clip, coat);
                    }
                }
            }
        }
    });
}

/// `shape` at `opacity`.
fn faded(shape: &Shape, opacity: f32) -> Shape {
    match shape {
        // Its letters are shared, not copied.
        Shape::Text(text) => {
            let mut text = text.clone();
            text.opacity_factor *= opacity;
            Shape::Text(text)
        }
        Shape::Vec(shapes) => Shape::Vec(shapes.iter().map(|s| faded(s, opacity)).collect()),
        shape => {
            let mut shape = shape.clone();
            egui::epaint::shape_transform::adjust_colors(&mut shape, move |color| {
                *color = color.gamma_multiply(opacity);
            });
            shape
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, Pos2};

    const WINDOW: Rect = Rect::from_min_max(Pos2::ZERO, egui::pos2(300.0, 400.0));

    /// What is painted of ten lines that fill the window from top to bottom.
    fn painted(inset: f32, hidden: (f32, f32)) -> Vec<egui::epaint::ClippedShape> {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(WINDOW),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            let from = mark(ui);
            for n in 0..10 {
                let at = egui::pos2(0.0, n as f32 * 40.0 + 10.0);
                let font = egui::FontId::proportional(14.0);
                ui.painter()
                    .text(at, egui::Align2::LEFT_TOP, n, font, Color32::WHITE);
            }
            soften(ui, from..mark(ui), WINDOW, inset, hidden);
        });
        let shapes = out.shapes.clone();
        out.drop_without_applying_deltas();
        shapes
    }

    /// The most opaque a line is painted, 0 when it is gone.
    fn opacity(shapes: &[egui::epaint::ClippedShape], line: &str) -> f32 {
        shapes
            .iter()
            .filter(|s| s.clip_rect.is_positive())
            .filter_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text() == line => {
                    let seen = s.shape.visual_bounding_rect().intersect(s.clip_rect);
                    seen.is_positive().then_some(text.opacity_factor)
                }
                _ => None,
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn only_an_edge_that_hides_something_dissolves() {
        for (hidden, first, last) in [
            ((0.0, 0.0), true, true),
            ((500.0, 0.0), false, true),
            ((0.0, 500.0), true, false),
            ((500.0, 500.0), false, false),
        ] {
            let shapes = painted(0.0, hidden);
            assert_eq!(opacity(&shapes, "0") == 1.0, first, "{hidden:?}");
            assert_eq!(opacity(&shapes, "9") == 1.0, last, "{hidden:?}");
            assert_eq!(opacity(&shapes, "5"), 1.0, "the middle is untouched");
        }
    }

    #[test]
    fn the_fade_grows_with_what_is_hidden_and_reaches_under_a_floating_bar() {
        let edge = |hidden| Edge::new(400.0, 352.0, hidden);
        assert_eq!(edge(0.0), None);
        let seen = |hidden: f32, y| edge(hidden).unwrap().at(y).0;
        assert!(seen(4.0, 399.0) > seen(24.0, 399.0));
        assert!(seen(500.0, 399.9) < 0.01, "gone at the edge");
        assert_eq!(seen(500.0, 352.0), 1.0);
        // The second line is clear, unless a bar floats over the first.
        assert_eq!(opacity(&painted(0.0, (500.0, 0.0)), "1"), 1.0);
        assert!(opacity(&painted(40.0, (500.0, 0.0)), "1") < 1.0);
    }

    #[test]
    fn a_shape_keeps_its_place_for_the_text_selection() {
        let (whole, faded) = (painted(0.0, (0.0, 0.0)), painted(0.0, (500.0, 500.0)));
        for (n, before) in whole.iter().enumerate() {
            assert_eq!(before.shape, faded[n].shape);
        }
        assert!(faded.len() > whole.len());
    }
}
