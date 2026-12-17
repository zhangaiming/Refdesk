use crate::{
    app::Desk,
    builtin_diff::Column,
    diff_selection::{Contents, Interaction, Source},
    git::{Blame, Version},
    theme, ui_dialogs,
};
use eframe::egui::{self, RichText, Sense, Vec2};

pub(crate) struct BlameWindow {
    pub request: u64,
    pub result: Option<Result<Blame, String>>,
    title: String,
    selected: Option<usize>,
    interaction: Interaction,
    raise: bool,
}

impl BlameWindow {
    pub fn new(request: u64, path: &str, version: &Version) -> Self {
        Self {
            request,
            result: None,
            selected: None,
            interaction: Interaction::default(),
            raise: true,
            title: format!("逐行追溯 · {path} · {}", version.title()),
        }
    }

    fn rows(&mut self, ui: &mut egui::Ui) -> Option<(String, String)> {
        let colors = theme::palette(ui.ctx());
        let data = match self.result.as_ref() {
            None => {
                ui.spinner();
                ui.label("正在读取逐行记录…");
                return None;
            }
            Some(Err(error)) => {
                ui.colored_label(colors.removed.foreground, error);
                return None;
            }
            Some(Ok(data)) if data.lines.is_empty() => {
                ui.label("空文件");
                return None;
            }
            Some(Ok(data)) => data,
        };
        let contents = Contents {
            source: Source::Blame(&data.lines),
            aligned: None,
            count: data.lines.len(),
        };
        ui.horizontal(|ui| {
            ui.strong(format!("{} 行", data.lines.len()));
            if ui.small_button("搜索 (Ctrl+F)").clicked() {
                self.interaction.open_find(&contents, Column::Left);
            }
            ui.weak("点击版本查看提交详情");
            if let Some(index) = self.selected {
                ui.separator();
                ui.add(egui::Label::new(&data.commits[index].summary).truncate());
            }
        });
        let line_jump = self.interaction.go_to_line(ui, [data.lines.len(), 0]);
        let mut jump = self.interaction.toolbar(ui, &contents);
        if let Some((side, number)) = line_jump {
            let index = number - 1;
            self.interaction
                .select_line(side, index, &data.lines[index]);
            jump = Some(index);
        }
        let mut target = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.spacing_mut().interact_size.y = 22.0;
        let mut scroll = egui::ScrollArea::both()
            .id_salt(self.request)
            .drag_to_scroll(false)
            .auto_shrink([false, false]);
        if let Some(index) = jump {
            scroll = scroll.vertical_scroll_offset(
                ((index + 1) as f32 * 22.0 - ui.available_height() * 0.4).max(0.0),
            );
        }
        scroll.show_rows(ui, 22.0, data.lines.len() + 1, |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for row in range {
                let index = row.checked_sub(1);
                let owner = index.and_then(|i| data.owners[i]);
                let commit = owner.map(|i| &data.commits[i]);
                let rect = egui::Rect::from_min_size(
                    ui.cursor().min,
                    Vec2::new(ui.available_width(), 22.0),
                );
                let selected = (owner.is_some() && owner == self.selected)
                    || self.interaction.selection.is_some_and(|s| {
                        index == Some(s.start.row)
                            && s.start.row == s.end.row
                            && s.start.character == 0
                            && s.end.character == data.lines[s.start.row].chars().count()
                    });
                if row == 0 || selected || ui.rect_contains_pointer(rect) {
                    ui.painter().rect_filled(
                        rect,
                        0.0,
                        if row == 0 {
                            colors.chrome
                        } else if selected {
                            colors.selection
                        } else {
                            colors.hover
                        },
                    );
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let cell = |ui: &mut egui::Ui, width: f32, text: &str| {
                        ui.add_sized(
                            [width, 22.0],
                            egui::Label::new(RichText::new(text).color(colors.muted)).truncate(),
                        )
                    };
                    let Some(i) = index else {
                        for (w, t) in [
                            (84.0, "版本"),
                            (126.0, "作者"),
                            (94.0, "日期"),
                            (54.0, "行号"),
                        ] {
                            cell(ui, w, t);
                        }
                        ui.strong("内容");
                        return;
                    };
                    if let Some(c) = commit {
                        let link = ui
                            .add_sized(
                                [84.0, 22.0],
                                egui::Label::new(
                                    RichText::new(&c.id[..8])
                                        .monospace()
                                        .color(colors.accent)
                                        .underline(),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("{}\n{}\n{}", c.id, c.summary, c.path));
                        if link.clicked() {
                            self.selected = owner;
                            target = Some((c.path.clone(), c.id.clone()));
                        }
                    } else {
                        cell(ui, 84.0, "未提交");
                    }
                    cell(ui, 126.0, commit.map_or("", |c| &c.author))
                        .on_hover_text(commit.map_or("", |c| &c.author));
                    cell(ui, 94.0, commit.map_or("", |c| &c.date));
                    let number = cell(ui, 54.0, &row.to_string());
                    let spans = data
                        .syntax
                        .as_ref()
                        .map_or(&[][..], |syntax| syntax.line(i + 1));
                    let job = crate::ui_text::code_layout(
                        &data.lines[i],
                        &colors,
                        spans,
                        &[],
                        egui::Color32::TRANSPARENT,
                    );
                    let galley = ui.fonts(|fonts| fonts.layout_job(job));
                    let (area, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width().max(galley.size().x), 22.0),
                        Sense::hover(),
                    );
                    let origin = egui::pos2(area.left(), area.center().y - galley.size().y * 0.5);
                    ui.painter().galley(origin, galley.clone(), colors.text);
                    let bounds = egui::Rect::from_min_max(
                        egui::pos2(number.rect.left(), area.top()),
                        area.max,
                    );
                    self.interaction.row(
                        ui,
                        &contents,
                        None,
                        Column::Left,
                        i,
                        (row, &data.lines[i]),
                        bounds,
                        ui.clip_rect(),
                        origin,
                        &galley,
                    );
                    if jump == Some(i)
                        && let Some(selection) = self.interaction.selection
                    {
                        let x = galley
                            .pos_from_ccursor(egui::text::CCursor::new(selection.start.character))
                            .left();
                        ui.scroll_to_rect(
                            egui::Rect::from_min_size(
                                origin + egui::vec2(x, 0.),
                                Vec2::new(40., 18.),
                            ),
                            None,
                        );
                    }
                });
            }
        });
        if !ui.input(|i| i.pointer.primary_down()) {
            self.interaction.dragging = false;
        }
        target
    }
}

impl Desk {
    pub(crate) fn blame_window(&mut self, ctx: &egui::Context) {
        let Some(view) = &mut self.browser.blame else {
            return;
        };
        let title = view.title.clone();
        let size = egui::vec2(970.0, 580.0);
        let min = egui::vec2(450.0, 240.0);
        let builder = egui::ViewportBuilder::default()
            .with_title(&title)
            .with_inner_size(size)
            .with_min_inner_size(min)
            .with_resizable(true);
        let raise = std::mem::take(&mut view.raise);
        let (close, target) = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("file-blame"),
            builder,
            |child, class| {
                if class == egui::ViewportClass::Embedded {
                    let window = ui_dialogs::dialog_window(child, &title)
                        .id(egui::Id::new("file-blame"))
                        .default_size(size)
                        .min_size(min)
                        .resizable(true);
                    let mut target = None;
                    let close =
                        ui_dialogs::show_dialog(window, child, &title, self.focused, |ui| {
                            if raise {
                                child.move_to_top(ui.layer_id());
                            }
                            target = view.rows(ui);
                        });
                    return (close, target);
                }
                if raise {
                    child.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    child.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                let close = child.input(|input| input.viewport().close_requested());
                let target = egui::CentralPanel::default()
                    .show(child, |ui| view.rows(ui))
                    .inner;
                (close, target)
            },
        );
        if close {
            self.browser.blame = None;
        }
        if let Some((path, id)) = target {
            self.show_path_log_at(ctx, path, false, Some(id), true);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.move_to_top(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("path-log"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_g_in_blame_selects_the_requested_line() {
        use egui::{Event, Key, Modifiers};
        let dir = tempfile::tempdir().unwrap();
        for theme in theme::Theme::load(dir.path()) {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            let mut view = BlameWindow::new(1, "test.txt", &Version::Worktree);
            view.result = Some(Ok(Blame {
                lines: (1..=100).map(|n| format!("source {n}")).collect(),
                syntax: None,
                owners: vec![None; 100],
                commits: vec![],
            }));
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(850., 300.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            view.rows(ui);
                        });
                    },
                )
            };
            let key = |key, modifiers| Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            frame(vec![]);
            frame(vec![key(Key::G, Modifiers::COMMAND)]);
            frame(vec![Event::Text("101".into())]);
            let invalid = frame(vec![key(Key::Enter, Modifiers::NONE)]);
            assert!(invalid.shapes.iter().any(
                |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text.contains("请输入"))
            ));
            let canceled = frame(vec![key(Key::Escape, Modifiers::NONE)]);
            assert!(
                !canceled.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="转到行")
                )
            );
            frame(vec![key(Key::G, Modifiers::COMMAND)]);
            frame(vec![Event::Text("100".into())]);
            frame(vec![key(Key::Enter, Modifiers::NONE)]);
            let output = frame(vec![Event::Copy]);
            assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="source 100" && s.clip_rect.contains(t.pos))));
            assert!(
                output
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c,egui::OutputCommand::CopyText(text) if text=="source 100"))
            );
        }
    }

    #[test]
    fn blame_search_and_copy_use_only_source_text() {
        use egui::{Event, Modifiers, PointerButton};
        let dir = tempfile::tempdir().unwrap();
        for theme in theme::Theme::load(dir.path()) {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            let mut view = BlameWindow::new(1, "test.txt", &Version::Worktree);
            view.result = Some(Ok(Blame {
                lines: vec!["first 猫".into(), "second 猫".into()],
                syntax: None,
                owners: vec![None; 2],
                commits: vec![],
            }));
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            view.rows(ui);
                        });
                    },
                )
            };
            let position = |output: &egui::FullOutput, text: &str, offset: usize| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        (t.galley.job.text == text).then(|| {
                            t.pos
                                + t.galley
                                    .pos_from_ccursor(egui::text::CCursor::new(offset))
                                    .center()
                                    .to_vec2()
                        })
                    })
                    .unwrap_or_else(|| panic!("missing {text}"))
            };
            let copy =
                |output: egui::FullOutput, expected: &str| {
                    assert!(
                        output.platform_output.commands.iter().any(
                            |cmd| matches!(cmd,egui::OutputCommand::CopyText(s) if s==expected)
                        ),
                        "expected {expected}"
                    );
                };
            let pointer = |pos, button, pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(vec![]);
            let output = frame(vec![]);
            let start = position(&output, "first 猫", 2);
            let end = position(&output, "second 猫", 3);
            frame(vec![Event::PointerMoved(start)]);
            frame(vec![pointer(start, PointerButton::Primary, true)]);
            frame(vec![pointer(start, PointerButton::Primary, false)]);
            copy(frame(vec![Event::Copy]), "first 猫");
            frame(vec![pointer(start, PointerButton::Primary, true)]);
            frame(vec![Event::PointerMoved(end)]);
            frame(vec![pointer(end, PointerButton::Primary, false)]);
            copy(frame(vec![Event::Copy]), "rst 猫\nsec");
            frame(vec![pointer(end, PointerButton::Secondary, true)]);
            frame(vec![pointer(end, PointerButton::Secondary, false)]);
            frame(vec![]);
            let menu = frame(vec![]);
            position(&menu, "搜索", 1);
            position(&menu, "复制整行", 1);
            let item = position(&menu, "复制", 1);
            frame(vec![Event::PointerMoved(item)]);
            frame(vec![pointer(item, PointerButton::Primary, true)]);
            copy(
                frame(vec![pointer(item, PointerButton::Primary, false)]),
                "rst 猫\nsec",
            );
            frame(vec![]);
            frame(vec![Event::Key {
                key: egui::Key::F,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]);
            position(&frame(vec![]), "rst 猫", 1);
            frame(vec![Event::Text("猫".into())]);
            frame(vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(view.interaction.find.query, "猫");
            assert_eq!(view.interaction.selection.unwrap().start.row, 1);
        }
    }
    #[test]
    fn blame_colors_follow_theme_and_windows_line_numbers() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        assert!(
            crate::git::fixture_command(root)
                .arg("init")
                .output()?
                .status
                .success()
        );
        let source = "/* start\r\ncontinued */\r\n\tlet x = 42;\r\n";
        for path in ["sample.rs", "sample.txt"] {
            std::fs::write(root.join(path), source)?;
            let mut view = BlameWindow::new(1, path, &Version::Worktree);
            view.result = Some(Ok(crate::git::blame(root, path, &Version::Worktree, None)?));
            for theme in theme::Theme::load(root) {
                let ctx = egui::Context::default();
                theme.apply(&ctx);
                let colors = theme::palette(&ctx);
                let output = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        view.rows(ui);
                    });
                });
                for (line, offset, color) in [
                    ("continued */", 0, colors.muted),
                    ("    let x = 42;", 4, colors.accent),
                ] {
                    let expected = if path.ends_with(".rs") {
                        color
                    } else {
                        colors.text
                    };
                    let actual = output.shapes.iter().find_map(|shape| {
                        let egui::Shape::Text(t) = &shape.shape else {
                            return None;
                        };
                        let job = &t.galley.job;
                        if job.text != line {
                            return None;
                        }
                        job.sections
                            .iter()
                            .find(|s| s.byte_range.contains(&offset))
                            .map(|s| s.format.color)
                    });
                    assert_eq!(actual, Some(expected), "{path} {line}");
                }
            }
        }
        Ok(())
    }
}
