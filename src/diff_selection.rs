use crate::builtin_diff::{Column, Side};
use crate::diff::{TextChanges, TextDocument};
use crate::git::Version;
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

pub(super) struct Contents<'a> {
    pub sides: &'a [Side<&'a TextDocument>; 2],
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
            Some((row + 1, self.sides[side.index()].ready()?.lines.get(row)?))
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
    pub selection: Option<Selection>,
    pub dragging: bool,
    pub find: Find,
    find_new: bool,
    chat_target: Option<crate::chat_draft::Target>,
    chat_pending: Option<std::sync::mpsc::Receiver<bool>>,
    chat_message: Option<&'static str>,
}
impl Interaction {
    pub fn toolbar(&mut self, ui: &mut egui::Ui, contents: &Contents<'_>) -> Option<usize> {
        let mut search_jump = None;
        if let Some(column) = self.find.side {
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.find.query)
                        .hint_text("查找文本")
                        .desired_width(150.),
                );
                if self.find.focus {
                    field.request_focus();
                    self.find.focus = false;
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let previous = ui.small_button("上一项").clicked();
                let next = ui.small_button("下一项").clicked() || enter;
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
                if ui.small_button("关闭").clicked()
                    || (field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)))
                {
                    self.find.side = None;
                }
            });
        }
        if let Some(done) = self.chat_pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.chat_pending = None;
            self.chat_message = Some(if done {
                "已粘贴到当前 ChatGPT 草稿"
            } else {
                "无法定位 ChatGPT 输入框。请打开目标对话后重试。"
            });
        }
        if let Some(message) = self.chat_message {
            ui.horizontal(|ui| {
                ui.label(message);
                if ui.small_button("关闭").clicked() {
                    self.chat_message = None;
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
                self.chat_message = None;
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
        if response.secondary_clicked() {
            self.chat_target = crate::chat_draft::current();
        }
        let selected = self
            .selection
            .filter(|s| s.side == column && s.start != s.end);
        if response.has_focus()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
            && let Some(sel) = selected
        {
            ui.ctx().copy_text(contents.selected(sel));
        }
        response.context_menu(|ui| {
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("复制"))
                .clicked()
                && let Some(sel) = selected
            {
                ui.ctx().copy_text(contents.selected(sel));
                ui.close_menu();
            }
            if let Some(target) = self.chat_target
                && let Some(pair) = location
                && ui
                    .add_enabled(
                        self.chat_pending.is_none(),
                        egui::Button::new("询问 ChatGPT"),
                    )
                    .clicked()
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
                let draft = chat_excerpt(path, version, first, last, &text);
                self.chat_message = None;
                self.chat_pending = Some(target.paste(draft, ui.ctx().clone()));
                ui.close_menu();
            }
            if ui.button("复制全部").clicked() {
                if let Some(doc) = contents.sides[column.index()].ready() {
                    ui.ctx().copy_text(doc.text.clone());
                }
                ui.close_menu();
            }
            if ui.button("搜索").clicked() {
                self.find.side = Some(column);
                self.find.query = selected
                    .map(|sel| contents.selected(sel))
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                self.find.focus = true;
                self.find_new = true;
                ui.close_menu();
            }
        });
        response.on_hover_text("拖选文本，双击查看完整行");
        open_line
    }
}

fn chat_excerpt(path: &str, version: &Version, first: usize, last: usize, text: &str) -> String {
    let mut header = format!("{path}:{first}");
    if first != last {
        header.push_str(&format!("-{last}"));
    }
    if let Some(label) = crate::chat_draft::version_label(version) {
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
    fn chat_excerpt_labels_only_non_worktree_sources() {
        for version in [Version::Worktree, Version::ConflictWorktree] {
            assert_eq!(
                chat_excerpt("src/A.cs", &version, 4, 4, "void F();"),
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
                chat_excerpt("a.md", &version, 4, 8, "```"),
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
            sides: &sides,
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
