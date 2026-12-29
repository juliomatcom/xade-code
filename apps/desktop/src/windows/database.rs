//! The Database window: live size, tables and schema of the SQLite database, read by
//! `App::refresh_database` every few seconds while the window is open.

use std::collections::HashSet;
use std::time::Instant;

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense,
    Shape, Stroke, StrokeKind, Vec2,
};
use xade_store::{DbStats, TableStats};

use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::header;
use crate::windows::session::ViewOut;

/// Width of the proportional row-count bar in the Overview table list.
const BAR_WIDTH: f32 = 180.0;
/// Inner height of a metric card, so the rows of the grid align with or without a sublabel.
const CARD_METRIC_HEIGHT: f32 = 52.0;

const CARD_WIDTH: f32 = 260.0;
const CARD_HEAD: f32 = 26.0;
const CARD_ROW: f32 = 18.0;
const CARD_FOOT: f32 = 6.0;
const GAP_X: f32 = 90.0;
const GAP_Y: f32 = 48.0;
const CANVAS_PAD: f32 = 48.0;
const COLUMNS: usize = 3;

/// Where the known tables sit on the Schema canvas: `(name, column, row)`. Any other table fills
/// the next free cell.
const SLOTS: [(&str, usize, usize); 7] = [
    ("workspaces", 0, 0),
    ("sessions", 1, 0),
    ("messages", 2, 0),
    ("multi_sessions", 0, 1),
    ("team_messages", 1, 1),
    ("quota", 2, 1),
    ("search_index", 0, 2),
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Overview = 0,
    Schema = 1,
}

/// The window's geometry and the last statistics read.
#[derive(Default)]
pub struct DatabaseVm {
    /// Id of the latest read asked for; an answer to an older one is dropped.
    pub gen: u64,
    pub in_flight: bool,
    pub stats: Option<DbStats>,
    pub error: Option<String>,
    pub last_updated: Option<Instant>,
    tab: Tab,
}

pub fn show(ui: &mut egui::Ui, vm: &mut DatabaseVm, writer_alive: bool) -> ViewOut {
    let t = &crate::i18n::t().windows;
    let mut out = ViewOut::default();
    let path = vm.stats.as_ref().map(|s| s.path.display().to_string());
    header::header(ui, &|ui| controls::header_badge(ui, t.db_badge), |ui| {
        ui.add(egui::Label::new(RichText::new(t.db_title).strong()).truncate());
        if let Some(path) = &path {
            ui.add(
                egui::Label::new(RichText::new(path).small().color(theme::text_muted())).truncate(),
            );
        }
    });
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (Tab::Overview, t.db_tab_overview),
                    (Tab::Schema, t.db_tab_schema),
                ] {
                    let selected = vm.tab == tab;
                    if tab_item(ui, ("database_tab", tab as u8), selected, label) {
                        vm.tab = tab;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(icons::with(icons::RETRY, t.db_refresh)).clicked() {
                        out.refresh_database = true;
                    }
                    if ui
                        .button(icons::with(icons::FILE, t.menu_export_backup))
                        .on_hover_text(t.menu_export_backup_tip)
                        .clicked()
                    {
                        out.export_backup = true;
                    }
                });
            });
        });
    egui::Frame::new()
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            if let Some(e) = &vm.error {
                ui.label(RichText::new((t.db_error)(e)).color(theme::danger()));
            }
            match (&vm.stats, vm.tab) {
                (Some(stats), Tab::Overview) => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| overview(ui, stats, writer_alive));
                }
                (Some(stats), Tab::Schema) => {
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| schema(ui, stats));
                }
                (None, _) if vm.error.is_none() => {
                    ui.label(RichText::new(t.db_loading).color(theme::text_muted()));
                }
                (None, _) => {}
            }
        });
    out
}

/// One flat tab: muted until selected (bold, underlined in the accent), tinted under the pointer.
pub(crate) fn tab_item(
    ui: &mut egui::Ui,
    id_salt: impl egui::AsIdSalt,
    selected: bool,
    label: &str,
) -> bool {
    let mut prepared = egui::Frame::new()
        .inner_margin(Margin::symmetric(8, 4))
        .begin(ui);
    prepared
        .content_ui
        .style_mut()
        .interaction
        .selectable_labels = false;
    let text = if selected {
        RichText::new(label).strong()
    } else {
        RichText::new(label).color(theme::text_muted())
    };
    prepared.content_ui.label(text);
    let rect = prepared.allocate_space(ui).rect;
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if !selected && resp.hovered() {
        prepared.frame.fill = theme::bg_hover();
    }
    prepared.paint(ui);
    if selected {
        let line = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.right_bottom());
        ui.painter()
            .rect_filled(line, CornerRadius::ZERO, theme::accent());
    }
    resp.clicked()
}

// Overview

fn overview(ui: &mut egui::Ui, stats: &DbStats, writer_alive: bool) {
    metrics(ui, stats, writer_alive);
    ui.add_space(14.0);
    table_list(ui, stats);
}

/// One metric card: a muted label, a value and an optional muted (or colored) sublabel.
struct Metric {
    label: &'static str,
    value: String,
    sub: Option<(String, Color32)>,
}

fn metric(label: &'static str, value: String) -> Metric {
    Metric {
        label,
        value,
        sub: None,
    }
}

fn metrics(ui: &mut egui::Ui, stats: &DbStats, writer_alive: bool) {
    let t = &crate::i18n::t().windows;
    let muted = theme::text_muted();
    let total_rows: u64 = stats.tables.iter().map(|t| t.row_count).sum();
    let connections = if writer_alive {
        ("2", t.db_sub_connections, muted)
    } else {
        ("1", t.db_sub_writer_stopped, theme::danger())
    };
    let rows = [
        [
            metric(t.db_card_disk, fmt_bytes(stats.db_bytes)),
            metric(t.db_card_wal, fmt_bytes(stats.wal_bytes + stats.shm_bytes)),
            metric(
                t.db_card_free,
                fmt_bytes(stats.freelist_count * stats.page_size),
            ),
            metric(
                t.db_card_schema,
                format!("v{} \u{b7} {}", stats.schema_version, stats.journal_mode),
            ),
        ],
        [
            Metric {
                sub: Some(((t.db_sub_timeout)(stats.busy_timeout_ms), muted)),
                ..metric(t.db_card_sqlite, stats.sqlite_version.clone())
            },
            Metric {
                sub: Some((connections.1.to_string(), connections.2)),
                ..metric(t.db_card_connections, connections.0.to_string())
            },
            Metric {
                sub: Some((
                    (t.db_sub_pages)(
                        &fmt_bytes(stats.page_size),
                        &fmt_bytes(stats.cache_size_bytes),
                    ),
                    muted,
                )),
                ..metric(t.db_card_pages, stats.page_count.to_string())
            },
            Metric {
                sub: Some((
                    (t.db_sub_objects)(stats.tables.len(), stats.trigger_count),
                    muted,
                )),
                ..metric(t.db_card_objects, total_rows.to_string())
            },
        ],
    ];
    let gap = 8.0;
    let margin = 10.0;
    let width = ((ui.available_width() - gap * 3.0) / 4.0 - margin * 2.0 - 2.0).max(60.0);
    ui.spacing_mut().item_spacing = vec2(gap, gap);
    for row in rows {
        ui.horizontal(|ui| {
            for m in row {
                egui::Frame::new()
                    .fill(theme::bg_sidebar())
                    .stroke(Stroke::new(1.0, theme::border()))
                    .corner_radius(CornerRadius::same(theme::CARD_RADIUS))
                    .inner_margin(Margin::same(margin as i8))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.set_min_height(CARD_METRIC_HEIGHT);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(m.label).small().color(theme::text_muted()));
                            ui.add(
                                egui::Label::new(RichText::new(m.value).size(16.0).strong())
                                    .truncate(),
                            );
                            if let Some((text, color)) = m.sub {
                                ui.add(
                                    egui::Label::new(RichText::new(text).small().color(color))
                                        .truncate(),
                                );
                            }
                        });
                    });
            }
        });
    }
}

fn table_list(ui: &mut egui::Ui, stats: &DbStats) {
    let t = &crate::i18n::t().windows;
    let max = stats
        .tables
        .iter()
        .map(|t| t.row_count)
        .max()
        .unwrap_or(0)
        .max(1);
    let head = |ui: &mut egui::Ui, text: &str| {
        ui.label(RichText::new(text).small().color(theme::text_muted()));
    };
    egui::Grid::new("database_tables")
        .num_columns(5)
        .spacing([20.0, 6.0])
        .show(ui, |ui| {
            head(ui, t.db_col_table);
            head(ui, t.db_col_rows);
            head(ui, t.db_col_cols);
            head(ui, t.db_col_indexes);
            ui.label("");
            ui.end_row();
            for table in &stats.tables {
                ui.horizontal(|ui| {
                    ui.label(&table.name);
                    if table.is_virtual {
                        controls::badge(ui, t.db_fts_badge, theme::text_muted());
                    }
                });
                ui.label(table.row_count.to_string());
                ui.label(table.columns.len().to_string());
                ui.label(table.index_count.to_string());
                bar(ui, table.row_count as f32 / max as f32, table.row_count > 0);
                ui.end_row();
            }
        });
}

/// A track with a filled share of it; a non-empty table always shows at least a sliver.
fn bar(ui: &mut egui::Ui, fraction: f32, nonzero: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(BAR_WIDTH, 8.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::ZERO, theme::border());
    if nonzero {
        let w = (rect.width() * fraction).max(1.0);
        let fill = Rect::from_min_size(rect.min, vec2(w, rect.height()));
        p.rect_filled(fill, CornerRadius::ZERO, theme::accent());
    }
}

/// `1.5 MB`: bytes in binary steps, one decimal above a byte.
fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// Schema

fn card_height(table: &TableStats) -> f32 {
    CARD_HEAD + CARD_ROW * table.columns.len().max(1) as f32 + CARD_FOOT
}

/// Card rectangles, index-aligned with `tables`, from the canvas origin, and the canvas size.
fn layout(tables: &[TableStats]) -> (Vec<Rect>, Vec2) {
    let mut cells: Vec<Option<(usize, usize)>> = tables
        .iter()
        .map(|t| {
            SLOTS
                .iter()
                .find(|(name, ..)| *name == t.name)
                .map(|&(_, c, r)| (c, r))
        })
        .collect();
    let mut taken: HashSet<(usize, usize)> = cells.iter().flatten().copied().collect();
    let mut next = 0;
    for cell in cells.iter_mut().filter(|c| c.is_none()) {
        while taken.contains(&(next % COLUMNS, next / COLUMNS)) {
            next += 1;
        }
        let at = (next % COLUMNS, next / COLUMNS);
        taken.insert(at);
        *cell = Some(at);
    }
    let rows = cells
        .iter()
        .flatten()
        .map(|&(_, r)| r + 1)
        .max()
        .unwrap_or(0);
    let mut row_height = vec![0.0f32; rows];
    for (table, cell) in tables.iter().zip(&cells) {
        if let Some((_, r)) = cell {
            row_height[*r] = row_height[*r].max(card_height(table));
        }
    }
    let mut row_top = Vec::with_capacity(rows);
    let mut y = CANVAS_PAD;
    for h in &row_height {
        row_top.push(y);
        y += h + GAP_Y;
    }
    let rects = tables
        .iter()
        .zip(&cells)
        .map(|(table, cell)| {
            let (c, r) = cell.unwrap_or((0, 0));
            let x = CANVAS_PAD + c as f32 * (CARD_WIDTH + GAP_X);
            Rect::from_min_size(pos2(x, row_top[r]), vec2(CARD_WIDTH, card_height(table)))
        })
        .collect();
    let size = vec2(
        CANVAS_PAD * 2.0 + COLUMNS as f32 * CARD_WIDTH + (COLUMNS - 1) as f32 * GAP_X,
        y - GAP_Y + CANVAS_PAD,
    );
    (rects, size)
}

/// Y of a column's row inside its card; the header's middle when the column is unknown.
fn column_y(card: Rect, table: &TableStats, column: &str) -> f32 {
    match table.columns.iter().position(|c| c.name == column) {
        Some(i) => card.min.y + CARD_HEAD + CARD_ROW * (i as f32 + 0.5),
        None => card.min.y + CARD_HEAD / 2.0,
    }
}

/// Orthogonal path from one card's side to the other's; `lane` spreads edges sharing a gap.
fn route(from: Rect, from_y: f32, to: Rect, to_y: f32, lane: usize) -> Vec<Pos2> {
    let off = (lane % 3) as f32 * 8.0;
    if to.center().x > from.center().x + 1.0 {
        let mx = to.min.x - GAP_X / 2.0 + off - 8.0;
        vec![
            pos2(from.max.x, from_y),
            pos2(mx, from_y),
            pos2(mx, to_y),
            pos2(to.min.x, to_y),
        ]
    } else if to.center().x < from.center().x - 1.0 {
        let mx = to.max.x + GAP_X / 2.0 + off - 8.0;
        vec![
            pos2(from.min.x, from_y),
            pos2(mx, from_y),
            pos2(mx, to_y),
            pos2(to.max.x, to_y),
        ]
    } else {
        let mx = from.min.x - 16.0 - off;
        vec![
            pos2(from.min.x, from_y),
            pos2(mx, from_y),
            pos2(mx, to_y),
            pos2(to.min.x, to_y),
        ]
    }
}

fn schema(ui: &mut egui::Ui, stats: &DbStats) {
    let (cards, size) = layout(&stats.tables);
    let (resp, painter) = ui.allocate_painter(size, Sense::hover());
    let shift = resp.rect.min.to_vec2();
    let cards: Vec<Rect> = cards.into_iter().map(|r| r.translate(shift)).collect();
    let index_of = |name: &str| stats.tables.iter().position(|t| t.name == name);

    let line = Stroke::new(1.2, theme::text_muted());
    for (lane, edge) in stats.foreign_keys.iter().enumerate() {
        let (Some(a), Some(b)) = (index_of(&edge.from_table), index_of(&edge.to_table)) else {
            continue;
        };
        let from_y = column_y(cards[a], &stats.tables[a], &edge.from_column);
        let to_y = column_y(cards[b], &stats.tables[b], &edge.to_column);
        let path = route(cards[a], from_y, cards[b], to_y, lane);
        painter.add(Shape::line(path.clone(), line));
        if let [.., before, tip] = path.as_slice() {
            let dir = (*tip - *before).normalized();
            let perp = vec2(-dir.y, dir.x);
            let base = *tip - dir * 8.0;
            painter.add(Shape::convex_polygon(
                vec![*tip, base + perp * 4.0, base - perp * 4.0],
                theme::text_muted(),
                Stroke::NONE,
            ));
        }
    }

    let fks: HashSet<(&str, &str)> = stats
        .foreign_keys
        .iter()
        .map(|e| (e.from_table.as_str(), e.from_column.as_str()))
        .collect();
    for (table, rect) in stats.tables.iter().zip(&cards) {
        paint_card(ui, &painter, *rect, table, &fks);
    }
}

fn paint_card(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    table: &TableStats,
    fks: &HashSet<(&str, &str)>,
) {
    let t = &crate::i18n::t().windows;
    let font = egui::TextStyle::Small.resolve(ui.style());
    let strong = egui::TextStyle::Body.resolve(ui.style());
    let radius = CornerRadius::same(theme::CARD_RADIUS);
    p.rect_filled(rect, radius, theme::bg_file());
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), CARD_HEAD));
    p.rect_filled(
        head,
        CornerRadius {
            nw: theme::CARD_RADIUS,
            ne: theme::CARD_RADIUS,
            sw: 0,
            se: 0,
        },
        theme::bg_sidebar(),
    );
    p.text(
        pos2(rect.min.x + 8.0, head.center().y),
        Align2::LEFT_CENTER,
        &table.name,
        strong,
        theme::text(),
    );
    p.text(
        pos2(rect.max.x - 8.0, head.center().y),
        Align2::RIGHT_CENTER,
        (t.db_rows_n)(table.row_count),
        font.clone(),
        theme::text_muted(),
    );
    for (i, col) in table.columns.iter().enumerate() {
        let y = rect.min.y + CARD_HEAD + CARD_ROW * (i as f32 + 0.5);
        p.text(
            pos2(rect.min.x + 8.0, y),
            Align2::LEFT_CENTER,
            &col.name,
            font.clone(),
            theme::text(),
        );
        let tag = if col.pk {
            Some((t.db_pk, theme::accent()))
        } else if fks.contains(&(table.name.as_str(), col.name.as_str())) {
            Some((t.db_fk, theme::warn()))
        } else {
            None
        };
        if let Some((text, color)) = tag {
            p.text(
                pos2(rect.max.x - 66.0, y),
                Align2::RIGHT_CENTER,
                text,
                font.clone(),
                color,
            );
        }
        p.text(
            pos2(rect.max.x - 8.0, y),
            Align2::RIGHT_CENTER,
            &col.col_type,
            font.clone(),
            theme::text_muted(),
        );
    }
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use xade_store::ColumnInfo;

    fn table(name: &str, cols: &[&str]) -> TableStats {
        TableStats {
            name: name.into(),
            is_virtual: false,
            row_count: 0,
            columns: cols
                .iter()
                .map(|c| ColumnInfo {
                    name: (*c).into(),
                    col_type: "TEXT".into(),
                    pk: false,
                    notnull: false,
                })
                .collect(),
            index_count: 0,
        }
    }

    #[test]
    fn bytes_are_shown_in_binary_units() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1023), "1023 B");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(fmt_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
        assert_eq!(fmt_bytes(u64::MAX).split(' ').next_back(), Some("GB"));
    }

    #[test]
    fn known_tables_keep_their_slot_and_unknown_ones_fill_free_cells() {
        let tables = vec![
            table("scheduled_tasks", &["id"]),
            table("sessions", &["id", "title"]),
            table("workspaces", &["id"]),
        ];
        let (rects, size) = layout(&tables);
        assert_eq!(rects[2].min.x, CANVAS_PAD);
        assert_eq!(rects[1].min.x, CANVAS_PAD + CARD_WIDTH + GAP_X);
        // The unknown table takes the first free cell: column 2 of row 0.
        assert_eq!(rects[0].min.x, CANVAS_PAD + 2.0 * (CARD_WIDTH + GAP_X));
        assert_eq!(rects[0].min.y, rects[1].min.y);
        for (i, a) in rects.iter().enumerate() {
            assert!(a.max.x <= size.x && a.max.y <= size.y);
            for b in &rects[i + 1..] {
                assert!(!a.intersects(*b));
            }
        }
    }

    #[test]
    fn a_row_starts_below_the_tallest_card_of_the_row_above() {
        let tables = vec![
            table("workspaces", &["id"]),
            table("sessions", &["a", "b", "c", "d"]),
            table("multi_sessions", &["id"]),
        ];
        let (rects, _) = layout(&tables);
        assert!(rects[2].min.y >= rects[1].max.y + GAP_Y);
    }

    #[test]
    fn routes_leave_and_enter_the_facing_sides() {
        let a = Rect::from_min_size(pos2(400.0, 0.0), vec2(100.0, 100.0));
        let b = Rect::from_min_size(pos2(0.0, 50.0), vec2(100.0, 100.0));
        let left = route(a, 10.0, b, 70.0, 0);
        assert_eq!(left.first(), Some(&pos2(a.min.x, 10.0)));
        assert_eq!(left.last(), Some(&pos2(b.max.x, 70.0)));
        let right = route(b, 70.0, a, 10.0, 0);
        assert_eq!(right.first(), Some(&pos2(b.max.x, 70.0)));
        assert_eq!(right.last(), Some(&pos2(a.min.x, 10.0)));
        let same = Rect::from_min_size(pos2(400.0, 300.0), vec2(100.0, 100.0));
        let loop_path = route(same, 320.0, a, 10.0, 0);
        assert_eq!(loop_path.last(), Some(&pos2(a.min.x, 10.0)));
        assert!(loop_path[1].x < a.min.x);
    }
}
