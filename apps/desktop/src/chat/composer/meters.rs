//! Context window ring and the token and usage text.

use std::time::Duration;

use egui::RichText;
use xade_core::UsageTotals;

use crate::app::{TokenRateReading, TtftReading};
use crate::settings::theme;

const DONUT_SIZE: f32 = 20.0;
const DONUT_STROKE: f32 = 4.5;
/// Seconds per rotation of the activity arc while a turn runs.
const SPIN_PERIOD: f64 = 1.6;
/// Fraction of the ring covered by the rotating activity arc.
const SPIN_SPAN: f32 = 0.28;
/// Redraw interval while the working arc is on screen.
const SPIN_FRAME: Duration = Duration::from_millis(50);
/// Redraw interval while the TTFT reading is still ticking.
const TTFT_TICK: Duration = Duration::from_millis(100);

/// Share of the context window in use; `None` while the window size is unknown.
fn context_fraction(u: &UsageTotals) -> Option<f32> {
    (u.context_window_max > 0).then(|| {
        (u.context_tokens_used as f64 / u.context_window_max as f64).clamp(0.0, 1.0) as f32
    })
}

/// Points along a clockwise arc from `from` to `to` (fractions of a turn from the top).
fn arc_segment(center: egui::Pos2, radius: f32, from: f32, to: f32) -> Vec<egui::Pos2> {
    let span = (to - from).max(0.0);
    let steps = ((span * 64.0).ceil() as usize).max(2);
    (0..=steps)
        .map(|i| {
            let frac = from + span * i as f32 / steps as f32;
            let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac;
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect()
}

/// Points along a clockwise arc from the top covering `fraction` of the circle.
fn arc_points(center: egui::Pos2, radius: f32, fraction: f32) -> Vec<egui::Pos2> {
    arc_segment(center, radius, 0.0, fraction)
}

/// Non-overlapping points around the full circle for `Shape::closed_line` (`StrokeKind::Middle`,
/// matching `Shape::line` identically — unlike `Painter::circle_stroke`, which strokes outside).
fn circle_points(center: egui::Pos2, radius: f32) -> Vec<egui::Pos2> {
    const STEPS: usize = 64;
    (0..STEPS)
        .map(|i| {
            let angle =
                -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * i as f32 / STEPS as f32;
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect()
}

/// The context ring and token totals, right-aligned in the rest of the row; the text is cut with
/// "…" when narrow (never a second row) and shows in full on hover. While `working`, the ring
/// animates to signal that metrics update when the turn completes.
pub(crate) fn session_stats(
    ui: &mut egui::Ui,
    u: &UsageTotals,
    working: bool,
    rate: Option<TokenRateReading>,
    ttft: Option<TtftReading>,
) {
    if let Some(r) = rate.filter(|r| r.live) {
        ui.ctx().request_repaint_after(r.remaining);
    }
    // Right-aligned into less than the ring's width, they would draw over the controls.
    if ui.available_width() < DONUT_SIZE {
        return;
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        context_donut(ui, u, working);
        let t_chat = &crate::i18n::t().chat;
        let stats = usage_text(u);
        let tip = if working {
            (t_chat.meters_updating)(&stats)
        } else {
            stats.clone()
        };
        let stats_rich = RichText::new(&stats).small().color(theme::text_muted());
        let dot_rich = RichText::new("\u{b7}").small().color(theme::text_muted());
        let dot_width = text_width(ui, &dot_rich);
        // Space every element like the " \u{b7} " inside the totals.
        let gap = separator_gap(ui);
        ui.spacing_mut().item_spacing.x = gap;
        let available = ui.available_width();
        let muted = |text: &str| RichText::new(text).small().color(theme::text_muted());
        let ellipsis_width = text_width(ui, &muted("\u{2026}"));
        let ttft_label = muted(t_chat.meters_ttft_label);
        let ttft_value = ttft.map(|t| {
            let value = format_ttft_value(t.secs, t.waiting);
            // Width from the digit count alone, plus room for sub-pixel rounding.
            let zeros = value.replace(|c: char| c.is_ascii_digit(), "0");
            let width = tabular_galley(ui, &zeros, theme::text_muted()).size().x + 0.125;
            (tabular_galley(ui, &value, theme::text_muted()), width)
        });
        let rate_rich = rate.map(rate_label);
        let rate_width = rate_rich
            .as_ref()
            .map_or(0.0, |rich| text_width(ui, rich) + dot_width + 2.0 * gap);
        let ttft_width = ttft_value.as_ref().map_or(0.0, |(_, value_width)| {
            text_width(ui, &ttft_label) + value_width + dot_width + 3.0 * gap
        });
        let fits = |width: f32| width + ellipsis_width <= available;
        // Too narrow for both: the rate wins over TTFT.
        let show_rate = rate.is_some() && fits(rate_width);
        let show_ttft = ttft.is_some() && fits(rate_width + ttft_width);
        let mut stats_width = available;
        if show_rate {
            stats_width -= rate_width;
        }
        if show_ttft {
            stats_width -= ttft_width;
        }
        let stats_galley = egui::WidgetText::from(stats_rich).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            stats_width.max(0.0),
            egui::TextStyle::Small,
        );
        ui.label(stats_galley).on_hover_text(tip);
        // Drawn right to left. The rate comes last, so it appears and changes at the free end of
        // the row without moving anything else.
        if let Some((value, value_width)) = ttft_value.filter(|_| show_ttft) {
            ui.label(dot_rich.clone());
            ui.allocate_ui_with_layout(
                egui::vec2(value_width, ui.spacing().interact_size.y),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(value_width);
                    ui.label(value).on_hover_text(t_chat.meters_ttft_tip);
                },
            );
            ui.label(ttft_label).on_hover_text(t_chat.meters_ttft_tip);
            if ttft.is_some_and(|t| t.waiting) {
                ui.ctx().request_repaint_after(TTFT_TICK);
            }
        }
        if let Some((r, rich)) = rate.zip(rate_rich).filter(|_| show_rate) {
            ui.label(dot_rich);
            ui.label(rich).on_hover_text(rate_tooltip(r));
        }
    });
}

fn rate_tooltip(r: TokenRateReading) -> String {
    if r.live {
        crate::i18n::t().chat.meters_rate_tip_live.to_string()
    } else {
        crate::i18n::t().chat.meters_rate_tip_last.to_string()
    }
}

fn rate_label(r: TokenRateReading) -> RichText {
    let color = if r.live {
        theme::text()
    } else {
        theme::text_muted()
    };
    let rich = RichText::new(format_rate(r.rate)).small().color(color);
    if r.live {
        rich.strong()
    } else {
        rich
    }
}

/// Small text whose digits all take the widest digit's width, so a ticking value keeps its width.
fn tabular_galley(ui: &egui::Ui, text: &str, color: egui::Color32) -> std::sync::Arc<egui::Galley> {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let width = |c: char| text_width(ui, &RichText::new(c).small());
    let digit_width = ('0'..='9').map(width).fold(0.0, f32::max);
    let format = egui::TextFormat::simple(font, color);
    let mut job = egui::text::LayoutJob::default();
    for c in text.chars() {
        let pad = if c.is_ascii_digit() {
            digit_width - width(c)
        } else {
            0.0
        };
        job.append(c.encode_utf8(&mut [0; 4]), pad, format.clone());
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// Width of the space on each side of the "\u{b7}" inside the totals text.
fn separator_gap(ui: &egui::Ui) -> f32 {
    let width = |text: &str| text_width(ui, &RichText::new(text).small());
    width("\u{b7} \u{b7}") - 2.0 * width("\u{b7}")
}

fn text_width(ui: &egui::Ui, text: &RichText) -> f32 {
    egui::WidgetText::from(text.clone())
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Small,
        )
        .size()
        .x
}

/// Estimated output speed, rounded to one token below 100 and to five above.
pub(crate) fn format_rate(rate: f32) -> String {
    let n = if rate < 100.0 {
        rate.round().max(1.0) as u32
    } else {
        ((rate / 5.0).round() as u32) * 5
    };
    (crate::i18n::t().chat.meters_rate)(n)
}

/// Time to first output: while waiting, floored tenths (`0.0s` … `99.9s`, then whole seconds);
/// once done, rounded milliseconds under a second, tenths under ten seconds, whole seconds above.
pub(crate) fn format_ttft_value(secs: f32, waiting: bool) -> String {
    let s = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    if waiting {
        let tenths = (s * 10.0).floor() as u64;
        if tenths < 1000 {
            format!("{}.{}s", tenths / 10, tenths % 10)
        } else {
            format!("{}s", tenths / 10)
        }
    } else {
        let ms = (s * 1000.0).round() as u64;
        if ms < 1000 {
            format!("{ms}ms")
        } else if s < 9.95 {
            format!("{s:.1}s")
        } else {
            format!("{s:.0}s")
        }
    }
}

/// The context window as a small ring; the numbers show on hover. While `working`, a full-width
/// activity arc orbits on the exact same ring geometry.
fn context_donut(ui: &mut egui::Ui, u: &UsageTotals, working: bool) {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(DONUT_SIZE, DONUT_SIZE), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let center = rect.center();
        let radius = (DONUT_SIZE - DONUT_STROKE) / 2.0;
        let painter = ui.painter();
        let track = egui::Stroke::new(DONUT_STROKE, theme::indicator_track());
        if working {
            let head = (ui.input(|i| i.time) / SPIN_PERIOD).rem_euclid(1.0) as f32;
            // Disjoint arcs on the same radius and stroke width prevent radial offset or fringing.
            painter.add(egui::Shape::line(
                arc_segment(center, radius, head + SPIN_SPAN, head + 1.0),
                track,
            ));
            painter.add(egui::Shape::line(
                arc_segment(center, radius, head, head + SPIN_SPAN),
                egui::Stroke::new(DONUT_STROKE, theme::indicator_active()),
            ));
            ui.ctx().request_repaint_after(SPIN_FRAME);
        } else {
            match context_fraction(u).filter(|f| *f >= 0.005) {
                None => {
                    painter.add(egui::Shape::closed_line(
                        circle_points(center, radius),
                        track,
                    ));
                }
                Some(f) if f >= 1.0 => {
                    painter.add(egui::Shape::closed_line(
                        circle_points(center, radius),
                        egui::Stroke::new(DONUT_STROKE, theme::usage_color(1.0)),
                    ));
                }
                Some(f) => {
                    // Draw track and fill as disjoint arcs so the track never fringes behind the fill.
                    painter.add(egui::Shape::line(
                        arc_segment(center, radius, f, 1.0),
                        track,
                    ));
                    painter.add(egui::Shape::line(
                        arc_points(center, radius, f),
                        egui::Stroke::new(DONUT_STROKE, theme::usage_color(f)),
                    ));
                }
            }
        }
    }
    resp.on_hover_text(context_text(u, working));
}

pub(crate) fn fmt_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn context_text(u: &UsageTotals, working: bool) -> String {
    let t = &crate::i18n::t().chat;
    let base = if u.context_window_max == 0 {
        if u.context_tokens_used == 0 {
            t.meters_ctx_empty.to_string()
        } else {
            (t.meters_ctx_unknown)(&fmt_tokens(u.context_tokens_used))
        }
    } else {
        let pct = u.context_tokens_used as f64 / u.context_window_max as f64 * 100.0;
        (t.meters_ctx_usage)(
            &fmt_tokens(u.context_tokens_used),
            &fmt_tokens(u.context_window_max),
            pct,
        )
    };
    if working {
        (t.meters_updating)(&base)
    } else {
        base
    }
}

fn usage_text(u: &UsageTotals) -> String {
    breakdown(u.input_tokens, u.output_tokens, u.cache_read_tokens)
}

/// "in X · out Y · cache Z", the wording of the session's usage tooltip.
pub(crate) fn breakdown(input: u64, output: u64, cache: u64) -> String {
    (crate::i18n::t().chat.meters_usage)(
        &fmt_tokens(input),
        &fmt_tokens(output),
        &fmt_tokens(cache),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn context_fraction_is_none_without_a_window_and_capped_at_one() {
        let mut u = UsageTotals {
            context_tokens_used: 500,
            ..Default::default()
        };
        assert_eq!(context_fraction(&u), None);
        u.context_window_max = 1000;
        assert_eq!(context_fraction(&u), Some(0.5));
        u.context_tokens_used = 5000;
        assert_eq!(context_fraction(&u), Some(1.0));
        assert_eq!(
            theme::usage_color(0.0),
            theme::indicator_ok(),
            "empty is green"
        );
        assert_eq!(
            theme::usage_color(1.0),
            theme::indicator_danger(),
            "full is red"
        );
    }

    #[test]
    fn the_arc_starts_at_the_top_and_goes_clockwise() {
        let c = egui::pos2(10.0, 10.0);
        let quarter = arc_points(c, 5.0, 0.25);
        let (first, last) = (quarter[0], *quarter.last().unwrap());
        assert!((first - egui::pos2(10.0, 5.0)).length() < 0.01, "{first:?}");
        assert!((last - egui::pos2(15.0, 10.0)).length() < 0.01, "{last:?}");
    }

    #[test]
    fn meters_format_compactly() {
        assert_eq!(fmt_tokens(999), "999");
        assert_eq!(fmt_tokens(12_345), "12.3k");
        assert_eq!(fmt_tokens(2_500_000), "2.5M");
        let u = UsageTotals {
            context_tokens_used: 50_000,
            context_window_max: 200_000,
            input_tokens: 1_200,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            cost_usd: 0.1234,
        };
        assert_eq!(context_text(&u, false), "ctx 50.0k / 200.0k (25%)");
        assert_eq!(
            context_text(&u, true),
            "ctx 50.0k / 200.0k (25%) \u{b7} updating when turn completes"
        );
        assert_eq!(usage_text(&u), "in 1.2k · out 300 · cache 5.0k");
        assert_eq!(context_text(&UsageTotals::default(), false), "ctx —");
        assert_eq!(
            context_text(&UsageTotals::default(), true),
            "ctx — \u{b7} updating when turn completes"
        );
        let imported = UsageTotals {
            context_tokens_used: 42_000,
            ..UsageTotals::default()
        };
        assert_eq!(context_text(&imported, false), "ctx 42.0k / ?");
    }

    #[test]
    fn context_donut_requests_frames_only_while_working() {
        let delay = |working: bool| {
            let ctx = egui::Context::default();
            let u = UsageTotals {
                context_tokens_used: 50_000,
                context_window_max: 200_000,
                ..Default::default()
            };
            let mut out = None;
            for _ in 0..3 {
                let full = ctx.run_ui(egui::RawInput::default(), |ui| {
                    session_stats(ui, &u, working, None, None);
                });
                out = full
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .map(|v| v.repaint_delay);
                full.drop_without_applying_deltas();
            }
            out
        };
        assert!(delay(true).is_some_and(|d| d <= SPIN_FRAME));
        assert!(delay(false).is_some_and(|d| d > SPIN_FRAME));
    }

    fn stats_usage() -> UsageTotals {
        UsageTotals {
            context_tokens_used: 50_000,
            context_window_max: 200_000,
            input_tokens: 1_200,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            ..Default::default()
        }
    }

    type PaintedText = (String, egui::Rect, egui::Color32);

    fn walk_text(shape: &egui::Shape, out: &mut Vec<PaintedText>) {
        match shape {
            egui::Shape::Text(t) => {
                let color = t
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(egui::Color32::PLACEHOLDER, |s| s.format.color);
                out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                    color,
                ));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk_text(s, out)),
            _ => {}
        }
    }

    fn render_stats(
        width: f32,
        working: bool,
        rate: Option<TokenRateReading>,
        ttft: Option<TtftReading>,
    ) -> (Vec<PaintedText>, Duration) {
        render_usage(&stats_usage(), width, working, rate, ttft)
    }

    fn render_usage(
        u: &UsageTotals,
        width: f32,
        working: bool,
        rate: Option<TokenRateReading>,
        ttft: Option<TtftReading>,
    ) -> (Vec<PaintedText>, Duration) {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut last = (Vec::new(), Duration::MAX);
        for _ in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 60.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                ui.set_width(width);
                session_stats(ui, u, working, rate, ttft);
            });
            let delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |v| v.repaint_delay);
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                walk_text(&clipped.shape, &mut texts);
            }
            out.drop_without_applying_deltas();
            last = (texts, delay);
        }
        last
    }

    #[test]
    fn format_rate_rounds_small_rates_to_whole_and_large_to_fives() {
        assert_eq!(format_rate(0.0), "~1 tok/s");
        assert_eq!(format_rate(0.4), "~1 tok/s");
        assert_eq!(format_rate(1.2), "~1 tok/s");
        assert_eq!(format_rate(42.6), "~43 tok/s");
        assert_eq!(format_rate(99.4), "~99 tok/s");
        assert_eq!(format_rate(100.0), "~100 tok/s");
        assert_eq!(format_rate(102.9), "~105 tok/s");
        assert_eq!(format_rate(130.0), "~130 tok/s");
        assert_eq!(format_rate(217.6), "~220 tok/s");
    }

    #[test]
    fn format_ttft_value_formats_waiting_and_done() {
        // Waiting floors to tenths.
        assert_eq!(format_ttft_value(0.0, true), "0.0s");
        assert_eq!(format_ttft_value(0.04, true), "0.0s");
        assert_eq!(format_ttft_value(0.1, true), "0.1s");
        assert_eq!(format_ttft_value(0.42, true), "0.4s");
        assert_eq!(format_ttft_value(8.8, true), "8.8s");
        assert_eq!(format_ttft_value(9.99, true), "9.9s");
        assert_eq!(format_ttft_value(10.0, true), "10.0s");
        assert_eq!(format_ttft_value(99.9, true), "99.9s");
        assert_eq!(format_ttft_value(100.0, true), "100s");
        assert_eq!(format_ttft_value(-1.0, true), "0.0s");
        assert_eq!(format_ttft_value(f32::NAN, true), "0.0s");
        assert_eq!(format_ttft_value(f32::INFINITY, true), "0.0s");

        // Done keeps exact measured values: ms under a second, tenths under ten, whole above.
        assert_eq!(format_ttft_value(0.0, false), "0ms");
        assert_eq!(format_ttft_value(0.045, false), "45ms");
        assert_eq!(format_ttft_value(0.42, false), "420ms");
        assert_eq!(format_ttft_value(0.999, false), "999ms");
        assert_eq!(format_ttft_value(0.9996, false), "1.0s");
        assert_eq!(format_ttft_value(1.2, false), "1.2s");
        assert_eq!(format_ttft_value(9.94, false), "9.9s");
        assert_eq!(format_ttft_value(9.96, false), "10s");
        assert_eq!(format_ttft_value(14.4, false), "14s");
        assert_eq!(format_ttft_value(100.0, false), "100s");
        assert_eq!(format_ttft_value(-1.0, false), "0ms");
        assert_eq!(format_ttft_value(f32::NAN, false), "0ms");
        assert_eq!(format_ttft_value(f32::INFINITY, false), "0ms");
    }

    #[test]
    fn ttft_shows_alone_and_keeps_its_tooltip_separate_from_rate() {
        let done = Some(TtftReading {
            secs: 1.24,
            waiting: false,
        });
        let (texts, _) = render_stats(600.0, false, None, done);
        let ttft = texts
            .iter()
            .find(|(t, _, _)| t == "TTFT")
            .expect("TTFT label");
        assert_eq!(ttft.2, theme::text_muted());
        assert!(texts.iter().any(|(t, _, _)| t == "1.2s"));
        assert!(!texts.iter().any(|(t, _, _)| t.contains("tok/s")));

        let rate = TokenRateReading {
            rate: 130.0,
            live: true,
            remaining: Duration::from_secs(2),
        };
        assert_eq!(
            rate_tooltip(rate),
            crate::i18n::EN.chat.meters_rate_tip_live
        );
        let held = TokenRateReading {
            rate: 130.0,
            live: false,
            remaining: Duration::ZERO,
        };
        assert_eq!(
            rate_tooltip(held),
            crate::i18n::EN.chat.meters_rate_tip_last
        );
    }

    #[test]
    fn both_ttft_and_rate_show_wide_and_ttft_drops_before_rate() {
        let rate = TokenRateReading {
            rate: 130.0,
            live: true,
            remaining: Duration::from_secs(2),
        };
        let ttft = TtftReading {
            secs: 1.2,
            waiting: false,
        };
        let (wide, _) = render_stats(600.0, false, Some(rate), Some(ttft));
        let find = |texts: &[PaintedText], needle: &str| {
            texts.iter().find(|(t, _, _)| t.contains(needle)).cloned()
        };
        let wide_stats = find(&wide, "in 1.2k").expect("wide stats");
        let wide_rate = find(&wide, "~130 tok/s").expect("wide rate");
        let wide_ttft = find(&wide, "TTFT").expect("wide TTFT label");
        let wide_value = find(&wide, "1.2s").expect("wide TTFT value");
        assert!(wide_ttft.1.left() < wide_value.1.left());
        assert!(wide_rate.1.left() < wide_ttft.1.left());
        assert!(wide_value.1.left() < wide_stats.1.left());

        // Narrower: totals truncate first, both labels stay.
        let medium_width = 250.0;
        let (medium, _) = render_stats(medium_width, false, Some(rate), Some(ttft));
        let med_stats = find(&medium, "in 1.2k").expect("medium stats");
        let med_rate = find(&medium, "~130 tok/s").expect("medium rate");
        let med_ttft = find(&medium, "TTFT").expect("medium TTFT label");
        let med_value = find(&medium, "1.2s").expect("medium TTFT value");
        assert!(
            med_stats.1.width() < wide_stats.1.width() - 10.0,
            "totals did not truncate first: {med_stats:?} vs {wide_stats:?}"
        );
        assert!(med_ttft.1.left() < med_value.1.left());
        assert!(med_rate.1.left() < med_ttft.1.left());
        assert!(med_value.1.left() < med_stats.1.left());
        assert!(med_stats.1.right() <= medium_width);

        // Narrower still: TTFT drops before the rate.
        let narrow_width = 140.0;
        let (narrow, _) = render_stats(narrow_width, false, Some(rate), Some(ttft));
        assert!(
            find(&narrow, "~130 tok/s").is_some(),
            "rate should stay when TTFT drops: {narrow:?}"
        );
        assert!(
            find(&narrow, "TTFT").is_none() && find(&narrow, "1.2s").is_none(),
            "TTFT should drop before rate: {narrow:?}"
        );

        // Too narrow for either: only truncated totals remain.
        let (tiny, _) = render_stats(80.0, false, Some(rate), Some(ttft));
        assert!(find(&tiny, "~130 tok/s").is_none());
        assert!(find(&tiny, "TTFT").is_none());
        assert!(find(&tiny, "1.2s").is_none());
        assert!(
            tiny.iter()
                .any(|(t, _, _)| t.contains("in 1.2k") || t.contains('\u{2026}')),
            "{tiny:?}"
        );
    }

    #[test]
    fn elements_are_spaced_like_the_totals_separators_whatever_the_digits() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut gap = 0.0;
        ctx.run_ui(egui::RawInput::default(), |ui| gap = separator_gap(ui))
            .drop_without_applying_deltas();
        assert!(gap > 1.0, "{gap}");

        for (rate, live, secs, waiting) in [
            (5.0, true, 0.1, true),
            (65.0, true, 9.1, false),
            (180.0, false, 0.111, false),
            (220.0, true, 44.4, true),
        ] {
            let reading = TokenRateReading {
                rate,
                live,
                remaining: Duration::from_secs(2),
            };
            let (mut texts, _) = render_stats(
                600.0,
                false,
                Some(reading),
                Some(TtftReading { secs, waiting }),
            );
            texts.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
            let order: Vec<&str> = texts.iter().map(|(t, _, _)| t.as_str()).collect();
            let value = format_ttft_value(secs, waiting);
            let speed = format_rate(rate);
            let totals = usage_text(&stats_usage());
            assert_eq!(order, [&speed, "\u{b7}", "TTFT", &value, "\u{b7}", &totals]);
            let gaps: Vec<f32> = texts
                .windows(2)
                .map(|w| w[1].1.left() - w[0].1.right())
                .collect();
            // Painted text snaps to whole pixels.
            assert!(
                gaps.iter().all(|g| (g - gap).abs() < 0.6),
                "expected {gap} between elements: {gaps:?}"
            );
        }
    }

    #[test]
    fn the_ttft_label_stays_put_while_digits_tick_and_the_rate_changes() {
        let at = |secs: f32, waiting: bool, rate: Option<f32>| {
            let rate = rate.map(|rate| TokenRateReading {
                rate,
                live: true,
                remaining: Duration::from_secs(2),
            });
            let ttft = Some(TtftReading { secs, waiting });
            let (texts, _) = render_stats(600.0, waiting, rate, ttft);
            texts
                .iter()
                .find(|(t, _, _)| t == "TTFT")
                .map(|(_, rect, _)| rect.left())
                .expect("TTFT label")
        };
        let rates = [None, Some(5.0), Some(65.0), Some(150.0), Some(1200.0)];
        for (from, count, waiting) in [(0, 100, true), (100, 200, true), (11, 90, false)] {
            let first = at(from as f32 / 10.0 + 0.01, waiting, None);
            for tenths in from..from + count {
                let secs = tenths as f32 / 10.0 + 0.01;
                if !waiting && secs >= 9.95 {
                    break;
                }
                let x = at(secs, waiting, rates[tenths % rates.len()]);
                assert_eq!(x, first, "{secs}s waiting={waiting}");
            }
        }
        // Finishing keeps the label in place when the value keeps its digits.
        assert_eq!(at(2.51, true, None), at(2.51, false, Some(180.0)));
    }

    #[test]
    fn waiting_ttft_ticks_and_requests_repaint_done_and_hidden_do_not() {
        let waiting = Some(TtftReading {
            secs: 0.42,
            waiting: true,
        });
        let (texts, delay) = render_stats(600.0, false, None, waiting);
        assert!(texts.iter().any(|(t, _, _)| t == "TTFT"));
        assert!(texts.iter().any(|(t, _, _)| t == "0.4s"));
        assert!(delay <= TTFT_TICK, "{delay:?}");

        let later = Some(TtftReading {
            secs: 0.84,
            waiting: true,
        });
        let (texts, _) = render_stats(600.0, false, None, later);
        assert!(texts.iter().any(|(t, _, _)| t == "0.8s"));

        let done = Some(TtftReading {
            secs: 0.42,
            waiting: false,
        });
        let (texts, delay) = render_stats(600.0, false, None, done);
        assert!(texts.iter().any(|(t, _, _)| t == "420ms"));
        assert!(delay > TTFT_TICK, "{delay:?}");

        let (texts, delay) = render_stats(80.0, false, None, waiting);
        assert!(!texts.iter().any(|(t, _, _)| t.contains("TTFT")));
        assert!(delay > TTFT_TICK, "{delay:?}");

        // Waiting with a held rate when TTFT is dropped for width: no ticking repaint.
        let held_rate = TokenRateReading {
            rate: 130.0,
            live: false,
            remaining: Duration::ZERO,
        };
        let (texts, delay) = render_stats(140.0, false, Some(held_rate), waiting);
        assert!(texts.iter().any(|(t, _, _)| t == "~130 tok/s"));
        assert!(!texts.iter().any(|(t, _, _)| t.contains("TTFT")));
        assert!(delay > TTFT_TICK, "{delay:?}");

        // When both fit, the ticking TTFT label requests repaint.
        let (texts, delay) = render_stats(600.0, false, Some(held_rate), waiting);
        assert!(texts.iter().any(|(t, _, _)| t == "~130 tok/s"));
        assert!(texts.iter().any(|(t, _, _)| t == "TTFT"));
        assert!(texts.iter().any(|(t, _, _)| t == "0.4s"));
        assert!(delay <= TTFT_TICK, "{delay:?}");
    }

    #[test]
    fn rate_label_is_emphasized_live_and_muted_once_held() {
        let live = TokenRateReading {
            rate: 130.0,
            live: true,
            remaining: Duration::from_millis(300),
        };
        let (texts, delay) = render_stats(600.0, false, Some(live), None);
        let (text, _, color) = texts
            .iter()
            .find(|(t, _, _)| t == "~130 tok/s")
            .expect("live rate label");
        assert_eq!(text, "~130 tok/s");
        assert_eq!(*color, theme::text());
        assert!(delay <= Duration::from_millis(300), "{delay:?}");

        // Not `working` (as during NeedsApproval): the held reading stays visible, dimmed.
        let held = TokenRateReading {
            rate: 130.0,
            live: false,
            remaining: Duration::ZERO,
        };
        let (texts, delay) = render_stats(600.0, false, Some(held), None);
        let (_, _, color) = texts
            .iter()
            .find(|(t, _, _)| t == "~130 tok/s")
            .expect("held rate label");
        assert_eq!(*color, theme::text_muted());
        assert!(delay > Duration::from_millis(300), "{delay:?}");
    }

    #[test]
    fn rate_hides_when_only_an_ellipsis_would_fit_totals() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let rate = TokenRateReading {
            rate: 130.0,
            live: true,
            remaining: Duration::from_secs(2),
        };
        let u = stats_usage();
        let mut donut_width = 0.0;
        let mut rate_reserved = 0.0;
        let mut ellipsis_width = 0.0;
        {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 60.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                ui.set_width(600.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let before = ui.available_width();
                    context_donut(ui, &u, false);
                    donut_width = before - ui.available_width();
                    let dot = RichText::new("\u{b7}").small().color(theme::text_muted());
                    let ellipsis = RichText::new("\u{2026}").small().color(theme::text_muted());
                    rate_reserved = text_width(ui, &rate_label(rate))
                        + text_width(ui, &dot)
                        + 2.0 * separator_gap(ui);
                    ellipsis_width = text_width(ui, &ellipsis);
                });
            });
            out.drop_without_applying_deltas();
        }
        // Enough for the rate but not the rate plus the "…" the totals would draw.
        let tight = donut_width + rate_reserved + ellipsis_width * 0.5;
        let (texts, _) = render_stats(tight, false, Some(rate), None);
        assert!(
            !texts.iter().any(|(t, _, _)| t == "~130 tok/s"),
            "rate should hide when even an ellipsis would not fit: {texts:?}"
        );
        // Once room for an ellipsis exists, the rate shows beside the truncated totals.
        let roomy = donut_width + rate_reserved + ellipsis_width + 8.0;
        let (texts, _) = render_stats(roomy, false, Some(rate), None);
        assert!(
            texts.iter().any(|(t, _, _)| t == "~130 tok/s"),
            "rate should show with room for an ellipsis: {texts:?}"
        );
    }

    #[test]
    fn narrow_stats_truncate_totals_before_hiding_the_rate() {
        let rate = Some(TokenRateReading {
            rate: 130.0,
            live: true,
            remaining: Duration::from_secs(2),
        });
        let (wide, _) = render_stats(600.0, false, rate, None);
        let find = |texts: &[PaintedText], needle: &str| {
            texts.iter().find(|(t, _, _)| t.contains(needle)).cloned()
        };
        let wide_stats = find(&wide, "in 1.2k").expect("wide stats");
        let wide_rate = find(&wide, "~130 tok/s").expect("wide rate");
        assert!(
            wide_rate.1.right() < wide_stats.1.left(),
            "rate should sit left of totals: {wide_rate:?} {wide_stats:?}"
        );

        let medium_width = 180.0;
        let (medium, _) = render_stats(medium_width, false, rate, None);
        let med_stats = find(&medium, "in 1.2k").expect("medium stats");
        let med_rate = find(&medium, "~130 tok/s").expect("rate fits when totals do not");
        assert!(
            med_stats.1.width() < wide_stats.1.width() - 10.0,
            "totals did not truncate: {med_stats:?} vs {wide_stats:?}"
        );
        assert!(
            med_rate.1.right() < med_stats.1.left(),
            "rate should sit left of truncated totals"
        );
        assert!(med_stats.1.right() <= medium_width);

        let (narrow, _) = render_stats(80.0, false, rate, None);
        assert!(
            find(&narrow, "~130 tok/s").is_none(),
            "rate should hide when it cannot fit: {narrow:?}"
        );
        assert!(
            narrow
                .iter()
                .any(|(t, _, _)| t.contains("in 1.2k") || t.contains('\u{2026}')),
            "totals should still draw: {narrow:?}"
        );
    }

    #[test]
    fn donut_shapes_share_the_same_middle_stroke_radius() {
        let c = egui::pos2(10.0, 10.0);
        let r = (DONUT_SIZE - DONUT_STROKE) / 2.0;
        let pts = circle_points(c, r);
        assert_eq!(pts.len(), 64);
        assert!(pts.iter().all(|p| ((*p - c).length() - r).abs() < 0.01));
        assert!((*pts.first().unwrap() - *pts.last().unwrap()).length() > 0.1);

        let inspect = |u: UsageTotals, working: bool| {
            let ctx = egui::Context::default();
            let full = ctx.run_ui(egui::RawInput::default(), |ui| {
                session_stats(ui, &u, working, None, None);
            });
            let mut paths = Vec::new();
            for clipped in &full.shapes {
                match &clipped.shape {
                    egui::Shape::Circle(_) => panic!("circle_stroke strokes outside the radius"),
                    egui::Shape::Path(p) => paths.push(p.clone()),
                    _ => {}
                }
            }
            full.drop_without_applying_deltas();
            paths
        };

        // Idle empty and idle sub-0.5% draw a single closed track ring (no vertical sliver).
        let empty = inspect(UsageTotals::default(), false);
        assert_eq!(empty.len(), 1);
        assert!(empty[0].closed);

        let tiny = inspect(
            UsageTotals {
                context_tokens_used: 2_000,
                context_window_max: 1_000_000,
                ..Default::default()
            },
            false,
        );
        assert_eq!(tiny.len(), 1);
        assert!(tiny[0].closed);

        // Working draws two open disjoint arcs of identical width on the same radius.
        let busy = inspect(
            UsageTotals {
                context_tokens_used: 15_000,
                context_window_max: 1_000_000,
                ..Default::default()
            },
            true,
        );
        assert_eq!(busy.len(), 2);
        assert!(busy
            .iter()
            .all(|p| !p.closed && p.stroke.width == DONUT_STROKE));
    }
}
