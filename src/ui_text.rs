use crate::builtin_diff::{
    Cancellation, Column, DiffType, Display, Issue, Side, SideDecoration, Snapshot,
};
use crate::diff::{self, Kind, Line, TextChanges, TextDocument};
use crate::diff_selection::{Contents, Interaction};
use crate::logging::ReadLog;
use crate::syntax::{Role, Span};
use crate::theme::{self, ChangeColors, Palette};
use crate::ui::{Checkbox, compact_button, paint};
use crate::ui_diff::{Panel, column_rect};
use eframe::egui::{
    self, Color32, FontId, Rect, RichText, Sense, Stroke, Vec2, pos2, text::LayoutJob,
    text::TextFormat,
};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

const CONTEXT_LINES: usize = 5;
const TEXT_ROW_HEIGHT: f32 = 20.0;
pub(super) const TEXT_INSET: f32 = 54.0;

// Return points per second. A stationary pointer still advances the selection.
fn edge_speed(position: f32, min: f32, max: f32) -> f32 {
    if max <= min {
        return 0.0;
    }
    let outside = position - position.clamp(min, max);
    let proximity = outside / 28.0;
    const MAX_POINTS_PER_SECOND: f32 = 900.0;
    let depth = proximity.abs().min(1.0);
    proximity.signum() * depth * (2.0 - depth) * MAX_POINTS_PER_SECOND
}

#[derive(Clone, Copy, Default)]
struct TextDiffNavigation {
    offset: f32,
    focus: Option<usize>,
}

impl TextDiffNavigation {
    fn targets(self, changes: &[usize]) -> (Option<usize>, Option<usize>) {
        let anchor = self
            .focus
            .unwrap_or_else(|| (self.offset / TEXT_ROW_HEIGHT) as usize);
        let previous = changes.partition_point(|&row| row < anchor);
        let next =
            previous + usize::from(self.focus.is_some() && changes.get(previous) == Some(&anchor));
        (
            previous.checked_sub(1).map(|index| changes[index]),
            changes.get(next).copied(),
        )
    }

    fn update(&mut self, offset: f32, jump: Option<usize>) {
        if jump.is_some() || self.offset != offset {
            self.focus = jump;
        }
        self.offset = offset;
    }
}

fn text_diff_rows(lines: &[Line], changes_only: bool) -> (Vec<usize>, Vec<usize>) {
    let mut indices = Vec::with_capacity(lines.len());
    let mut changes = Vec::new();
    let mut start = 0;
    for run in lines.chunk_by(|a, b| (a.kind == Kind::Equal) == (b.kind == Kind::Equal)) {
        let end = start + run.len();
        if run[0].kind != Kind::Equal {
            changes.push(indices.len());
            indices.extend(start..end);
        } else if !changes_only {
            indices.extend(start..end);
        } else {
            let head_end = if start > 0 {
                (start + CONTEXT_LINES).min(end)
            } else {
                start
            };
            indices.extend(start..head_end);
            if end < lines.len() {
                indices.extend(head_end.max(end.saturating_sub(CONTEXT_LINES))..end);
            }
        }
        start = end;
    }
    (indices, changes)
}

#[derive(Default)]
pub(crate) struct TextView {
    navigation: TextDiffNavigation,
    scroll_version: u64,
    positioned: bool,
    pending_line: Option<(Column, usize)>,
    rows: Option<TextRows>,
    interaction: Interaction,
    horizontal: [HorizontalView; 2],
}

#[derive(Default)]
struct HorizontalView {
    offset: f32,
    width: f32,
}

impl HorizontalView {
    fn show_bar(&mut self, ui: &mut egui::Ui, bounds: Rect, body: Rect, column: Column) {
        let track = Rect::from_min_max(pos2(bounds.left() + TEXT_INSET, body.bottom()), bounds.max);
        if !track.is_positive() {
            return;
        }
        let max = (self.width + 12.0 - track.width()).max(0.0);
        self.offset = self.offset.clamp(0.0, max);
        if max == 0.0 {
            return;
        }
        if ui.rect_contains_pointer(column_rect(body, column)) {
            let delta = ui.input_mut(|i| {
                let delta = i.smooth_scroll_delta.x;
                i.smooth_scroll_delta.x = 0.0;
                delta
            });
            self.offset = (self.offset - delta).clamp(0.0, max);
        }
        let mut footer = ui.new_child(egui::UiBuilder::new().max_rect(track));
        footer.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        let bar = egui::ScrollArea::horizontal()
            .id_salt(("diff-horizontal", column.index()))
            .horizontal_scroll_offset(self.offset)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .auto_shrink([false, true])
            .show(&mut footer, |ui| {
                ui.set_min_size(Vec2::new(self.width + 12.0, 1.0))
            });
        self.offset = bar.state.offset.x;
    }
}

struct TextRows {
    changes_only: bool,
    indices: Vec<usize>,
    blocks: Vec<usize>,
}

impl DiffType for TextView {
    type Data = TextDocument;
    type Changes = TextChanges;

    fn load(snapshot: Snapshot<'_>) -> Result<Self::Data, Issue> {
        diff::load_text(snapshot)
    }

    fn side_decoration(snapshot: &Snapshot<'_>, data: &Arc<Self::Data>) -> Option<SideDecoration> {
        if snapshot.is_gitlink {
            return None;
        }
        let path = Path::new(snapshot.path).file_name()?.to_owned();
        let data = Arc::clone(data);
        let cancel = snapshot.cancel.clone();
        Some(Box::new(move || data.highlight(Path::new(&path), &cancel)))
    }

    fn compare(
        sides: [Option<&Self::Data>; 2],
        log: &ReadLog,
        cancel: &Cancellation,
    ) -> Option<Self::Changes> {
        Some(diff::compare_text(sides, log, cancel))
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        display: Display<'_, Self::Data, Self::Changes>,
        panel: &mut Panel<'_>,
    ) {
        self.show_text(
            ui,
            display
                .sides
                .each_ref()
                .map(|side| side.map(|doc| doc.as_ref())),
            display.changes,
            panel,
        );
    }
}

impl TextView {
    fn reveal_line(
        &mut self,
        changes: &TextChanges,
        column: Column,
        number: usize,
    ) -> Option<usize> {
        let aligned = changes.lines.iter().position(|line| {
            let entry = match column {
                Column::Left => &line.old,
                Column::Right => &line.new,
            };
            entry.as_ref().is_some_and(|(n, _)| *n == number)
        })?;
        let rows = self.rows.as_mut()?;
        if let Ok(index) = rows.indices.binary_search(&aligned) {
            return Some(index);
        }
        // Reveal just this context without changing the saved changes-only preference.
        let (mut indices, mut blocks) = text_diff_rows(&changes.lines, true);
        let start = aligned.saturating_sub(CONTEXT_LINES);
        let end = (aligned + CONTEXT_LINES + 1).min(changes.lines.len());
        let first = indices.partition_point(|&i| i < start);
        let last = indices.partition_point(|&i| i < end);
        for block in &mut blocks {
            if *block >= last {
                *block += (end - start) - (last - first);
            } else if *block >= first {
                *block = first + indices[*block] - start;
            }
        }
        indices.splice(first..last, start..end);
        rows.indices = indices;
        rows.blocks = blocks;
        Some(first + aligned - start)
    }

    fn update_rows(&mut self, changes: &TextChanges, changes_only: bool) {
        if self
            .rows
            .as_ref()
            .is_none_or(|rows| rows.changes_only != changes_only)
        {
            self.interaction.selection = None;
            self.interaction.dragging = false;
            self.interaction.find.missing = false;
            let (indices, blocks) = text_diff_rows(&changes.lines, changes_only);
            self.rows = Some(TextRows {
                changes_only,
                indices,
                blocks,
            });
        }
    }

    pub fn show_text(
        &mut self,
        ui: &mut egui::Ui,
        sides: [Side<&TextDocument>; 2],
        changes: Option<&TextChanges>,
        panel: &mut Panel<'_>,
    ) {
        let mut jump = None;
        let colors = theme::palette(ui.ctx());
        panel.controls(ui, |ui, changes_only| {
            if let Some(changes) = changes {
                self.update_rows(changes, *changes_only);
            } else {
                self.rows = None;
            }
            let targets = self
                .rows
                .as_ref()
                .map_or((None, None), |rows| self.navigation.targets(&rows.blocks));
            if let Some(changes) = changes {
                let summary = if changes.added + changes.removed == 0 {
                    "文本内容相同".to_owned()
                } else {
                    format!("+{}  −{}", changes.added, changes.removed)
                };
                ui.label(RichText::new(summary).small().color(colors.muted));
            }
            let response =
                ui.add_enabled(changes.is_some(), Checkbox::new(changes_only, "仅显示变更"));
            let step = crate::shortcuts::change_step(ui);
            if ui
                .add_enabled(targets.1.is_some(), compact_button("↓"))
                .on_hover_text("下一处变更 (F6)")
                .clicked()
                || step == 1
            {
                jump = targets.1;
            }
            if ui
                .add_enabled(targets.0.is_some(), compact_button("↑"))
                .on_hover_text("上一处变更 (Shift+F6)")
                .clicked()
                || step == -1
            {
                jump = targets.0;
            }
            if response.changed() {
                self.navigation = TextDiffNavigation::default();
                self.scroll_version += 1;
                self.positioned = false;
                jump = None;
                if let Some(changes) = changes {
                    self.update_rows(changes, *changes_only);
                }
            }
        });

        let lengths = sides
            .each_ref()
            .map(|side| side.ready().map_or(0, |doc| doc.lines.len()));
        let requested = self.interaction.go_to_line(ui, lengths);
        // A user may navigate the raw source before the aligned comparison arrives.
        let line_jump = if changes.is_some() {
            requested.or(self.pending_line.take())
        } else {
            if requested.is_some() {
                self.pending_line = requested;
            }
            requested
        };
        if let Some((column, number)) = line_jump {
            jump = match changes {
                Some(changes) => self.reveal_line(changes, column, number),
                None => Some(number - 1),
            };
            if let Some(row) = jump
                && let Some(text) = sides[column.index()]
                    .ready()
                    .and_then(|doc| doc.lines.get(number - 1))
            {
                self.positioned = true;
                self.horizontal[column.index()].offset = 0.;
                self.interaction.select_line(column, row, text);
            }
        }
        let rows = self.rows.as_ref();
        let count = rows.map_or_else(
            || {
                sides
                    .iter()
                    .filter_map(Side::ready)
                    .map(|doc| doc.lines.len())
                    .max()
                    .unwrap_or(0)
            },
            |r| r.indices.len(),
        );
        let contents = Contents {
            source: crate::diff_selection::Source::Diff(&sides),
            aligned: changes.zip(rows).map(|(c, r)| (c, r.indices.as_slice())),
            count,
        };
        let search_jump = self.interaction.toolbar(ui, &contents);
        let location = panel.location;
        panel.body(ui, &sides, |ui, panel_rect| {
            let mut body = panel_rect;
            let bar_height = egui::style::ScrollStyle::solid().allocated_width() + 2.0;
            let overflow = self
                .horizontal
                .iter()
                .any(|side| side.width + 12.0 > body.width() * 0.5 - TEXT_INSET);
            if overflow {
                body.max.y = (body.bottom() - bar_height).max(body.top());
            }
            let mut drag_y = 0.0;
            if self.interaction.dragging
                && let Some(selection) = self.interaction.selection
                && let Some((pos, dt)) = ui.input(|i| {
                    let pos = i.pointer.interact_pos()?;
                    (i.pointer.primary_down() && i.pointer.is_decidedly_dragging())
                        .then_some((pos, i.stable_dt.min(0.05)))
                })
            {
                let bounds = column_rect(body, selection.side);
                let side = &mut self.horizontal[selection.side.index()];
                let left = bounds.left() + TEXT_INSET;
                let dx = edge_speed(pos.x, bounds.left(), bounds.right()) * dt;
                let max = (side.width + 12.0 - (bounds.right() - left)).max(0.0);
                let next = (side.offset + dx).clamp(0.0, max);
                if side.offset != next {
                    side.offset = next;
                    ui.ctx().request_repaint();
                }
                drag_y = edge_speed(pos.y, body.top(), body.bottom()) * dt;
            }
            if overflow {
                for column in Column::BOTH {
                    self.horizontal[column.index()].show_bar(
                        ui,
                        column_rect(panel_rect, column),
                        body,
                        column,
                    );
                }
            } else {
                for side in &mut self.horizontal {
                    side.offset = 0.0;
                }
            }
            let mut viewport = ui.new_child(egui::UiBuilder::new().max_rect(body));
            viewport.set_clip_rect(ui.clip_rect().intersect(body));
            let ui = &mut viewport;
            if !self.positioned
                && let Some(rows) = rows
            {
                jump = jump.or_else(|| rows.blocks.first().copied());
                self.positioned = true;
            }
            let focus = jump.or(self.navigation.focus);
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt(("text-diff", self.scroll_version))
                .auto_shrink([false, false]);
            if let Some(row) = search_jump.or(jump) {
                let visible_rows = (body.height() / TEXT_ROW_HEIGHT) as usize;
                let lead = CONTEXT_LINES.min(visible_rows.saturating_sub(1) / 2);
                scroll = scroll
                    .vertical_scroll_offset(row.saturating_sub(lead) as f32 * TEXT_ROW_HEIGHT);
            } else if drag_y != 0.0 {
                let max = (count as f32 * TEXT_ROW_HEIGHT - body.height()).max(0.0);
                scroll = scroll
                    .vertical_scroll_offset((self.navigation.offset + drag_y).clamp(0.0, max));
            }
            let mut value = None;
            ui.spacing_mut().item_spacing.y = 0.0;
            let output = scroll.show_rows(ui, TEXT_ROW_HEIGHT, count, |ui, visible| {
                for index in visible {
                    let aligned = changes.zip(rows).map(|(changes, rows)| {
                        let row_index = rows.indices[index];
                        (&changes.lines[row_index], changes.inline.get(&row_index))
                    });
                    let line = aligned.map(|(line, _)| line);
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), TEXT_ROW_HEIGHT),
                        Sense::hover(),
                    );
                    let row = Rect::from_min_max(
                        pos2(body.left(), rect.top()),
                        pos2(body.right(), rect.bottom()),
                    );
                    for column in Column::BOTH {
                        let bounds = column_rect(row, column);
                        let (entry, change) = match (line, column) {
                            (Some(line), Column::Left) => (
                                line.old
                                    .as_ref()
                                    .map(|(number, text)| (*number, text.as_str())),
                                matches!(line.kind, Kind::Remove | Kind::Replace)
                                    .then_some((colors.removed, '−')),
                            ),
                            (Some(line), Column::Right) => (
                                line.new
                                    .as_ref()
                                    .map(|(number, text)| (*number, text.as_str())),
                                matches!(line.kind, Kind::Add | Kind::Replace)
                                    .then_some((colors.added, '+')),
                            ),
                            (None, _) => (
                                sides[column.index()]
                                    .ready()
                                    .and_then(|doc| doc.lines.get(index))
                                    .map(|text| (index + 1, text.as_str())),
                                None,
                            ),
                        };
                        if let Some(entry) = entry {
                            let syntax = sides[column.index()]
                                .ready()
                                .and_then(|doc| doc.syntax.get())
                                .map_or(&[][..], |syntax| syntax.line(entry.0));
                            let inline = aligned
                                .and_then(|(_, inline)| inline)
                                .map_or(&[][..], |inline| inline[column.index()].as_slice());
                            let (origin, galley) = code(
                                ui,
                                bounds,
                                entry,
                                &colors,
                                change,
                                (syntax, inline),
                                self.horizontal[column.index()].offset,
                            );
                            let width = &mut self.horizontal[column.index()].width;
                            if galley.size().x > *width {
                                *width = galley.size().x;
                                ui.ctx().request_repaint();
                            }
                            if self.interaction.row(
                                ui, &contents, location, column, index, entry, bounds, body,
                                origin, &galley,
                            ) {
                                value = Some(entry.1.to_owned());
                            }
                        }
                    }
                    if focus == Some(index) {
                        ui.painter().rect_stroke(
                            row.shrink(0.5),
                            0.0,
                            Stroke::new(1.0_f32, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            });
            if !ui.input(|i| i.pointer.primary_down()) {
                self.interaction.dragging = false;
            }
            let offset = output.state.offset.y;
            if jump.is_some() || self.navigation.offset != offset {
                ui.ctx().request_repaint();
            }
            self.navigation.update(offset, jump);
            value
        });
    }
}
fn code(
    ui: &egui::Ui,
    rect: Rect,
    (number, text): (usize, &str),
    colors: &Palette,
    change: Option<(ChangeColors, char)>,
    (syntax, inline): (&[Span], &[Range<usize>]),
    offset: f32,
) -> (egui::Pos2, Arc<egui::Galley>) {
    let gutter = Rect::from_min_max(rect.min, pos2(rect.left() + 49.0, rect.bottom()));
    let (gutter_text, gutter_color) = if let Some((change, sign)) = change {
        ui.painter().rect_filled(rect, 0.0, change.background);
        ui.painter().vline(
            rect.left() + 47.0,
            rect.y_range(),
            Stroke::new(2.0_f32, change.border),
        );
        (format!("{sign}{number}"), change.foreground)
    } else {
        (number.to_string(), colors.subtle)
    };
    paint(
        ui,
        gutter,
        rect.left() + 8.0,
        &gutter_text,
        FontId::monospace(11.0),
        gutter_color,
    );
    let x = rect.left() + TEXT_INSET;
    let content = Rect::from_min_max(pos2(x, rect.top()), rect.max);
    let inline_background = change.map_or(Color32::TRANSPARENT, |(change, _)| {
        change.background.lerp_to_gamma(change.border, 0.62)
    });
    let painter = ui
        .painter()
        .with_clip_rect(content.intersect(ui.clip_rect()));
    let galley = painter.layout_job(code_layout(text, colors, syntax, inline, inline_background));
    let origin = pos2(x - offset, rect.center().y - galley.size().y * 0.5);
    painter.galley(origin, galley.clone(), colors.text);
    (origin, galley)
}

pub(crate) fn code_layout(
    text: &str,
    colors: &Palette,
    syntax: &[Span],
    inline: &[Range<usize>],
    inline_background: Color32,
) -> LayoutJob {
    let font = FontId::monospace(12.0);
    if syntax.is_empty() && inline.is_empty() {
        return LayoutJob::simple_singleline(text.to_owned(), font, colors.text);
    }
    let mut job = LayoutJob {
        break_on_newline: false,
        ..Default::default()
    };
    let mut syntax = syntax.iter().peekable();
    let mut inline = inline.iter().peekable();
    let mut start = 0;
    while start < text.len() {
        let mut end = text.len();
        let mut foreground = colors.text;
        let mut background = Color32::TRANSPARENT;
        if let Some(span) = syntax.peek() {
            if start < span.range.start {
                end = span.range.start;
            } else {
                end = span.range.end;
                foreground = match span.role {
                    Role::Keyword => colors.accent,
                    Role::String => colors.added.foreground,
                    Role::Comment => colors.muted,
                    Role::Literal => colors.warning,
                    Role::Type => colors.accent.lerp_to_gamma(colors.text, 0.38),
                };
            }
        }
        if let Some(range) = inline.peek() {
            if start < range.start {
                end = end.min(range.start);
            } else {
                end = end.min(range.end);
                background = inline_background;
            }
        }
        job.append(
            &text[start..end],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: foreground,
                background,
                ..Default::default()
            },
        );
        start = end;
        if syntax.peek().is_some_and(|span| span.range.end == end) {
            syntax.next();
        }
        if inline.peek().is_some_and(|range| range.end == end) {
            inline.next();
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_decorated_rows_share_a_baseline_with_fallback_glyphs() {
        let mut definitions = egui::FontDefinitions::default();
        let emoji = definitions.font_data.get_mut("NotoEmoji-Regular").unwrap();
        Arc::make_mut(emoji).tweak.baseline_offset_factor = 0.25;
        let fonts = egui::epaint::text::Fonts::new(1.5, 1024, definitions);
        let colors = theme::palette(&egui::Context::default());
        let text = "H😀H";
        let syntax = [Span {
            range: 1..text.len() - 1,
            role: Role::String,
        }];
        let plain = fonts.layout_job(code_layout(text, &colors, &[], &[], Color32::TRANSPARENT));
        let decorated = fonts.layout_job(code_layout(
            text,
            &colors,
            &syntax,
            std::slice::from_ref(&(0..text.len())),
            Color32::RED,
        ));
        let glyphs = &plain.rows[0].glyphs;
        assert_ne!(glyphs[0].font_impl_ascent, glyphs[1].font_impl_ascent);
        assert_eq!(glyphs[0].pos.y, glyphs[1].pos.y);
        assert_eq!(glyphs.len(), decorated.rows[0].glyphs.len());
        assert!(
            glyphs
                .iter()
                .zip(&decorated.rows[0].glyphs)
                .all(|(plain, decorated)| plain.chr == decorated.chr && plain.pos == decorated.pos)
        );
    }

    #[test]
    fn selection_scroll_speed_depends_on_distance_to_edge() {
        let speed = |x| edge_speed(x, 0., 200.);
        for x in [0., 1., 100., 199., 200.] {
            assert_eq!(speed(x), 0.);
        }
        assert!(speed(201.) > 0.);
        assert!(speed(214.) > speed(201.));
        assert_eq!(speed(214.), 675.);
        assert_eq!(speed(228.), 900.);
        assert_eq!(speed(-14.), -speed(214.));
        assert_eq!(speed(250.), speed(228.));
    }

    #[test]
    fn hiding_context_preserves_separate_change_blocks() {
        let lines = [
            Kind::Equal,
            Kind::Replace,
            Kind::Add,
            Kind::Equal,
            Kind::Remove,
            Kind::Equal,
        ]
        .map(|kind| Line {
            old: None,
            new: None,
            kind,
        });
        assert_eq!(
            text_diff_rows(&lines, false),
            ((0..6).collect(), vec![1, 4])
        );
        assert_eq!(text_diff_rows(&lines, true), ((0..6).collect(), vec![1, 4]));
    }

    #[test]
    fn compact_diff_limits_context_and_keeps_every_changed_line() {
        let lines: Vec<_> = (0..64)
            .map(|i| Line {
                old: None,
                new: None,
                kind: match i {
                    10..=23 => Kind::Add,
                    29 => Kind::Replace,
                    50 => Kind::Remove,
                    _ => Kind::Equal,
                },
            })
            .collect();
        let (rows, blocks) = text_diff_rows(&lines, true);
        assert_eq!(rows, (5..35).chain(45..56).collect::<Vec<_>>());
        assert_eq!(blocks, [5, 24, 35]);
        assert!(text_diff_rows(&lines[..10], true).0.is_empty());
    }

    #[test]
    fn source_line_jump_tracks_insertions_and_preserves_block_navigation() {
        let changes = TextChanges {
            lines: (1..=100)
                .map(|n| Line {
                    old: (n > 1).then(|| (n - 1, String::new())),
                    new: Some((n, String::new())),
                    kind: match n {
                        1 => Kind::Add,
                        90 => Kind::Replace,
                        _ => Kind::Equal,
                    },
                })
                .collect(),
            added: 2,
            removed: 1,
            inline: Default::default(),
        };
        let mut view = TextView::default();
        view.update_rows(&changes, true);
        let left = view.reveal_line(&changes, Column::Left, 40).unwrap();
        let right = view.reveal_line(&changes, Column::Right, 40).unwrap();
        let rows = view.rows.as_ref().unwrap();
        assert_eq!(rows.indices[left], 40);
        assert_eq!(rows.indices[right], 39);
        view.navigation.update(0., Some(left));
        let (prev, next) = view.navigation.targets(&rows.blocks);
        assert_eq!(rows.indices[prev.unwrap()], 0);
        assert_eq!(rows.indices[next.unwrap()], 89);
    }

    #[test]
    fn navigation_keeps_the_target_when_scroll_clamps_at_the_bottom() {
        let changes = [3, 20, 23];
        let mut navigation = TextDiffNavigation::default();
        assert_eq!(navigation.targets(&[]), (None, None));
        assert_eq!(navigation.targets(&changes), (None, Some(3)));

        navigation.update(3.0 * TEXT_ROW_HEIGHT, Some(3));
        assert_eq!(navigation.targets(&changes), (None, Some(20)));
        let bottom = 18.0 * TEXT_ROW_HEIGHT;
        navigation.update(bottom, Some(20));
        assert_eq!(navigation.targets(&changes), (Some(3), Some(23)));
        navigation.update(bottom, Some(23));
        assert_eq!(navigation.targets(&changes), (Some(20), None));
        navigation.update(bottom, Some(20));
        assert_eq!(navigation.targets(&changes), (Some(3), Some(23)));

        navigation.update(6.0 * TEXT_ROW_HEIGHT, None);
        assert_eq!(navigation.targets(&changes), (Some(3), Some(20)));
    }
}
