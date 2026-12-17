use crate::builtin_diff::{Column, Side};
use crate::diff::{TextChanges, TextDocument};
use crate::git::Version;
use crate::{layout::Pane, shortcuts};
use eframe::egui::{self, Rect, Sense, pos2};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Point {
    pub row: usize,
    pub character: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pub side: Column,
    pub start: Point,
    pub end: Point,
}

impl Selection {
    pub fn ordered(self) -> (Point, Point) {
        (self.start.min(self.end), self.start.max(self.end))
    }
    pub fn range(self, side: Column, row: usize, length: usize) -> Option<Range<usize>> {
        let (a, b) = self.ordered();
        if side != self.side || row < a.row || row > b.row || a == b {
            return None;
        }
        let start = if row == a.row {
            a.character.min(length)
        } else {
            0
        };
        let end = if row == b.row {
            b.character.min(length)
        } else {
            length
        };
        Some(start..end)
    }
}

pub(super) enum Source<'a> {
    Diff(&'a [Side<&'a TextDocument>; 2]),
    Blame(&'a [String]),
}

pub(super) struct Contents<'a> {
    pub source: Source<'a>,
    pub aligned: Option<(&'a TextChanges, &'a [usize])>,
    pub count: usize,
}

impl Contents<'_> {
    pub fn line(&self, side: Column, row: usize) -> Option<(usize, &str)> {
        if let Some((changes, indices)) = self.aligned {
            let line = changes.lines.get(*indices.get(row)?)?;
            let (number, text) = match side {
                Column::Left => line.old.as_ref(),
                Column::Right => line.new.as_ref(),
            }?;
            Some((*number, text))
        } else {
            let lines = match self.source {
                Source::Diff(sides) => &sides[side.index()].ready()?.lines[..],
                Source::Blame(lines) => lines,
            };
            Some((row + 1, lines.get(row)?))
        }
    }
    pub fn selected(&self, selection: Selection) -> String {
        let (a, b) = selection.ordered();
        (a.row..=b.row)
            .filter_map(|row| {
                let (_, text) = self.line(selection.side, row)?;
                let range = selection.range(selection.side, row, text.chars().count())?;
                Some(
                    text.chars()
                        .skip(range.start)
                        .take(range.len())
                        .collect::<String>(),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn find(
        &self,
        side: Column,
        query: &str,
        previous: Option<Selection>,
        backwards: bool,
    ) -> Option<Selection> {
        if query.is_empty() {
            return None;
        }
        let anchor = previous.map(|s| {
            if backwards {
                s.ordered().0
            } else {
                s.ordered().1
            }
        });
        let mut wrap = None;
        for i in 0..self.count {
            let row = if backwards { self.count - 1 - i } else { i };
            let Some((_, line)) = self.line(side, row) else {
                continue;
            };
            let make = |byte: usize| {
                let character = line[..byte].chars().count();
                Selection {
                    side,
                    start: Point { row, character },
                    end: Point {
                        row,
                        character: character + query.chars().count(),
                    },
                }
            };
            if wrap.is_none() {
                wrap = (if backwards {
                    line.rfind(query)
                } else {
                    line.find(query)
                })
                .map(make);
            }
            if let Some(a) = anchor {
                if (backwards && row > a.row) || (!backwards && row < a.row) {
                    continue;
                }
                if row == a.row {
                    let split = line
                        .char_indices()
                        .nth(a.character)
                        .map_or(line.len(), |(i, _)| i);
                    let hit = if backwards {
                        line[..split].rfind(query)
                    } else {
                        line[split..].find(query).map(|i| i + split)
                    };
                    if let Some(i) = hit {
                        return Some(make(i));
                    }
                    continue;
                }
            }
            if let Some(i) = if backwards {
                line.rfind(query)
            } else {
                line.find(query)
            } {
                return Some(make(i));
            }
        }
        wrap
    }
}

#[derive(Default)]
pub(super) struct Find {
    pub side: Option<Column>,
    pub query: String,
    pub focus: bool,
    pub missing: bool,
}

#[derive(Default)]
pub(super) struct Interaction {
    goto: Option<LinePrompt>,
    pub selection: Option<Selection>,
    pub dragging: bool,
    pub find: Find,
    find_new: bool,
}

struct LinePrompt {
    column: Column,
    input: String,
    invalid: bool,
}

impl Interaction {
    pub fn go_to_line(
        &mut self,
        ui: &mut egui::Ui,
        lengths: [usize; 2],
    ) -> Option<(Column, usize)> {
        let open = shortcuts::go_to(ui);
        if open {
            shortcuts::activate(ui, Pane::Diff);
            self.find.side = None;
            let column = self
                .selection
                .map(|s| s.side)
                .filter(|side| lengths[side.index()] > 0)
                .unwrap_or(if lengths[1] > 0 {
                    Column::Right
                } else {
                    Column::Left
                });
            self.goto = Some(LinePrompt {
                column,
                input: String::new(),
                invalid: false,
            });
        }
        let prompt = self.goto.as_mut()?;
        if shortcuts::escape(ui, Pane::Diff) {
            self.goto = None;
            return None;
        }
        let mut result = None;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label("转到行");
            let switch = !lengths.contains(&0)
                && (ui
                    .selectable_value(&mut prompt.column, Column::Left, "左侧")
                    .clicked()
                    | ui.selectable_value(&mut prompt.column, Column::Right, "右侧")
                        .clicked());
            let max = lengths[prompt.column.index()];
            let field = ui.add(
                egui::TextEdit::singleline(&mut prompt.input)
                    .desired_width(80.)
                    .hint_text(format!("1–{max}")),
            );
            if open || switch {
                field.request_focus();
            }
            if field.changed() {
                prompt.invalid = false;
            }
            if ui.small_button("跳转").clicked()
                || (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                if let Ok(n) = prompt.input.trim().parse::<usize>()
                    && (1..=max).contains(&n)
                {
                    result = Some((prompt.column, n));
                } else {
                    prompt.invalid = true;
                    field.request_focus();
                }
            }
            close = ui.small_button("取消").clicked();
            if prompt.invalid {
                ui.colored_label(
                    crate::theme::palette(ui.ctx()).warning,
                    format!("请输入 1–{max} 的行号"),
                );
            }
        });
        if close || result.is_some() {
            self.goto = None;
        }
        result
    }

    pub fn select_line(&mut self, side: Column, row: usize, text: &str) {
        self.selection = Some(Selection {
            side,
            start: Point { row, character: 0 },
            end: Point {
                row,
                character: text.chars().count(),
            },
        });
        self.dragging = false;
    }
    pub fn open_find(&mut self, contents: &Contents<'_>, column: Column) {
        self.goto = None;
        self.find.side = Some(column);
        if let Some(sel) = self
            .selection
            .filter(|s| s.side == column && s.start != s.end)
        {
            self.find.query = contents
                .selected(sel)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
        }
        self.find.focus = true;
        self.find_new = true;
    }

    pub fn toolbar(&mut self, ui: &mut egui::Ui, contents: &Contents<'_>) -> Option<usize> {
        let mut search_jump = None;
        let column = self
            .selection
            .map(|s| s.side)
            .or(self.find.side)
            .unwrap_or_else(|| match contents.source {
                Source::Diff(sides) if sides[1].ready().is_some_and(|d| !d.lines.is_empty()) => {
                    Column::Right
                }
                _ => Column::Left,
            });
        if shortcuts::find(ui, Pane::Diff) {
            self.open_find(contents, column);
        }
        if !shortcuts::editing(ui)
            && shortcuts::key(ui, Pane::Diff, egui::Modifiers::COMMAND, egui::Key::A)
        {
            let mut rows = (0..contents.count)
                .filter_map(|row| contents.line(column, row).map(|(_, text)| (row, text)));
            if let Some(first) = rows.next() {
                let (row, text) = rows.next_back().unwrap_or(first);
                self.selection = Some(Selection {
                    side: column,
                    start: Point {
                        row: first.0,
                        character: 0,
                    },
                    end: Point {
                        row,
                        character: text.chars().count(),
                    },
                });
            }
        }
        if shortcuts::copy(ui, Pane::Diff)
            && let Some(sel) = self.selection.filter(|s| s.start != s.end)
        {
            ui.ctx().copy_text(contents.selected(sel));
        }
        if self.find.side.is_some() && shortcuts::escape(ui, Pane::Diff) {
            self.find.side = None;
        }
        if let Some(column) = self.find.side {
            ui.horizontal(|ui| {
                let mut editor = egui::TextEdit::singleline(&mut self.find.query)
                    .hint_text("查找文本")
                    .desired_width(150.)
                    .show(ui);
                let field = editor.response;
                if self.find.focus {
                    field.request_focus();
                    let range = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        editor.galley.end().ccursor,
                    );
                    editor.state.cursor.set_char_range(Some(range));
                    editor.state.store(ui.ctx(), field.id);
                    self.find.focus = false;
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let reverse = enter && ui.input(|i| i.modifiers.shift);
                let previous = ui.small_button("上一项").clicked()
                    || reverse
                    || shortcuts::key(ui, Pane::Diff, egui::Modifiers::SHIFT, egui::Key::F3);
                let next = ui.small_button("下一项").clicked()
                    || enter
                    || shortcuts::key(ui, Pane::Diff, egui::Modifiers::NONE, egui::Key::F3);
                if field.changed() || next || previous || self.find_new {
                    let anchor = if field.changed() || self.find_new {
                        None
                    } else {
                        self.selection.filter(|s| s.side == column)
                    };
                    self.find_new = false;
                    self.selection = contents.find(column, &self.find.query, anchor, previous);
                    self.find.missing = !self.find.query.is_empty() && self.selection.is_none();
                    search_jump = self.selection.map(|s| s.start.row);
                    if enter {
                        field.request_focus();
                    }
                }
                if self.find.missing {
                    ui.label("未找到");
                }
                if ui.small_button("关闭").clicked() {
                    self.find.side = None;
                }
            });
        }
        search_jump
    }
    #[allow(clippy::too_many_arguments)]
    pub fn row(
        &mut self,
        ui: &mut egui::Ui,
        contents: &Contents<'_>,
        location: Option<&crate::git::Compare>,
        column: Column,
        index: usize,
        entry: (usize, &str),
        bounds: Rect,
        viewport: Rect,
        origin: egui::Pos2,
        galley: &egui::Galley,
    ) -> bool {
        let text_left = bounds.left() + crate::ui_text::TEXT_INSET;
        let mut open_line = false;
        let response = ui
            .interact(
                bounds,
                ui.id().with(("diff-text", index, column.index())),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::Text);
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if let Some(pos) = pointer {
            let char_at = |p: egui::Pos2| Point {
                row: index,
                character: galley
                    .cursor_from_pos(egui::vec2(p.x - origin.x, 0.))
                    .ccursor
                    .index,
            };
            if response.contains_pointer() && ui.input(|i| i.pointer.primary_pressed()) {
                self.selection = Some(Selection {
                    side: column,
                    start: char_at(pos),
                    end: char_at(pos),
                });
                self.dragging = true;
                response.request_focus();
            }
            let pos = pos2(
                pos.x.clamp(text_left.min(bounds.right()), bounds.right()),
                pos.y.clamp(
                    viewport.top(),
                    (viewport.bottom() - 0.01).max(viewport.top()),
                ),
            );
            if self.dragging
                && pos.y >= bounds.top()
                && pos.y < bounds.bottom()
                && let Some(selection) = &mut self.selection
                && selection.side == column
            {
                selection.end = char_at(pos);
            }
        }
        let blame = matches!(contents.source, Source::Blame(_));
        if blame
            && (response.clicked()
                || (response.secondary_clicked()
                    && !self.selection.is_some_and(|s| {
                        let (a, b) = s.ordered();
                        a != b && (a.row..=b.row).contains(&index)
                    })))
        {
            self.select_line(column, index, entry.1);
        }
        if let Some(range) = self
            .selection
            .and_then(|s| s.range(column, index, galley.end().ccursor.index))
            && !range.is_empty()
        {
            let x = |i| origin.x + galley.pos_from_ccursor(egui::text::CCursor::new(i)).left();
            let rect = Rect::from_min_max(
                pos2(x(range.start), bounds.top()),
                pos2(x(range.end), bounds.bottom()),
            );
            ui.painter()
                .with_clip_rect(
                    Rect::from_min_max(pos2(text_left, bounds.top()), bounds.max)
                        .intersect(ui.clip_rect()),
                )
                .rect_filled(
                    rect,
                    0.,
                    ui.visuals().selection.bg_fill.gamma_multiply(0.55),
                );
        }
        if response.double_clicked()
            || (response.clicked() && pointer.is_some_and(|p| p.x < text_left))
        {
            open_line = true;
        }
        let selected = self
            .selection
            .filter(|s| s.side == column && s.start != s.end);
        response.context_menu(|ui| {
            if blame && ui.button("复制整行").clicked() {
                ui.ctx().copy_text(entry.1.to_owned());
                ui.close_menu();
            }
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("复制"))
                .clicked()
                && let Some(sel) = selected
            {
                ui.ctx().copy_text(contents.selected(sel));
                ui.close_menu();
            }
            if let Some(pair) = location
                && ui.button("复制行号和内容").clicked()
            {
                let (first, last, text) = if let Some(sel) = selected {
                    let (a, b) = sel.ordered();
                    (
                        contents.line(column, a.row).map_or(entry.0, |l| l.0),
                        contents.line(column, b.row).map_or(entry.0, |l| l.0),
                        contents.selected(sel),
                    )
                } else {
                    (entry.0, entry.0, entry.1.to_owned())
                };
                let (path, version) = match column {
                    Column::Left => (&pair.left_path, &pair.left),
                    Column::Right => (&pair.right_path, &pair.right),
                };
                ui.ctx()
                    .copy_text(line_excerpt(path, version, first, last, &text));
                ui.close_menu();
            }
            if ui.button("复制全部").clicked() {
                match contents.source {
                    Source::Diff(sides) => {
                        if let Some(doc) = sides[column.index()].ready() {
                            ui.ctx().copy_text(doc.text.clone());
                        }
                    }
                    Source::Blame(lines) => ui.ctx().copy_text(lines.join("\n")),
                }
                ui.close_menu();
            }
            if ui.button("搜索").clicked() {
                self.open_find(contents, column);
                ui.close_menu();
            }
        });
        if !blame {
            response.on_hover_text("拖选文本，双击查看完整行");
        }
        open_line
    }
}

fn line_excerpt(path: &str, version: &Version, first: usize, last: usize, text: &str) -> String {
    let mut header = format!("{path}:{first}");
    if first != last {
        header.push_str(&format!("-{last}"));
    }
    if let Some(label) = version.context_label() {
        header.push_str(&format!("\n版本：{label}"));
    }
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let language = match extension.as_str() {
        "cs" => "csharp",
        "rs" => "rust",
        "py" => "python",
        "js" => "javascript",
        "ts" => "typescript",
        "md" => "markdown",
        ext if ext.bytes().all(|b| b.is_ascii_alphanumeric()) => ext,
        _ => "",
    };
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{header}\n\n{fence}{language}\n{text}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_and_blame_share_find_navigation_select_all_and_copy() {
        use egui::{Event, Key, Modifiers};
        let doc = TextDocument::parse("one 猫\ntwo 猫\n".as_bytes()).unwrap();
        let sides = [Side::Absent, Side::Ready(&doc)];
        for source in [Source::Diff(&sides), Source::Blame(&doc.lines)] {
            let contents = Contents {
                source,
                aligned: None,
                count: 2,
            };
            let mut interaction = Interaction::default();
            let ctx = egui::Context::default();
            let mut frame = |events| {
                let mut jump = None;
                let output = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            jump = interaction.toolbar(ui, &contents);
                        });
                    },
                );
                (jump, output.platform_output.commands)
            };
            let press = |key, modifiers| {
                [true, false]
                    .into_iter()
                    .map(|pressed| Event::Key {
                        key,
                        physical_key: None,
                        modifiers,
                        pressed,
                        repeat: false,
                    })
                    .collect()
            };
            frame(press(Key::F, Modifiers::COMMAND));
            assert_eq!(frame(vec![Event::Text("猫".into())]).0, Some(0));
            assert_eq!(frame(press(Key::F3, Modifiers::NONE)).0, Some(1));
            assert_eq!(frame(press(Key::F3, Modifiers::SHIFT)).0, Some(0));
            frame(press(Key::Escape, Modifiers::NONE));
            frame(vec![]);
            frame(press(Key::A, Modifiers::COMMAND));
            assert!(
                frame(vec![Event::Copy])
                    .1
                    .iter()
                    .any(|c| matches!(c,egui::OutputCommand::CopyText(s) if s=="one 猫\ntwo 猫"))
            );
        }
    }

    #[test]
    fn line_excerpt_labels_only_non_worktree_sources() {
        for version in [Version::Worktree, Version::ConflictWorktree] {
            assert_eq!(
                line_excerpt("src/A.cs", &version, 4, 4, "void F();"),
                "src/A.cs:4\n\n```csharp\nvoid F();\n```"
            );
        }
        for (version, label) in [
            (Version::Index, "暂存区"),
            (Version::ConflictOurs, "索引第 2 阶段"),
            (Version::Head("abc".into()), "HEAD (abc)"),
            (Version::Commit("abc".into()), "abc"),
        ] {
            assert_eq!(
                line_excerpt("a.md", &version, 4, 8, "```"),
                format!("a.md:4-8\n版本：{label}\n\n````markdown\n```\n````")
            );
        }
    }

    #[test]
    fn selection_and_find_use_visible_rows_and_unicode_characters() {
        use crate::diff::{Kind, Line};
        let doc = TextDocument::parse("first\n猫 old 猫\nhidden\nlast猫\n".as_bytes()).unwrap();
        let changes = TextChanges {
            lines: doc
                .lines
                .iter()
                .enumerate()
                .map(|(i, text)| Line {
                    kind: Kind::Remove,
                    old: Some((i + 1, text.clone())),
                    new: None,
                })
                .collect(),
            added: 0,
            removed: 4,
            inline: Default::default(),
        };
        let sides = [Side::Ready(&doc), Side::Absent];
        let content = Contents {
            source: Source::Diff(&sides),
            aligned: Some((&changes, &[1, 3])),
            count: 2,
        };
        let selected = Selection {
            side: Column::Left,
            start: Point {
                row: 1,
                character: 4,
            },
            end: Point {
                row: 0,
                character: 2,
            },
        };
        assert_eq!(content.selected(selected), "old 猫\nlast");
        assert_eq!(content.line(Column::Left, 1).unwrap().0, 4);
        assert!(content.find(Column::Right, "猫", None, false).is_none());
        let hit = content.find(Column::Left, "猫", None, false).unwrap();
        let second = content.find(Column::Left, "猫", Some(hit), false).unwrap();
        assert_eq!(second.start.character, 6);
        let last = content.find(Column::Left, "猫", Some(hit), true).unwrap();
        assert_eq!(last.start.row, 1);
        assert_eq!(
            content
                .find(Column::Left, "猫", Some(last), false)
                .unwrap()
                .start
                .row,
            0
        );
    }
}
