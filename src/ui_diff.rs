use crate::app::Desk;
use crate::builtin_diff::{self, Column, Issue, Side};
use crate::git::Version;
use crate::theme;
use crate::ui::{paint, small_button};
use eframe::egui::{self, FontId, Rect, RichText, Sense, Stroke, Vec2, pos2};

impl Desk {
    pub(crate) fn diff_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let colors = theme::palette(ctx);
        let path = self.file.as_ref().map(|file| file.path.as_str());
        let tool = path
            .and_then(|path| self.settings.matching_tool(path))
            .cloned();
        let format = self.comparison.as_ref().map(builtin_diff::registered);
        let tool_label = tool.as_ref().map(|tool| {
            format
                .and_then(|format| format.external_label)
                .map_or_else(|| format!("{} ↗", tool.name), str::to_owned)
        });
        let header = Header {
            path,
            workbench: true,
            external: tool_label
                .as_deref()
                .zip(tool.as_ref().map(|tool| tool.command.as_str())),
            invoke: false,
            #[cfg(windows)]
            conflict: self
                .file
                .as_ref()
                .is_some_and(|file| file.code == 'U' && !file.is_gitlink()),
            #[cfg(windows)]
            open: false,
        };
        let was_changes_only = self.settings.changes_only;
        let (toggle_raw, header) =
            if let (Some(pair), Some(session)) = (&self.comparison, &mut self.diff) {
                let raw_button = format.filter(|format| format.raw_comparison).map(|_| {
                    if self.force_text {
                        "单元格对比"
                    } else {
                        "比较原始文件"
                    }
                });
                let mut panel = Panel {
                    location: Some(pair),
                    changes_only: &mut self.settings.changes_only,
                    full_value: &mut self.show_full_line,
                    raw_button,
                    toggle_raw: false,
                    header,
                };
                session.show(ui, &mut panel);
                (panel.toggle_raw, panel.header)
            } else {
                let mut header = header;
                header.show(ui, |_| {});
                ui.add_space(8.0);
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("从文件列表选择一项来比较").color(colors.muted));
                });
                (false, header)
            };
        let Header {
            invoke,
            #[cfg(windows)]
            open,
            ..
        } = header;
        #[cfg(windows)]
        if open && let Some(path) = path.map(str::to_owned) {
            self.open_conflict_file(&path);
        }
        if invoke && let Some(tool) = tool {
            self.external(ctx, tool);
        }
        if toggle_raw {
            self.force_text = !self.force_text;
            self.request_diff(ctx);
        }
        if was_changes_only != self.settings.changes_only {
            self.save();
        }
    }
}

fn version_title(version: &Version) -> &str {
    match version {
        Version::Empty => "空版本",
        version => version.title(),
    }
}

#[derive(Default)]
struct Header<'a> {
    path: Option<&'a str>,
    workbench: bool,
    external: Option<(&'a str, &'a str)>,
    invoke: bool,
    #[cfg(windows)]
    conflict: bool,
    #[cfg(windows)]
    open: bool,
}

impl Header<'_> {
    fn show(&mut self, ui: &mut egui::Ui, controls: impl FnOnce(&mut egui::Ui)) {
        let workbench = self.workbench;
        let row = |ui: &mut egui::Ui| {
            if workbench {
                crate::ui::heading(ui, crate::layout::Pane::Diff, "差异", None);
            } else {
                ui.strong("差异");
            }

            let bounds = ui.available_rect_before_wrap();
            let layout = egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true);
            let mut actions = ui.new_child(egui::UiBuilder::new().max_rect(bounds).layout(layout));
            #[cfg(windows)]
            if self.conflict {
                self.open = small_button(&mut actions, "打开文件")
                    .on_hover_text("在记事本打开工作树文件")
                    .clicked();
            }
            if let Some((label, command)) = self.external {
                self.invoke = small_button(&mut actions, label)
                    .on_hover_text(command)
                    .clicked();
            }
            controls(&mut actions);

            if let Some(path) = self.path {
                let mut text_bounds = bounds;
                text_bounds.max.x = actions.min_rect().left() - ui.spacing().item_spacing.x;
                if text_bounds.width() > 0.0 {
                    let mut text = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(text_bounds)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    let colors = theme::palette(ui.ctx());
                    text.add(
                        egui::Label::new(RichText::new(path).size(12.0).color(colors.muted))
                            .truncate(),
                    )
                    .on_hover_text(path);
                }
            }
            ui.advance_cursor_after_rect(actions.min_rect());
        };
        if workbench {
            crate::ui::view_header(ui, row);
        } else {
            ui.horizontal_wrapped(row);
        }
    }
}

pub(crate) fn history_title(ui: &mut egui::Ui, path: Option<&str>) {
    Header {
        path,
        ..Default::default()
    }
    .show(ui, |_| {});
}

pub(crate) struct Panel<'a> {
    pub location: Option<&'a crate::git::Compare>,
    pub changes_only: &'a mut bool,
    pub full_value: &'a mut Option<String>,
    raw_button: Option<&'static str>,
    toggle_raw: bool,
    header: Header<'a>,
}

impl<'a> Panel<'a> {
    pub(crate) fn history(
        pair: &'a crate::git::Compare,
        path: Option<&'a str>,
        changes_only: &'a mut bool,
        full_value: &'a mut Option<String>,
    ) -> Self {
        Self {
            location: Some(pair),
            changes_only,
            full_value,
            raw_button: None,
            toggle_raw: false,
            header: Header {
                path,
                ..Default::default()
            },
        }
    }

    // Controls are added from the right edge in visual right-to-left order.
    pub fn controls(&mut self, ui: &mut egui::Ui, show: impl FnOnce(&mut egui::Ui, &mut bool)) {
        let controls = |ui: &mut egui::Ui| {
            show(ui, self.changes_only);
            if let Some(label) = self.raw_button {
                self.toggle_raw = small_button(ui, label).clicked();
            }
        };
        self.header.show(ui, controls);
        if let Some(pair) = self.location {
            comparison_header(ui, pair);
        }
    }

    pub fn body<T>(
        &mut self,
        ui: &mut egui::Ui,
        sides: &[Side<T>; 2],
        show: impl FnOnce(&mut egui::Ui, Rect) -> Option<String>,
    ) {
        let (body, _) = ui.allocate_exact_size(ui.available_size().max(Vec2::ZERO), Sense::hover());
        if !body.is_positive() {
            return;
        }
        let mut content = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        content.set_clip_rect(ui.clip_rect().intersect(body));
        if let Some(value) = show(&mut content, body) {
            *self.full_value = Some(value);
        }
        for column in Column::BOTH {
            let bounds = column_rect(body, column);
            match &sides[column.index()] {
                Side::Loading => paint_loading(ui, bounds),
                Side::Absent => paint_message(ui, bounds, "此版本无文件", false),
                Side::Failed(issue) => paint_message(ui, bounds, &issue_message(*issue), true),
                Side::Ready(_) => {}
            }
        }
        divider(ui, body);
    }
}

pub(crate) fn column_rect(rect: Rect, column: Column) -> Rect {
    let middle = rect.center().x;
    match column {
        Column::Left => Rect::from_min_max(rect.min, pos2(middle, rect.bottom())),
        Column::Right => Rect::from_min_max(pos2(middle, rect.top()), rect.max),
    }
}

fn divider(ui: &egui::Ui, rect: Rect) {
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0_f32, theme::palette(ui.ctx()).divider),
    );
}

fn comparison_header(ui: &mut egui::Ui, pair: &crate::git::Compare) {
    diff_header(
        ui,
        &format!("旧版本  ·  {}", version_title(&pair.left)),
        &format!("新版本  ·  {}", version_title(&pair.right)),
    );
}

fn diff_header(ui: &mut egui::Ui, left: &str, right: &str) {
    let colors = theme::palette(ui.ctx());
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 25.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, colors.control);
    for (column, title) in Column::BOTH.into_iter().zip([left, right]) {
        let bounds = column_rect(rect, column);
        paint(
            ui,
            bounds,
            bounds.left() + 10.0,
            title,
            FontId::proportional(12.0),
            colors.muted,
        );
    }
    divider(ui, rect);
}

pub(crate) fn paint_message(ui: &egui::Ui, bounds: Rect, text: &str, failed: bool) {
    let bounds = bounds.shrink(8.0);
    if !bounds.is_positive() {
        return;
    }
    let colors = theme::palette(ui.ctx());
    let color = if failed { colors.warning } else { colors.muted };
    let painter = ui.painter().with_clip_rect(bounds);
    let text = painter.layout(
        text.to_owned(),
        FontId::proportional(13.0),
        color,
        bounds.width(),
    );
    painter.galley(bounds.center() - text.size() * 0.5, text, color);
}

fn issue_message(issue: Issue) -> String {
    match issue {
        Issue::Read => "无法读取此版本的文件。",
        Issue::FileMissing => "此版本的文件已不存在。",
        Issue::AccessDenied => "没有读取此版本的权限。",
        Issue::Decode => "无法解析此版本的内容，可以使用外部 Diff 工具。",
        Issue::SnapshotLimit => "文件超过 64 MiB，可以使用外部 Diff 工具。",
        Issue::PreviewLimit => "内容超过内置预览上限，可以使用外部 Diff 工具。",
        Issue::Binary(size) => return format!("二进制文件，共 {size} 字节。"),
        Issue::ParserUnavailable => "无法运行内置解析器，可以使用外部 Diff 工具。",
        Issue::GraphicsLimit => "图片尺寸超过当前显卡的纹理上限。",
        Issue::LfsPointer => "无法解析 Git LFS 指针。",
        Issue::LfsCache => "无法读取本地 Git LFS 缓存。",
        Issue::LfsDownload => "无法下载 Git LFS 对象。",
        Issue::LfsMissing => "Git LFS 对象未下载，可能被仓库设置跳过。",
    }
    .to_owned()
}

fn paint_loading(ui: &egui::Ui, bounds: Rect) {
    let color = theme::palette(ui.ctx()).muted;
    let painter = ui.painter().with_clip_rect(bounds);
    let text = painter.layout_no_wrap("加载中…".into(), FontId::proportional(13.0), color);
    let mut position = bounds.center() - text.size() * 0.5;
    const SPINNER_SIZE: f32 = 14.0;
    const SPINNER_GAP: f32 = 7.0;
    if bounds.width() >= text.size().x + SPINNER_SIZE + SPINNER_GAP
        && bounds.height() >= SPINNER_SIZE
    {
        position.x += (SPINNER_SIZE + SPINNER_GAP) * 0.5;
        let center = pos2(
            position.x - SPINNER_GAP - SPINNER_SIZE * 0.5,
            bounds.center().y,
        );
        egui::Spinner::new().color(color).paint_at(
            ui,
            Rect::from_center_size(center, Vec2::splat(SPINNER_SIZE)),
        );
    }
    painter.galley(position, text, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Kind, Line, TextChanges, TextDocument};
    use crate::ui_text::TextView;

    #[test]
    fn drag_across_text_rows_then_copy_from_the_context_menu() {
        check_diff_copy(false);
    }

    #[test]
    fn copy_line_ending_after_horizontal_scroll() {
        check_diff_copy(true);
    }

    fn check_diff_copy(scroll: bool) {
        use egui::{Event, OutputCommand, PointerButton};
        let ctx = egui::Context::default();
        ctx.set_visuals(if scroll {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        });
        use crate::git::{Compare, Version};
        let pair = Compare {
            left: Version::Index,
            right: Version::Worktree,
            base: Version::Index,
            left_path: "old.rs".into(),
            right_path: "new.rs".into(),
            left_gitlink: false,
            right_gitlink: false,
        };
        let mut view = TextView::default();
        let prefix = "long ".repeat(if scroll { 80 } else { 0 });
        let label = format!("{prefix}abcdef");
        let doc = TextDocument::parse(format!("{label}\nuvwxyz\n").as_bytes()).unwrap();
        let mut compact = false;
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), Vec2::new(800., 340.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        view.show_text(
                            ui,
                            [Side::Ready(&doc), Side::Ready(&doc)],
                            None,
                            &mut Panel {
                                changes_only: &mut compact,
                                location: Some(&pair),
                                full_value: &mut None,
                                raw_button: None,
                                toggle_raw: false,
                                header: Header::default(),
                            },
                        )
                    });
                },
            )
        };
        let output = frame(vec![]);
        let position = |output: &egui::FullOutput, label: &str, index: usize| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => Some(
                        t.pos
                            + t.galley
                                .pos_from_ccursor(egui::text::CCursor::new(index))
                                .center()
                                .to_vec2(),
                    ),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let before = position(&output, &label, prefix.len() + 2);
        let (start, end, expected) = if scroll {
            let anchor = position(&output, &label, 6);
            let inside = pos2(395., anchor.y);
            let edge = pos2(420., anchor.y);
            frame(vec![Event::PointerMoved(anchor)]);
            frame(vec![button(anchor, PointerButton::Primary, true)]);
            let original = position(&output, &label, 0);
            frame(vec![Event::PointerMoved(inside)]);
            assert_eq!(position(&frame(vec![]), &label, 0), original);
            frame(vec![Event::PointerMoved(edge)]);
            let first = position(&frame(vec![]), &label, 0);
            for _ in 0..10 {
                frame(vec![]);
            }
            let held = position(&frame(vec![]), &label, 0);
            assert!(
                held.x < first.x,
                "holding the edge should continue scrolling"
            );
            frame(vec![Event::PointerMoved(inside)]);
            assert_eq!(position(&frame(vec![]), &label, 0).x, held.x);
            frame(vec![button(inside, PointerButton::Primary, false)]);
            assert_eq!(position(&frame(vec![]), &label, 0).x, held.x);
            frame(vec![
                Event::PointerMoved(pos2(150., before.y)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(-8000., 0.),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            let mut output = frame(vec![]);
            for _ in 0..30 {
                output = frame(vec![]);
            }
            let start = position(&output, &label, prefix.len() + 2);
            assert!(
                before.x > 800. && (60.0..400.).contains(&start.x),
                "{before:?} -> {start:?}"
            );
            (start, position(&output, &label, prefix.len() + 6), "cdef")
        } else {
            (before, position(&output, "uvwxyz", 3), "cdef\nuvw")
        };
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![button(start, PointerButton::Primary, true)]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![button(end, PointerButton::Primary, false)]);
        let right_row = pos2(600., position(&output, "uvwxyz", 3).y);
        let range = if scroll { "1" } else { "1-2" };
        let excerpt = format!("old.rs:{range}\n版本：暂存区\n\n```rust\n{expected}\n```");
        for (at, action, expected) in [
            (end, "复制", expected),
            (end, "复制行号和内容", excerpt.as_str()),
            (
                right_row,
                "复制行号和内容",
                "new.rs:2\n\n```rust\nuvwxyz\n```",
            ),
        ] {
            frame(vec![Event::PointerMoved(at)]);
            frame(vec![button(at, PointerButton::Secondary, true)]);
            frame(vec![button(at, PointerButton::Secondary, false)]);
            let menu = frame(vec![]);
            let copy = position(&menu, action, 1);
            frame(vec![Event::PointerMoved(copy)]);
            frame(vec![button(copy, PointerButton::Primary, true)]);
            let out = frame(vec![button(copy, PointerButton::Primary, false)]);
            assert!(
                out.platform_output
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == expected)),
                "{action} should copy {expected:?}"
            );
        }
    }

    #[test]
    fn text_panel_positions_when_comparison_arrives_and_allows_scrolling_away() {
        let changes = TextChanges {
            lines: (1..=100)
                .map(|n| Line {
                    old: Some((n, format!("old {n}"))),
                    new: Some((n, format!("new {n}"))),
                    kind: if n == 65 { Kind::Replace } else { Kind::Equal },
                })
                .collect(),
            added: 1,
            removed: 1,
            inline: Default::default(),
        };
        let doc = TextDocument::parse("pending source\n".repeat(100).as_bytes()).unwrap();
        for compact in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if compact {
                egui::Visuals::light()
            } else {
                egui::Visuals::dark()
            });
            let mut view = TextView::default();
            let mut changes_only = compact;
            let mut frame = |ready, events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), Vec2::new(800., 340.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            view.show_text(
                                ui,
                                [Side::Ready(&doc), Side::Ready(&doc)],
                                if ready { Some(&changes) } else { None },
                                &mut Panel {
                                    location: None,
                                    changes_only: &mut changes_only,
                                    full_value: &mut None,
                                    raw_button: None,
                                    toggle_raw: false,
                                    header: Header::default(),
                                },
                            );
                        });
                    },
                )
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(text) if s.clip_rect.contains(text.pos) => {
                        Some(text.galley.job.text.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
            };
            frame(false, vec![]);
            let rows = frame(true, vec![]);
            assert!(rows.iter().any(|s| s == "new 65"));
            assert!(rows.iter().any(|s| s == "old 65"));
            assert!(rows.iter().any(|s| s == "new 60"));
            if compact {
                assert!(rows.iter().any(|s| s == "new 70"));
                assert!(!rows.iter().any(|s| s == "new 71"));
            } else {
                frame(
                    true,
                    vec![
                        egui::Event::PointerMoved(pos2(200., 150.)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: Vec2::new(0., 2000.),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                for _ in 0..60 {
                    frame(true, vec![]);
                }
                assert!(frame(true, vec![]).iter().any(|s| s == "new 1"));
            }
            let key = |key, modifiers| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            frame(true, vec![key(egui::Key::G, egui::Modifiers::COMMAND)]);
            frame(true, vec![egui::Event::Text("32".into())]);
            frame(true, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
            assert!(frame(true, vec![]).iter().any(|s| s == "new 32"));
            assert_eq!(changes_only, compact);
        }
    }
}
