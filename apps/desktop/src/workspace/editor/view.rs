//! Drawing an editor window: text, images and the close dialog.

use super::marks::{LineMark, MarkKind};
use super::*;

/// The column between the line numbers and the text that holds the change marks, beside the
/// item spacing that already parts them; kept when there is nothing to mark, so text never moves.
const MARK_SLOT: f32 = 4.0;
/// How wide a change bar is.
const MARK_WIDTH: f32 = 3.0;
/// Half the height, and the width, of a deletion's wedge.
const WEDGE_HALF: f32 = 3.0;
const WEDGE_WIDTH: f32 = 5.0;

/// How file windows draw and edit their text, from settings.
#[derive(Clone, Copy, Debug)]
pub struct TextOptions {
    /// Mark every space and tab.
    pub show_whitespace: bool,
    /// Break long lines at the window's edge instead of scrolling sideways.
    pub word_wrap: bool,
    /// Tab types `tab_size` spaces instead of a tab character.
    pub insert_spaces: bool,
    /// Spaces a Tab types when `insert_spaces` is on.
    pub tab_size: usize,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            show_whitespace: false,
            word_wrap: false,
            insert_spaces: true,
            tab_size: 2,
        }
    }
}

pub struct EditorOut {
    pub view: ViewOut,
    /// What failed and why.
    pub error: Option<(&'static str, String)>,
    /// To run off the UI thread and give back with `EditorVm::highlighted`.
    pub highlight: Option<HighlightJob>,
}

/// 1-based inclusive lines covered by the char range, `None` when it selects nothing. A range that
/// ends at the very start of a line does not count that line.
pub fn selected_lines(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end {
        return None;
    }
    let line_of = |index: usize| 1 + text.chars().take(index).filter(|c| *c == '\n').count();
    let first = line_of(start);
    let last = line_of(end - 1).max(first);
    Some((first, last))
}

/// The tag the VS Code extension puts before a prompt so the model knows what the user is looking
/// at; it saves the discovery turns (Glob, Grep) a bare prompt would start with.
pub fn ide_context(path: &Path, selection: Option<(usize, usize)>) -> String {
    let path = path.display();
    let selected = match selection {
        Some((a, b)) if a == b => format!(" Line {a} is selected."),
        Some((a, b)) => format!(" Lines {a} to {b} are selected."),
        None => String::new(),
    };
    format!(
        "<ide_opened_file>The user opened the file {path} in the IDE.{selected} \
This may or may not be related to the current task.</ide_opened_file>"
    )
}

/// One editor window: its content, then the overlay of a view switch.
pub fn show(
    ui: &mut egui::Ui,
    vm: &mut EditorVm,
    md_cache: &mut CommonMarkCache,
    options: TextOptions,
) -> EditorOut {
    let area = ui.available_rect_before_wrap();
    let out = content(ui, vm, md_cache, options);
    switch_view(ui, vm, area);
    out
}

/// Swaps preview and source behind a loading overlay over this window, once that is on screen:
/// the first frame of either can block on a large file.
pub(super) fn switch_view(ui: &mut egui::Ui, vm: &mut EditorVm, area: egui::Rect) {
    let t = &crate::i18n::t().workspace;
    let Some(asked) = vm.switching else {
        return;
    };
    let label = if vm.preview {
        t.editor_loading_file
    } else {
        t.editor_loading_preview
    };
    crate::ui::loading::show_over(ui, area, label);
    if ui.ctx().cumulative_frame_nr() > asked && !ui.ctx().will_discard() {
        vm.preview = !vm.preview;
        vm.switching = None;
    }
    ui.ctx().request_repaint();
}

/// The header, the optional "changed on disk" bar, and the text.
pub(super) fn content(
    ui: &mut egui::Ui,
    vm: &mut EditorVm,
    md_cache: &mut CommonMarkCache,
    options: TextOptions,
) -> EditorOut {
    let t = &crate::i18n::t().workspace;
    let mut out = EditorOut {
        view: ViewOut::default(),
        error: None,
        highlight: None,
    };
    let title = vm.title();
    let hover = vm
        .path
        .as_ref()
        .map_or_else(|| title.clone(), |p| p.display().to_string());
    let label = if vm.dirty {
        format!("{title} \u{25CF}")
    } else {
        title.clone()
    };
    let is_image = vm.is_image();
    let markdown_file = !is_image && vm.is_markdown();
    let conflicts = vm.conflict_count();
    let path = vm.path.clone();
    let mut reveal_in_sidebar = None;
    let mut reveal_in_explorer = None;
    let mut format_clicked = false;
    header::header_with_menu(
        ui,
        &controls::file_badge,
        |ui| {
            ui.add(egui::Label::new(RichText::new(label).strong()).truncate())
                .on_hover_text(hover);
            if conflicts > 0 {
                ui.label(
                    RichText::new((t.editor_conflicts)(conflicts))
                        .small()
                        .color(theme::text_muted()),
                );
            }
            if let Some(img) = vm.image.as_mut() {
                ui.label(
                    RichText::new(format!("{} \u{00D7} {}", img.size[0], img.size[1]))
                        .small()
                        .color(theme::text_muted()),
                );
                if controls::toggle(ui, img.actual_size, "1:1").clicked() {
                    img.actual_size = !img.actual_size;
                }
            } else if markdown_file && !vm.loading {
                if controls::toggle(ui, vm.preview, t.editor_preview).clicked() {
                    let frame = ui.ctx().cumulative_frame_nr();
                    vm.switching.get_or_insert(frame);
                }
                // Formatting would read conflict markers as Markdown.
                if !vm.preview && vm.conflict_count() == 0 && ui.button(t.editor_format).clicked() {
                    format_clicked = true;
                }
            }
        },
        |ui| {
            let reveal_btn = egui::Button::new(t.editor_reveal_in_sidebar)
                .shortcut_text(keymap::shortcut_text(Action::RevealInSidebar));
            if ui
                .add_enabled(path.is_some(), reveal_btn)
                .on_disabled_hover_text(t.editor_save_first)
                .clicked()
            {
                reveal_in_sidebar = path.clone();
                ui.close();
            }
            if let Some(p) = &path {
                if ui.button(t.path_view_in_explorer).clicked() {
                    reveal_in_explorer = Some(p.parent().unwrap_or(p).to_path_buf());
                    ui.close();
                }
                if ui.button(t.path_copy_full).clicked() {
                    ui.ctx().copy_text(p.display().to_string());
                    ui.close();
                }
            }
            ui.separator();
        },
    );
    out.view.reveal_in_sidebar = reveal_in_sidebar;
    out.view.reveal_in_explorer = reveal_in_explorer;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(6)))
        .show(ui, |ui| {
            if vm.loading {
                let area = ui.max_rect();
                crate::ui::loading::show_over(ui, area, t.editor_loading_file);
            } else if is_image {
                show_image(ui, vm, &title);
            } else {
                if vm.disk_changed {
                    out.error = disk_bar(ui, vm).map(|e| (t.workspace_reload_failed, e));
                }
                if vm.preview && markdown_file {
                    let id = crate::workspace::find::preview_id(vm.id);
                    let mark = crate::workspace::find::mark(
                        ui.ctx(),
                        crate::workspace::WindowKind::Editor(vm.id),
                    );
                    let jump = mark
                        .as_ref()
                        .is_some_and(|m| crate::workspace::find::take_jump(ui, m));
                    let out = egui::ScrollArea::vertical()
                        .id_salt(("preview", vm.id))
                        .auto_shrink([false, false])
                        .animated(false)
                        .show_viewport(ui, |ui, viewport| {
                            let origin_y = ui.cursor().min.y;
                            let from = ui
                                .ctx()
                                .graphics(|g| g.get(ui.layer_id()).map_or(0, |l| l.next_idx().0));
                            preview_virtual(
                                ui,
                                md_cache,
                                &mut vm.preview_heights,
                                origin_y,
                                viewport,
                                id,
                                &vm.text,
                                mark.as_ref(),
                                jump,
                            );
                            if mark.is_some() {
                                crate::workspace::find::blacken_current(ui, from);
                            }
                        });
                    vm.preview_heights.after(&out);
                    crate::ui::selection_menu::transcript(ui, out.inner_rect);
                } else if vm.highlight_ready(ui.style(), &mut out.highlight) {
                    edit(ui, vm, options);
                    vm.poll_highlight_continuation(ui.style(), &mut out.highlight);
                } else {
                    let area = ui.available_rect_before_wrap();
                    crate::ui::loading::show_over(ui, area, t.editor_loading_file);
                }
            }
        });
    if format_clicked {
        if let Err(error) = vm.format_markdown(ui.ctx()) {
            out.error = Some((crate::i18n::t().app.err_format_file, error.to_string()));
        }
    }
    out
}

/// Draws an image centered inside the window, scaled to fit or at 1:1 pixels inside a scroll area.
pub(super) fn show_image(ui: &mut egui::Ui, vm: &mut EditorVm, title: &str) {
    let Some(img) = vm.image.as_mut() else {
        return;
    };
    if let Some(pixels) = img.pending.take() {
        let name = format!("file-image-{}", vm.id.0);
        img.texture = Some(
            ui.ctx()
                .load_texture(name, pixels, egui::TextureOptions::LINEAR),
        );
    }
    let Some(tex) = &img.texture else {
        return;
    };
    let natural = egui::vec2(img.size[0].max(1) as f32, img.size[1].max(1) as f32);
    let draw = |ui: &mut egui::Ui, size: egui::Vec2| {
        let resp = ui.add(
            egui::Image::from_texture((tex.id(), size))
                .fit_to_exact_size(size)
                .alt_text(title),
        );
        ui.painter().rect_stroke(
            resp.rect,
            egui::CornerRadius::same(theme::CARD_RADIUS),
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Outside,
        );
    };
    if img.actual_size {
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail = ui.available_size();
                let pad_x = ((avail.x - natural.x) * 0.5).max(0.0);
                let pad_y = ((avail.y - natural.y) * 0.5).max(0.0);
                ui.add_space(pad_y);
                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    draw(ui, natural);
                });
            });
    } else {
        let avail = (ui.available_size() - egui::vec2(4.0, 4.0)).max(egui::vec2(1.0, 1.0));
        let scale = (avail.x / natural.x).min(avail.y / natural.y).min(1.0);
        let size = (natural * scale).max(egui::vec2(1.0, 1.0));
        let pad = ((ui.available_size() - size) * 0.5).max(egui::Vec2::ZERO);
        ui.add_space(pad.y);
        ui.horizontal(|ui| {
            ui.add_space(pad.x);
            draw(ui, size);
        });
    }
}

pub(super) fn disk_bar(ui: &mut egui::Ui, vm: &mut EditorVm) -> Option<String> {
    let t = &crate::i18n::t().workspace;
    let mut err = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(t.editor_changed_on_disk)
                .small()
                .color(theme::text_muted()),
        );
        if ui
            .add(crate::ui::controls::pill_button(t.editor_reload))
            .clicked()
        {
            err = vm.reload().err();
        }
        if ui
            .add(crate::ui::controls::pill_button(t.editor_keep_mine))
            .clicked()
        {
            vm.disk_changed = false;
            vm.disk_mtime = vm.path.as_deref().and_then(mtime);
        }
    });
    err
}

/// The line-number gutter and the text edit, scrolling together.
pub(super) fn edit(ui: &mut egui::Ui, vm: &mut EditorVm, options: TextOptions) {
    let font = TextStyle::Monospace.resolve(ui.style());
    let row_h = ui.fonts_mut(|f| f.row_height(&font));
    let avail = ui.available_size();
    let language = syntax_token(vm.syntax_path());
    let EditorVm {
        id,
        text,
        dirty,
        revision,
        selection,
        gutter,
        text_galley,
        last_cursor,
        pending_line,
        marks,
        conflicts,
        ..
    } = vm;
    let id = *id;
    let rev = *revision;
    let color = theme::text_muted();
    let wrap = options.word_wrap;
    let gutter_galley = (!wrap).then(|| gutter.galley(ui, text, rev, font.clone(), color));
    let gutter_width = if wrap {
        gutter.width(ui, text, rev, &font)
    } else {
        0.0
    };
    let edit_id = editor_text_id(id);
    let focused = ui.memory(|m| m.has_focus(edit_id));
    // A conflict button clicked this frame: the block's start and the side kept.
    let mut resolve = None;
    // Wrapped text never scrolls sideways.
    let scrolled = egui::ScrollArea::new([!wrap, true])
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                // Wrapped, the numbers depend on the rows, so they are painted once those exist.
                let numbers = if let Some(galley) = gutter_galley {
                    let label = egui::Label::new(egui::WidgetText::Galley(galley));
                    ui.add(label.selectable(false)).rect
                } else {
                    let size = egui::vec2(gutter_width, 0.0);
                    ui.allocate_exact_size(size, egui::Sense::hover()).0
                };
                ui.add_space(MARK_SLOT);
                let width =
                    (avail.x - numbers.width() - MARK_SLOT - ui.spacing().item_spacing.x - 12.0)
                        .max(100.0);
                let rows = (avail.y / row_h).ceil() as usize;
                let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, width: f32| {
                    let buf = buf.as_str();
                    let key = HighlightKey::new(ui.style(), rev, buf.len(), language.clone());
                    let wrap_at = if wrap { width.floor() } else { f32::INFINITY };
                    text_galley.layout(ui, key, focused, buf, wrap_at)
                };
                if focused && options.insert_spaces {
                    tab_to_spaces(ui, options.tab_size);
                }
                // A link asked for a line: the cursor goes to its start and the text takes focus,
                // before the edit is laid out, so the band and the caret land there this frame.
                if let Some(line) = *pending_line {
                    let (start, _) = line_start(text, line);
                    let mut state =
                        egui::TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(start),
                        )));
                    state.store(ui.ctx(), edit_id);
                    ui.memory_mut(|m| m.request_focus(edit_id));
                }
                // The tint of conflict blocks and the band under the cursor's line go beneath the
                // text: their slots are taken now and filled once the rows are known.
                let tint = ui.painter().add(egui::Shape::Noop);
                let band = ui.painter().add(egui::Shape::Noop);
                let output = egui::TextEdit::multiline(text)
                    .id(edit_id)
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .desired_width(width)
                    .desired_rows(rows)
                    .layouter(&mut layouter)
                    .show(ui);
                // The right-click menu copies what is selected here, and must know it.
                if output.response.has_focus() && output.cursor_range.is_some_and(|r| !r.is_empty())
                {
                    crate::ui::selection_menu::mark_code_selection(ui);
                }
                if output.response.dragged() {
                    crate::ui::selection_menu::mark_code_drag(ui.ctx());
                }
                // A right click on an address in the text offers to open it.
                if ui.input(|i| i.pointer.secondary_clicked()) {
                    if let Some(pos) = ui.input(|i| i.pointer.interact_pos()).filter(|p| {
                        output.response.rect.contains(*p)
                            && ui.ctx().layer_id_at(*p) == Some(ui.layer_id())
                    }) {
                        let at = output.galley.cursor_from_pos(pos - output.galley_pos);
                        crate::ui::selection_menu::note_text_link(ui, text, at.index.into());
                    }
                }
                if output.response.changed() {
                    *dirty = true;
                    *revision += 1;
                    text_galley.set_revision(*revision);
                }
                let blocks = conflicts.of(text, *revision);
                if !blocks.is_empty() {
                    let (shapes, clicked) = conflict_marks(
                        ui,
                        &output.galley,
                        output.galley_pos,
                        output.response.rect,
                        blocks,
                    );
                    ui.painter().set(tint, egui::Shape::Vec(shapes));
                    resolve = clicked;
                }
                // The cached galley, not the output's: a selection copies that one every frame.
                let mut wrapped_rows = None;
                if let Some(laid) = text_galley.galley.as_ref().filter(|_| wrap) {
                    let numbers_galley = gutter.wrapped_galley(ui, laid, font, color);
                    let pos = egui::pos2(numbers.left(), output.galley_pos.y);
                    ui.painter().galley(pos, numbers_galley, color);
                    wrapped_rows = Some(gutter.line_rows.as_slice());
                }
                if !marks.marks().is_empty() && (!wrap || wrapped_rows.is_some()) {
                    let mid = (numbers.right() + output.galley_pos.x) / 2.0;
                    let column = egui::Rangef::new(mid - MARK_WIDTH / 2.0, mid + MARK_WIDTH / 2.0);
                    paint_marks(
                        ui,
                        &output.galley,
                        output.galley_pos,
                        column,
                        marks.marks(),
                        wrapped_rows,
                    );
                }
                if output.response.has_focus() {
                    if let Some(range) = output.cursor_range {
                        let rect = cursor_line_rect(
                            &output.galley,
                            output.galley_pos,
                            range.primary.index.into(),
                            output.response.rect,
                        );
                        ui.painter().set(
                            band,
                            egui::Shape::rect_filled(rect, 0.0, theme::current_line()),
                        );
                    }
                }
                if let Some(mark) =
                    crate::workspace::find::mark(ui.ctx(), crate::workspace::WindowKind::Editor(id))
                {
                    crate::workspace::find::paint_text_matches(
                        ui,
                        &output.galley,
                        output.galley_pos,
                        &mark,
                    );
                }
                if options.show_whitespace {
                    paint_whitespace(ui, &output.galley, output.galley_pos);
                }
                // A link asked for a line: scrolled to once, now that the rows exist.
                if let Some(line) = pending_line.take() {
                    let rect = line_rect(&output.galley, output.galley_pos, text, line);
                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                }
                // Follows the cursor only while the text has focus: clicking into a session's
                // composer must not forget what was selected here.
                if output.response.has_focus() {
                    // Scanning the text for line numbers only when the cursor or text moved.
                    if output.cursor_range != *last_cursor || output.response.changed() {
                        *last_cursor = output.cursor_range;
                        *selection = output.cursor_range.and_then(|r| {
                            let range = r.as_sorted_char_range();
                            selected_lines(text, range.start.0, range.end.0)
                        });
                    }
                }
            });
        });
    crate::ui::selection_menu::transcript(ui, scrolled.inner_rect);
    if let Some((start, choice)) = resolve {
        vm.resolve_conflict(ui.ctx(), start, choice);
        ui.ctx().request_repaint();
    }
}

/// Tints the current and incoming sides of the conflict blocks on screen, and puts Accept
/// buttons at the right end of each `<<<<<<<` line. Returns the tint and the button clicked.
fn conflict_marks(
    ui: &mut egui::Ui,
    galley: &egui::Galley,
    pos: egui::Pos2,
    bounds: egui::Rect,
    blocks: &[conflict::Located],
) -> (Vec<egui::Shape>, Option<(usize, ConflictChoice)>) {
    let t = &crate::i18n::t().workspace;
    let clip = ui.clip_rect();
    // The chars on screen, so blocks above and below cost nothing.
    let first: usize = galley.cursor_from_pos(clip.min - pos).index.into();
    let last: usize = galley.cursor_from_pos(clip.max - pos).index.into();
    let mut shapes = Vec::new();
    let mut clicked = None;
    for block in blocks
        .iter()
        .skip_while(|b| b.end < first)
        .take_while(|b| b.start <= last)
    {
        let mut current_rect = None;
        for (i, (chars, color)) in [
            (&block.current, theme::diff_del_bg()),
            (&block.incoming, theme::diff_add_bg()),
        ]
        .into_iter()
        .enumerate()
        {
            if chars.is_empty() {
                continue;
            }
            let top = cursor_line_rect(galley, pos, chars.start, bounds);
            let bottom = cursor_line_rect(galley, pos, chars.end - 1, bounds);
            let band = top.union(bottom);
            if i == 0 {
                current_rect = Some(band);
            }
            shapes.push(egui::Shape::rect_filled(band, 0.0, color));
        }
        let row = galley.pos_from_cursor(egui::text::CCursor::new(block.start));
        let right = clip.right().min(bounds.right()) - 6.0;
        let height = row.height().max(ui.spacing().interact_size.y + 4.0);
        // Keep the buttons strictly inside the current-side container (with a small top inset).
        let top = match current_rect {
            Some(band) if band.height() >= height + 6.0 => band.top() + 3.0,
            Some(band) => band.top() + ((band.height() - height) * 0.5).max(0.0),
            None => (pos.y + row.min.y).max(bounds.top()),
        };
        let rect = egui::Rect::from_min_max(
            egui::pos2(bounds.left().max(clip.left()), top),
            egui::pos2(right, top + height),
        );
        if !rect.intersects(clip) {
            continue;
        }
        let mut row_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("conflict", block.start))
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        row_ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
        row_ui.spacing_mut().item_spacing.x = 6.0;
        // Right to left: the last one reads first.
        for (label, choice) in [
            (t.editor_accept_both, ConflictChoice::Both),
            (t.editor_accept_incoming, ConflictChoice::Incoming),
            (t.editor_accept_current, ConflictChoice::Current),
        ] {
            let btn = egui::Button::new(RichText::new(label).small()).min_size(egui::Vec2::ZERO);
            if row_ui.add(btn).clicked() {
                clicked = Some((block.start, choice));
            }
        }
    }
    (shapes, clicked)
}

/// The bars (added, modified) and wedges (deleted) of `marks` in `column`, for the rows on screen
/// only. `line_rows` is the row each line starts on when lines wrap; without it a line is a row.
fn paint_marks(
    ui: &egui::Ui,
    galley: &egui::Galley,
    pos: egui::Pos2,
    column: egui::Rangef,
    marks: &[LineMark],
    line_rows: Option<&[usize]>,
) {
    let rows = &galley.rows;
    let Some(last) = rows.last() else {
        return;
    };
    let clip = ui.clip_rect();
    let row_of = |line: usize| match line_rows {
        Some(starts) => starts.get(line).copied(),
        None => Some(line),
    };
    // The top edge of `row`; past the last row, its bottom edge.
    let top_of = |row: usize| {
        pos.y
            + rows
                .get(row)
                .map_or(last.rect().bottom(), |r| r.rect().top())
    };
    let painter = ui.painter();
    for mark in marks {
        let (Some(first), Some(end)) = (row_of(mark.start), row_of(mark.end)) else {
            break;
        };
        let top = top_of(first);
        // Marks run down the text in order.
        if top > clip.bottom() + WEDGE_HALF {
            break;
        }
        if mark.kind == MarkKind::Deleted {
            if top + WEDGE_HALF < clip.top() {
                continue;
            }
            let points = vec![
                egui::pos2(column.min, top - WEDGE_HALF),
                egui::pos2(column.min + WEDGE_WIDTH, top),
                egui::pos2(column.min, top + WEDGE_HALF),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                theme::danger(),
                egui::Stroke::NONE,
            ));
            continue;
        }
        let bottom = rows
            .get(end.saturating_sub(1).max(first))
            .map_or(last.rect().bottom(), |r| r.rect().bottom())
            + pos.y;
        if bottom < clip.top() {
            continue;
        }
        let color = match mark.kind {
            MarkKind::Added => theme::ok(),
            _ => theme::warn(),
        };
        let rect = egui::Rect::from_x_y_ranges(column, top..=bottom);
        painter.rect_filled(rect, egui::CornerRadius::ZERO, color);
    }
}

/// The band across the whole line (every row of it, when it wraps) that holds the char `index`,
/// as wide as `bounds`, `pos` being the galley's own position.
pub(super) fn cursor_line_rect(
    galley: &egui::Galley,
    pos: egui::Pos2,
    index: usize,
    bounds: egui::Rect,
) -> egui::Rect {
    let at = egui::text::CCursor::new(index);
    let first = galley.pos_from_cursor(galley.cursor_begin_of_paragraph(&at));
    let last = galley.pos_from_cursor(galley.cursor_end_of_paragraph(&at));
    egui::Rect::from_min_max(
        egui::pos2(bounds.left(), pos.y + first.min.y),
        egui::pos2(bounds.right(), pos.y + last.max.y),
    )
}

/// The char index where the 1-based `line` of `text` starts, with the line it really is: a line
/// past the end is the last one, and `0` the first.
pub(super) fn line_start(text: &str, line: usize) -> (usize, usize) {
    let last = text.split('\n').count();
    let line = line.clamp(1, last);
    let start = text
        .split('\n')
        .take(line - 1)
        .map(|l| l.chars().count() + 1)
        .sum();
    (start, line)
}

/// Where the 1-based `line` of `text` is on screen, from the galley it was laid out in (a line
/// that wraps starts on its first row), `pos` being the galley's own position.
pub(super) fn line_rect(
    galley: &egui::Galley,
    pos: egui::Pos2,
    text: &str,
    line: usize,
) -> egui::Rect {
    let (start, _) = line_start(text, line);
    let row = galley.pos_from_cursor(egui::text::CCursor::new(start));
    egui::Rect::from_min_max(
        egui::pos2(pos.x + row.min.x, pos.y + row.min.y),
        egui::pos2(pos.x + row.min.x + 1.0, pos.y + row.max.y),
    )
}

/// Turns this frame's plain Tab presses into `tab_size` spaces of typed text; Shift+Tab and any
/// other chord are left to egui.
fn tab_to_spaces(ui: &egui::Ui, tab_size: usize) {
    ui.input_mut(|i| {
        for event in &mut i.events {
            if matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none()
            ) {
                *event = egui::Event::Text(" ".repeat(tab_size));
            }
        }
    });
}

/// Indexes of the spaces and tabs of a row: all of them, like VS Code's `renderWhitespace: all`.
pub(super) fn whitespace_in(row: &egui::epaint::text::Row) -> impl Iterator<Item = usize> + '_ {
    row.glyphs
        .iter()
        .enumerate()
        .filter(|(_, g)| g.chr == ' ' || g.chr == '\t')
        .map(|(i, _)| i)
}

/// Draws a faint dot over each space and a faint dash over each tab, only for what is on
/// screen.
pub(super) fn paint_whitespace(ui: &egui::Ui, galley: &egui::Galley, pos: egui::Pos2) {
    let clip = ui.clip_rect();
    let color = theme::whitespace();
    let painter = ui.painter();
    for placed in &galley.rows {
        let rect = placed.rect();
        if pos.y + rect.bottom() < clip.top() {
            continue;
        }
        if pos.y + rect.top() > clip.bottom() {
            break;
        }
        let y = pos.y + rect.center().y;
        for i in whitespace_in(&placed.row) {
            let glyph = &placed.glyphs[i];
            let x = pos.x + placed.pos.x + glyph.pos.x;
            if x + glyph.advance_width < clip.left() {
                continue;
            }
            if x > clip.right() {
                break;
            }
            if glyph.chr == ' ' {
                // A square dot: two triangles, where a circle takes many.
                let center = egui::pos2(x + glyph.advance_width / 2.0, y);
                painter.rect_filled(
                    egui::Rect::from_center_size(center, egui::vec2(2.0, 2.0)),
                    0.0,
                    color,
                );
            } else {
                let (from, to) = (x + 2.0, x + glyph.advance_width - 2.0);
                painter.line_segment(
                    [egui::pos2(from, y), egui::pos2(to, y)],
                    egui::Stroke::new(1.0, color),
                );
            }
        }
    }
}

pub enum CloseChoice {
    Save,
    DontSave,
    Cancel,
}

/// "Save changes to <name>?"; Esc cancels.
pub fn close_modal(ctx: &egui::Context, name: &str) -> Option<CloseChoice> {
    let t = &crate::i18n::t().workspace;
    let mut choice = None;
    let resp = crate::ui::modal(ctx, egui::Id::unique("editor_close"))
        .strip(theme::warn())
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(theme::title((t.editor_save_changes_title)(name), 16.0));
            ui.label(RichText::new(t.editor_unsaved_hint).color(theme::text_muted()));
            ui.add_space(6.0);
            crate::ui::modal_actions(ui, |ui| {
                if ui.add(controls::primary_button(t.editor_save)).clicked() {
                    choice = Some(CloseChoice::Save);
                }
                if ui.button(t.editor_dont_save).clicked() {
                    choice = Some(CloseChoice::DontSave);
                }
                if ui.button(t.editor_cancel).clicked() {
                    choice = Some(CloseChoice::Cancel);
                }
            });
        });
    if choice.is_none() && resp.should_close() {
        choice = Some(CloseChoice::Cancel);
    }
    choice
}
