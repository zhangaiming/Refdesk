use crate::{
    app::Desk,
    layout::{Node, Pane, WorkspaceLayout},
    theme,
};
use eframe::egui::{
    self, Align, Align2, FontId, Layout, Rect, Sense, Stroke, UiBuilder, pos2, vec2,
};

#[derive(Clone, Copy)]
pub(crate) enum LayoutAction {
    Arrange,
    Preset { worktree: bool },
    Toggle(Pane),
    Export,
    Import,
}

impl LayoutAction {
    pub(crate) fn arrange_title(arranging: bool) -> &'static str {
        if arranging {
            "完成排列"
        } else {
            "排列窗格…"
        }
    }
}

#[derive(Default)]
struct Edit {
    persist: bool,
    resized: bool,
    moved: Option<(Pane, Pane, bool, bool)>,
}

impl Edit {
    fn drop_target(&mut self, ui: &egui::Ui, rect: Rect, pane: Pane) {
        if let Some(source) = egui::DragAndDrop::payload::<Pane>(ui.ctx())
            && *source != pane
            && let Some(p) = ui.ctx().pointer_interact_pos()
            && rect.contains(p)
        {
            let delta = (p - rect.center()) / rect.size();
            let horizontal = delta.x.abs() > delta.y.abs();
            let axis = usize::from(!horizontal);
            let before = delta[axis] < 0.0;
            let mut preview = rect;
            if before {
                preview.max[axis] = rect.center()[axis];
            } else {
                preview.min[axis] = rect.center()[axis];
            }
            ui.painter().rect_stroke(
                preview.shrink(1.0),
                2.0,
                Stroke::new(2.0_f32, theme::palette(ui.ctx()).accent),
                egui::StrokeKind::Inside,
            );
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                self.moved = Some((*source, pane, horizontal, before));
            }
        }
    }
}

impl Desk {
    pub(crate) fn toggle_output(&mut self) {
        if self
            .settings
            .layout
            .root
            .toggle_output(&mut self.hidden_output_layout)
        {
            self.save();
        }
    }

    pub(crate) fn reveal_pane(&mut self, pane: Pane) {
        if !self.settings.layout.root.has(pane) {
            self.settings.layout.root.toggle(pane);
            self.save();
        }
    }

    pub(crate) fn can_toggle_pane(&self, pane: Pane) -> bool {
        !matches!(self.settings.layout.root, Node::Pane(visible) if visible == pane)
    }

    pub(crate) fn apply_layout_action(&mut self, action: LayoutAction) {
        match action {
            LayoutAction::Arrange => self.arranging_layout = !self.arranging_layout,
            LayoutAction::Preset { worktree } => {
                self.settings.layout = WorkspaceLayout::preset(worktree);
                if worktree {
                    self.choose_worktree();
                }
                self.save();
            }
            LayoutAction::Toggle(pane) if self.can_toggle_pane(pane) => {
                if pane == Pane::Output {
                    self.toggle_output();
                } else {
                    self.settings.layout.root.toggle(pane);
                    self.save();
                }
            }
            LayoutAction::Toggle(_) => {}
            LayoutAction::Export => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("布局", &["json"])
                    .set_file_name("refdesk-layout.json")
                    .save_file()
                {
                    match self.settings.layout.export(&path) {
                        Ok(()) => self.tell("已保存布局", false),
                        Err(e) => self.tell(format!("无法保存布局：{e}"), true),
                    }
                }
            }
            LayoutAction::Import => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("布局", &["json"])
                    .pick_file()
                {
                    match WorkspaceLayout::load(&path) {
                        Ok(layout) => {
                            self.settings.layout = layout;
                            self.save();
                        }
                        Err(e) => self.tell(format!("无法载入布局：{e}"), true),
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn layout_menu(&mut self, ui: &mut egui::Ui) -> egui::Response {
        if self.arranging_layout {
            let done = ui.add(crate::ui::title_button(LayoutAction::arrange_title(true)));
            if done.clicked() {
                self.apply_layout_action(LayoutAction::Arrange);
            }
            return done;
        }
        egui::menu::menu_custom_button(ui, crate::ui::title_button("布局"), |ui| {
            if ui.button(LayoutAction::arrange_title(false)).clicked() {
                self.apply_layout_action(LayoutAction::Arrange);
                ui.close_menu();
            }
            for (label, worktree) in [("工作树预设", true), ("提交图预设", false)] {
                if ui.button(label).clicked() {
                    self.apply_layout_action(LayoutAction::Preset { worktree });
                    ui.close_menu();
                }
            }
            ui.menu_button("显示窗格", |ui| {
                for pane in Pane::ALL {
                    let mut visible = self.settings.layout.root.has(pane);
                    if ui
                        .add_enabled(
                            self.can_toggle_pane(pane),
                            egui::Checkbox::new(&mut visible, pane.title()),
                        )
                        .changed()
                    {
                        self.apply_layout_action(LayoutAction::Toggle(pane));
                    }
                }
            });
            ui.separator();
            for (label, action) in [
                ("保存布局到文件…", LayoutAction::Export),
                ("从文件载入布局…", LayoutAction::Import),
            ] {
                if ui.button(label).clicked() {
                    ui.close_menu();
                    self.apply_layout_action(action);
                }
            }
        })
        .response
    }

    pub(crate) fn workspace(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        crate::shortcuts::begin(
            ui,
            &self.settings.layout.root,
            self.browser.log.is_some(),
            self.dialog.is_some()
                || self.updater.visible()
                || self.show_full_line.is_some()
                || self.tools_open
                || self.arranging_layout,
        );
        if crate::shortcuts::workspace_ready(ui) {
            use egui::{Key, Modifiers};
            if let Some(pane) = crate::shortcuts::pane_switch(ui) {
                if let Some(id) = ui.memory(|m| m.focused()) {
                    ui.memory_mut(|m| m.surrender_focus(id));
                }
                self.reveal_pane(pane);
                crate::shortcuts::activate(ui, pane);
                if pane == Pane::Files {
                    ui.data_mut(|d| d.insert_temp(egui::Id::new("focus-files-by-key"), true));
                }
            } else if crate::shortcuts::pressed(ui, Modifiers::COMMAND, Key::K) {
                self.focus_worktree_commit(&ctx);
                crate::shortcuts::activate(ui, Pane::Commit);
            } else if crate::shortcuts::pressed(ui, Modifiers::COMMAND, Key::O) {
                self.choose_repository(&ctx);
            }
        }
        if !self.settings.layout.root.has(Pane::History) {
            ui.horizontal(|ui| {
                if ui.button("工作树").clicked() {
                    self.choose_worktree();
                }
                self.repository_toolbar(ui, &ctx);
            });
        }
        if self
            .state()
            .and_then(|s| s.rebase_message.as_ref())
            .is_some_and(|e| e.visible && e.focus)
        {
            self.reveal_pane(Pane::Commit);
        }
        let mut layout = self.settings.layout.clone();
        let editing = self.arranging_layout;
        if editing {
            let finish = if cfg!(target_os = "macos") {
                "在「显示 → 布局」中选择「完成排列」"
            } else {
                "点击「完成排列」"
            };
            ui.label(format!(
                "将窗格拖到另一窗格的上、下、左、右边缘，然后{finish}。"
            ));
        }
        let mut edit = Edit::default();
        self.draw_node(
            ui,
            ui.available_rect_before_wrap(),
            &mut layout.root,
            1,
            editing,
            &mut edit,
        );
        if let Some((source, target, horizontal, before)) = edit.moved {
            layout.root.relocate(source, target, horizontal, before);
            edit.persist = true;
        }
        if edit.resized || edit.moved.is_some() {
            self.settings.layout = layout;
        }
        if edit.persist {
            self.save();
        }
    }

    pub(crate) fn draw_pane(&mut self, ui: &mut egui::Ui, pane: Pane, ctx: &egui::Context) {
        crate::shortcuts::track(ui, pane, ui.max_rect());
        if crate::shortcuts::active(ui, pane) {
            let edge = ui.max_rect().left_top() + egui::vec2(1., 0.);
            ui.painter().vline(
                edge.x,
                edge.y..=edge.y + 18.,
                egui::Stroke::new(2.0_f32, theme::palette(ctx).accent),
            );
            if self.can_toggle_pane(pane)
                && crate::shortcuts::pressed(
                    ui,
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::F4,
                )
            {
                self.apply_layout_action(LayoutAction::Toggle(pane));
                return;
            }
        }
        crate::ui::view_menu(ui, |ui| {
            if pane == Pane::Files {
                if self.browser.options.display_menu(ui) {
                    self.settings.file_view = self.browser.options;
                    self.save();
                }
                ui.separator();
            } else if pane == Pane::Repositories {
                self.repository_menu_options(ui, ctx);
                ui.separator();
            }
            if ui
                .add_enabled(self.can_toggle_pane(pane), egui::Button::new("隐藏此窗格"))
                .clicked()
            {
                self.apply_layout_action(LayoutAction::Toggle(pane));
                ui.close_menu();
            }
        });
        match pane {
            Pane::Repositories => self.repositories_panel(ui, ctx),
            Pane::Branches => self.branches(ui, ctx),
            Pane::History => self.history_panel(ui, ctx),
            Pane::Commit => self.inspector(ui, ctx),
            Pane::Directories => self.directory_panel(ui, ctx),
            Pane::Files => self.files(ui, ctx),
            Pane::Diff => self.diff_panel(ui, ctx),
            Pane::Output => {
                if crate::command_history::panel(ui) {
                    self.toggle_output();
                }
            }
        }
        if matches!(
            pane,
            Pane::Repositories | Pane::Directories | Pane::History | Pane::Commit | Pane::Branches
        ) && crate::shortcuts::copy(ui, pane)
        {
            let text = match pane {
                Pane::Repositories => self.active.as_ref().map(|p| p.display().to_string()),
                Pane::Directories => Some(if self.browser.folder.is_empty() {
                    ".".into()
                } else {
                    self.browser.folder.clone()
                }),
                Pane::History | Pane::Commit => match &self.selection {
                    crate::app::Selection::Commit { right, .. } => Some(right.id.clone()),
                    _ => None,
                },
                Pane::Branches => self.state().and_then(|s| {
                    let history = s.history_info()?;
                    let checks = s.filter.checks();
                    Some(if checks.contains("HEAD") {
                        history.branch.clone()
                    } else {
                        history
                            .refs
                            .iter()
                            .filter(|r| checks.contains(&r.name))
                            .map(|r| r.label())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                }),
                _ => None,
            };
            if let Some(text) = text.filter(|s| !s.is_empty()) {
                ctx.copy_text(text);
            }
        }
    }

    fn draw_node(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        node: &mut Node,
        id: u32,
        editing: bool,
        edit: &mut Edit,
    ) {
        let ctx = ui.ctx().clone();
        let colors = theme::palette(&ctx);
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        match node {
            Node::Split {
                horizontal,
                fraction,
                children,
            } => {
                let axis = usize::from(!*horizontal);
                let length = rect.size()[axis];
                if length < 2.0 {
                    return;
                }
                let mut display_fraction = *fraction;
                if id == 1
                    && *horizontal
                    && let Some(width) = crate::timing::capture_sidebar()
                {
                    display_fraction = width / length;
                }
                let middle = rect.min[axis] + length * display_fraction.clamp(0.05, 0.95);
                let mut bar = rect;
                let gap = 3.0_f32.min(length / 4.0);
                bar.min[axis] = middle - gap;
                bar.max[axis] = middle + gap;
                let handle = ui
                    .interact(bar, ui.id().with(("workbench-split", id)), Sense::drag())
                    .on_hover_and_drag_cursor(if *horizontal {
                        egui::CursorIcon::ResizeHorizontal
                    } else {
                        egui::CursorIcon::ResizeVertical
                    });
                if (handle.dragged() || handle.drag_stopped())
                    && let Some(p) = handle.interact_pointer_pos()
                {
                    edit.resized = true;
                    *fraction = ((p[axis] - rect.min[axis]) / length).clamp(0.05, 0.95);
                    ctx.request_repaint();
                }
                edit.persist |= handle.drag_stopped();
                let color = if handle.hovered() || handle.dragged() {
                    colors.splitter_hover
                } else {
                    colors.border
                };
                let mut line = bar;
                line.min[axis] = middle;
                line.max[axis] = middle + 1.0 / ctx.pixels_per_point();
                ui.painter().rect_filled(rect, 0.0, colors.panel);
                ui.painter().rect_filled(line, 0.0, color);
                let mut first = rect;
                first.max[axis] = bar.min[axis];
                let mut second = rect;
                second.min[axis] = bar.max[axis];
                self.draw_node(ui, first, &mut children[0], id * 2, editing, edit);
                self.draw_node(ui, second, &mut children[1], id * 2 + 1, editing, edit);
            }
            Node::Pane(pane) => {
                if editing {
                    let response =
                        ui.interact(rect, ui.id().with(("move-pane", *pane)), Sense::drag());
                    response.dnd_set_drag_payload(*pane);
                    let fill = if response.hovered() {
                        colors.hover
                    } else {
                        colors.panel
                    };
                    ui.painter().rect_filled(rect, 0.0, fill);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        pane.title(),
                        FontId::proportional(16.0),
                        colors.text,
                    );
                } else {
                    let fill = if *pane == Pane::History {
                        colors.base
                    } else {
                        colors.panel
                    };
                    ui.painter().rect_filled(rect, 0.0, fill);
                    let inner = rect.shrink2(vec2(9.0, 6.0));
                    if !inner.is_positive() {
                        return;
                    }
                    let bounds = Rect::from_min_max(
                        inner.min,
                        pos2(
                            inner.max.x.max(inner.min.x + 160.0),
                            inner.max.y.max(inner.min.y + 70.0),
                        ),
                    );
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .id_salt(*pane)
                            .max_rect(bounds)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(inner.intersect(ui.clip_rect()));
                    self.draw_pane(&mut child, *pane, &ctx);
                }
                edit.drop_target(ui, rect, *pane);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    #[test]
    fn normal_headings_dock_only_on_release_over_another_pane() {
        let themes = theme::Theme::load(tempfile::tempdir().unwrap().path());
        for theme in themes {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            for source in Pane::ALL {
                let target = if source == Pane::Diff {
                    Pane::History
                } else {
                    Pane::Diff
                };
                let frame = |events| {
                    let mut edit = Edit::default();
                    let _ = ctx.run(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                pos2(0.0, 0.0),
                                vec2(400.0, 200.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                crate::ui::heading(ui, source, source.title(), None);
                                edit.drop_target(
                                    ui,
                                    Rect::from_min_max(pos2(200.0, 0.0), pos2(400.0, 200.0)),
                                    target,
                                );
                            });
                        },
                    );
                    edit.moved
                };
                let button = |pos, pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                };
                let start = pos2(14.0, 16.0);
                let end = pos2(390.0, 100.0);
                frame(Vec::new());
                assert!(frame(vec![Event::PointerMoved(start), button(start, true)]).is_none());
                assert!(frame(vec![Event::PointerMoved(end)]).is_none());
                assert_eq!(
                    frame(vec![button(end, false)]),
                    Some((source, target, true, false)),
                    "{source:?} in {}",
                    theme.id
                );
            }
        }
    }
}
