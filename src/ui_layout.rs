use crate::{
    app::Desk,
    layout::{Node, Pane, WorkspaceLayout},
    theme,
};
use eframe::egui::{
    self, Align, Align2, FontId, Layout, Rect, Sense, Stroke, UiBuilder, pos2, vec2,
};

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

    pub(crate) fn layout_menu(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let editing_id = egui::Id::new("arrange-workbench");
        let editing = ui.data(|d| d.get_temp::<bool>(editing_id)).unwrap_or(false);
        if editing {
            let done = ui.add(crate::ui::title_button("完成排列"));
            if done.clicked() {
                ui.data_mut(|d| d.insert_temp(editing_id, false));
            }
            return done;
        }
        egui::menu::menu_custom_button(ui, crate::ui::title_button("布局"), |ui| {
            if ui.button("排列窗格…").clicked() {
                ui.data_mut(|d| d.insert_temp(editing_id, true));
                ui.close_menu();
            }
            for (name, worktree) in [("工作树", true), ("提交图", false)] {
                if ui.button(format!("{name}预设")).clicked() {
                    self.settings.layout = WorkspaceLayout::preset(worktree);
                    if worktree {
                        self.choose_worktree();
                    }
                    self.save();
                    ui.close_menu();
                }
            }
            ui.menu_button("显示窗格", |ui| {
                for pane in Pane::ALL {
                    let mut visible = self.settings.layout.root.has(pane);
                    let last = matches!(self.settings.layout.root, Node::Pane(p) if p==pane);
                    if ui
                        .add_enabled(!last, egui::Checkbox::new(&mut visible, pane.title()))
                        .changed()
                    {
                        if pane == Pane::Output {
                            self.toggle_output();
                        } else {
                            self.settings.layout.root.toggle(pane);
                            self.save();
                        }
                    }
                }
            });
            ui.separator();
            if ui.button("保存布局到文件…").clicked() {
                ui.close_menu();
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
            if ui.button("从文件载入布局…").clicked() {
                ui.close_menu();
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
        })
        .response
    }

    pub(crate) fn workspace(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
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
        let editing = ui
            .data(|d| d.get_temp::<bool>(egui::Id::new("arrange-workbench")))
            .unwrap_or(false);
        if editing {
            ui.label("将窗格拖到另一窗格的上、下、左、右边缘，然后点击「完成排列」。");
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
                    match pane {
                        Pane::Repositories => self.repositories_panel(&mut child, &ctx),
                        Pane::Branches => self.branches(&mut child, &ctx),
                        Pane::History => self.history_panel(&mut child, &ctx),
                        Pane::Commit => self.inspector(&mut child, &ctx),
                        Pane::Directories => self.directory_panel(&mut child, &ctx),
                        Pane::Files => self.files(&mut child, &ctx),
                        Pane::Diff => self.diff_panel(&mut child, &ctx),
                        Pane::Output => {
                            if crate::command_history::panel(&mut child) {
                                self.toggle_output();
                            }
                        }
                    }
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
