use crate::app::{Desk, FileSelection, Selection};
use crate::git::{Area, Change, Operation};
use crate::theme;
use crate::ui::{
    MULTI_SELECT_MODIFIER, ROW, centered_baseline, click_modifiers, filter_field, fit_line,
    heading, paint_baseline, panel_divider, save_icon_button, split_panel_height,
};
use eframe::egui::{self, Align, FontId, Layout, Rect, RichText, Sense, UiBuilder, Vec2};
use std::collections::{BTreeSet, HashMap};

const COMMIT_PANEL_MIN_HEIGHT: f32 = 144.0;
const COMMIT_PANEL_MAX_HEIGHT: f32 = 320.0;
const FILES_PANEL_MIN_HEIGHT: f32 = 132.0;
const FILE_NAME_INSET: f32 = 24.0;
const FILE_RIGHT_INSET: f32 = 7.0;
const FILE_COLUMN_GAP: f32 = 8.0;
const FILE_GROUP_VERTICAL_INSET: f32 = 3.0;
const COPY_SHA_LABEL: &str = "复制 SHA";
const COMMIT_MESSAGE_ID: &str = "worktree-commit-message";
const COPY_TOAST_DURATION: f32 = 1.1;

#[derive(Clone, Copy)]
struct CopyShaToast {
    pointer: egui::Pos2,
    started: f64,
}

fn copy_sha_button(ui: &mut egui::Ui, icon: &egui::TextureHandle, sha: &str, toast_id: egui::Id) {
    let colors = theme::palette(ui.ctx());
    let response = save_icon_button(ui, icon, COPY_SHA_LABEL, colors.subtle);
    if response.clicked() {
        ui.ctx().copy_text(sha.to_owned());
        let toast = CopyShaToast {
            pointer: response
                .interact_pointer_pos()
                .unwrap_or(response.rect.center()),
            started: ui.input(|input| input.time),
        };
        ui.data_mut(|data| data.insert_temp(toast_id, toast));
    }
    if response.hovered() && ui.data(|data| data.get_temp::<CopyShaToast>(toast_id).is_none()) {
        response.show_tooltip_text(COPY_SHA_LABEL);
    }
}

fn paint_copy_sha_toast(ctx: &egui::Context, toast_id: egui::Id) {
    let colors = theme::palette(ctx);
    let Some(toast) = ctx.data(|data| data.get_temp::<CopyShaToast>(toast_id)) else {
        return;
    };
    let elapsed = ctx.input(|input| (input.time - toast.started) as f32);
    if elapsed >= COPY_TOAST_DURATION {
        ctx.data_mut(|data| data.remove::<CopyShaToast>(toast_id));
        return;
    }
    let fade_in = (elapsed / 0.15).clamp(0.0, 1.0);
    let fade_out = ((COPY_TOAST_DURATION - elapsed) / 0.27).clamp(0.0, 1.0);
    let opacity = fade_in * fade_out;
    let drift = 6.0 * (1.0 - (1.0 - (elapsed / 0.28).clamp(0.0, 1.0)).powi(3));
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, toast_id));
    let text = painter.layout_no_wrap("已复制".into(), FontId::proportional(12.0), colors.text);
    let padding = Vec2::new(8.0, 4.0);
    let size = text.size() + padding * 2.0;
    let bounds = ctx.screen_rect().shrink(6.0);
    let target = toast.pointer + Vec2::new(12.0, 13.0);
    let position = egui::pos2(
        target.x.min(bounds.right() - size.x).max(bounds.left()),
        target
            .y
            .min(bounds.bottom() - size.y - 6.0)
            .max(bounds.top())
            + drift,
    );
    let rect = Rect::from_min_size(position, size);
    let visuals = ctx.style();
    let visuals = &visuals.visuals;
    painter.rect(
        rect,
        5.0,
        visuals.window_fill.gamma_multiply(opacity),
        egui::Stroke::new(1.0_f32, visuals.window_stroke.color.gamma_multiply(opacity)),
        egui::StrokeKind::Inside,
    );
    painter.galley_with_override_text_color(
        position + padding,
        text,
        visuals.text_color().gamma_multiply(opacity),
    );
    ctx.request_repaint();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileGroup {
    Conflict,
    Staged,
    Unstaged,
}

impl FileGroup {
    fn of(file: &Change) -> Self {
        if file.code == 'U' {
            Self::Conflict
        } else if file.area == Area::Staged {
            Self::Staged
        } else {
            Self::Unstaged
        }
    }
}

enum FileRow<'a> {
    Group {
        name: &'static str,
        group: FileGroup,
        count: usize,
    },
    File(&'a Change),
}

impl<'a> FileRow<'a> {
    fn range_file(&self, area: Area) -> Option<&'a Change> {
        match self {
            Self::File(file) if file.area == area && file.code != 'U' => Some(file),
            _ => None,
        }
    }
}

pub(crate) fn file_filter(query: &str) -> impl Fn(&&Change) -> bool + use<> {
    let needle = query.trim().replace('\\', "/").to_lowercase();
    move |file| needle.is_empty() || file.path.to_lowercase().contains(&needle)
}

fn file_rows<'a>(
    files: &'a [Change],
    worktree: bool,
    query: &str,
    collapsed_groups: &[FileGroup],
) -> Vec<FileRow<'a>> {
    let matches = file_filter(query);
    let mut rows = Vec::with_capacity(files.len() + 2);
    if worktree {
        for (name, group) in [
            ("冲突", FileGroup::Conflict),
            ("已暂存", FileGroup::Staged),
            ("未暂存", FileGroup::Unstaged),
        ] {
            let group_start = rows.len();
            rows.extend(
                files
                    .iter()
                    .filter(|file| FileGroup::of(file) == group)
                    .filter(&matches)
                    .map(FileRow::File),
            );
            let count = rows.len() - group_start;
            if count > 0 {
                if collapsed_groups.contains(&group) {
                    rows.truncate(group_start);
                }
                rows.insert(group_start, FileRow::Group { name, group, count });
            }
        }
    } else {
        rows.extend(files.iter().filter(matches).map(FileRow::File));
    }
    rows
}

fn selected_index_operation(files: &[Change], selection: &FileSelection) -> Option<Operation> {
    let area = selection.area?;
    let operation = match area {
        Area::Staged => Operation::Unstage,
        Area::Unstaged => Operation::Stage,
        Area::Commit => return None,
    };
    let paths: BTreeSet<_> = files
        .iter()
        .filter(|file| file.area == area && selection.paths.contains(&file.path))
        .flat_map(Change::index_paths)
        .cloned()
        .collect();
    (!paths.is_empty()).then(|| operation(paths.into_iter().collect()))
}

fn select_file_range(rows: &[FileRow<'_>], end: usize, area: Area, selection: &mut FileSelection) {
    let Some(file) = rows[end].range_file(area) else {
        return;
    };
    selection.select_area(area);
    let start = selection
        .anchor
        .as_deref()
        .and_then(|path| {
            rows.iter()
                .position(|row| row.range_file(area).is_some_and(|file| file.path == path))
        })
        .unwrap_or_else(|| {
            selection.anchor = Some(file.path.clone());
            end
        });
    select_file_rows(&rows[start.min(end)..=start.max(end)], area, selection);
}

fn select_file_rows(rows: &[FileRow<'_>], area: Area, selection: &mut FileSelection) {
    selection.select_area(area);
    selection.paths = rows
        .iter()
        .filter_map(|row| row.range_file(area))
        .map(|file| file.path.clone())
        .collect();
}

fn file_select_all_label(area: Area) -> &'static str {
    match area {
        Area::Staged => "全选已暂存",
        Area::Unstaged => "全选未暂存",
        Area::Commit => "全选文件",
    }
}

fn index_batch_label(area: Area, count: usize) -> String {
    match area {
        Area::Staged => format!("取消暂存所选 ({count})"),
        Area::Unstaged => format!("暂存所选 ({count})"),
        Area::Commit => unreachable!("history has no index operation"),
    }
}

fn file_name_and_directory(path: &str) -> (&str, &str) {
    path.rsplit_once('/')
        .map_or((path, ""), |(directory, name)| (name, directory))
}

fn file_directory(
    painter: &egui::Painter,
    directory: &str,
    same_name_directories: &[&str],
    width: f32,
    color: egui::Color32,
) -> std::sync::Arc<egui::Galley> {
    let font = FontId::proportional(12.0);
    let full = fit_line(painter, directory.to_owned(), font.clone(), color, width);
    if !full.elided {
        return full;
    }

    // A shared tail can hide the directory that distinguishes two files with the same name.
    let shared_tail = same_name_directories
        .iter()
        .copied()
        .filter(|other| *other != directory)
        .map(|other| {
            directory
                .rsplit('/')
                .zip(other.rsplit('/'))
                .take_while(|(left, right)| left == right)
                .count()
        })
        .max()
        .unwrap_or(0);
    let mut components = directory.rsplit('/');
    let Some(distinguishing) = components.nth(shared_tail) else {
        return full;
    };
    let prefix = if components.next().is_some() {
        "…/"
    } else {
        ""
    };
    let suffix = if shared_tail > 0 { "/…" } else { "" };
    fit_line(
        painter,
        format!("{prefix}{distinguishing}{suffix}"),
        font,
        color,
        width,
    )
}

fn commit_message_box(
    ui: &mut egui::Ui,
    draft: &mut String,
    id: egui::Id,
    hint: &str,
    enabled: bool,
) -> egui::Response {
    let colors = theme::palette(ui.ctx());
    let footer_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let height = (ui.available_height() - footer_height).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt(id.with("scroll"))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.hovered.expansion = 0.0;
            widgets.active.expansion = 0.0;
            ui.add_enabled(
                enabled,
                egui::TextEdit::multiline(draft)
                    .id(id)
                    .hint_text(RichText::new(hint).color(colors.subtle))
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0.0, height)),
            )
        })
        .inner
}

impl Desk {
    pub(crate) fn focus_worktree_commit(&mut self, ctx: &egui::Context) {
        if !matches!(self.selection, Selection::Worktree) {
            self.choose_worktree();
        }
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(COMMIT_MESSAGE_ID)));
    }

    pub(crate) fn inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let colors = theme::palette(ctx);
        let toast_id = ui.id().with("copy-sha-toast");
        let worktree = matches!(self.selection, Selection::Worktree);
        let active = self.active.clone();
        let busy = active
            .as_ref()
            .is_some_and(|root| self.operations.contains(root));
        let recovery = self.state().is_some_and(|state| state.recovery.is_some());
        let rebase_editing = self
            .state()
            .and_then(|state| state.rebase_message.as_ref())
            .is_some_and(|edit| edit.visible);
        let can_focus = self.dialog.is_none();
        let normal_commit = self
            .state()
            .is_some_and(|state| state.normal_writes_available());
        let staged = self.state().map_or(0, |state| {
            state
                .changes()
                .iter()
                .filter(|file| file.area == Area::Staged)
                .count()
        });
        let splitter_id = ui.id().with("commit-files-splitter");
        let default_height = (ui.available_height() * 0.43).min(215.0);
        let height = split_panel_height(
            ui,
            splitter_id,
            default_height,
            (COMMIT_PANEL_MIN_HEIGHT..=COMMIT_PANEL_MAX_HEIGHT).into(),
            FILES_PANEL_MIN_HEIGHT,
        );
        let (_, section) = ui.allocate_space(Vec2::new(ui.available_width(), height));
        let mut commit = false;
        let mut edit_response = None;
        {
            let mut commit_panel = ui.new_child(
                UiBuilder::new()
                    .id_salt("commit-section")
                    .max_rect(section)
                    .layout(Layout::top_down(Align::Min)),
            );
            commit_panel.set_clip_rect(ui.clip_rect().intersect(section));
            let ui = &mut commit_panel;
            ui.horizontal(|ui| {
                heading(
                    ui,
                    if rebase_editing {
                        "编辑变基提交说明"
                    } else if !worktree {
                        "提交详情"
                    } else if recovery {
                        "当前操作"
                    } else {
                        "提交"
                    },
                    None,
                );
                if self.details_busy && !rebase_editing {
                    ui.spinner();
                }
            });
            ui.add_space(4.0);
            if rebase_editing {
                if let Some(edit) = active
                    .as_ref()
                    .and_then(|root| self.repos.get_mut(root))
                    .and_then(|state| state.rebase_message.as_mut())
                {
                    if let Some(commit) = &edit.commit {
                        ui.label(
                            RichText::new(crate::ui_recovery::short_id(commit))
                                .monospace()
                                .small()
                                .color(colors.muted),
                        )
                        .on_hover_text(commit);
                    }
                    let id = egui::Id::new(("rebase-commit-message", edit.id));
                    let text =
                        commit_message_box(ui, &mut edit.draft, id, "写下变基后的提交说明…", true);
                    if can_focus && std::mem::take(&mut edit.focus) {
                        text.request_focus();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(
                                RichText::new("保存说明并继续")
                                    .color(colors.accent)
                                    .strong(),
                            )
                            .clicked()
                        {
                            edit_response = Some(true);
                        }
                        if ui.button("取消编辑").clicked() {
                            edit_response = Some(false);
                        }
                    });
                }
            } else if worktree
                && let Some(edit) = self.state().and_then(|state| state.rebase_message.as_ref())
            {
                if let Some(commit) = &edit.commit {
                    ui.label(format!(
                        "待编辑提交  {}",
                        crate::ui_recovery::short_id(commit)
                    ))
                    .on_hover_text(commit);
                }
            } else if worktree
                && let Some(recovery) = self.state().and_then(|state| state.recovery.as_ref())
            {
                let short = crate::ui_recovery::short_id;
                ui.label(recovery.kind.title());
                let colors = theme::palette(ctx);
                for (label, value) in [
                    ("分支", recovery.branch.as_deref()),
                    ("当前提交", recovery.commit.as_deref().map(short)),
                    ("目标基点", recovery.onto.as_deref().map(short)),
                ] {
                    if let Some(value) = value {
                        let text = format!("{label}  {value}");
                        ui.add(
                            egui::Label::new(RichText::new(&text).color(colors.muted)).truncate(),
                        )
                        .on_hover_text(text);
                    }
                }
            } else if worktree {
                commit_message_box(
                    ui,
                    &mut self.editor,
                    egui::Id::new(COMMIT_MESSAGE_ID),
                    "写下本次提交的说明…",
                    active.is_some(),
                );
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{staged} 项已暂存"))
                            .small()
                            .color(colors.muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        commit = ui
                            .add_enabled(
                                normal_commit
                                    && staged > 0
                                    && !self.editor.trim().is_empty()
                                    && !busy,
                                egui::Button::new(
                                    RichText::new("提交").color(colors.accent).strong(),
                                ),
                            )
                            .clicked();
                    });
                });
            } else if let Some(details) = &self.details {
                egui::ScrollArea::vertical()
                    .id_salt("commit-detail")
                    .max_height(ui.available_height().max(0.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(&details.title)
                                .size(14.0)
                                .strong()
                                .color(colors.text),
                        );
                        ui.label(
                            RichText::new(format!("{} · {}", details.author, details.date))
                                .size(11.0)
                                .color(colors.muted),
                        );
                        let (summary, rest) = details
                            .message
                            .split_once('\n')
                            .unwrap_or((&details.message, ""));
                        if details.title != summary {
                            ui.label(RichText::new(summary).small().color(colors.muted));
                        }
                        if !rest.trim().is_empty() {
                            ui.label(RichText::new(rest.trim()).size(12.0).color(colors.muted));
                        }
                        if let Selection::Commit { right, .. } = &self.selection {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                ui.label(
                                    RichText::new(&right.short)
                                        .monospace()
                                        .small()
                                        .color(colors.subtle),
                                )
                                .on_hover_text(&right.id);
                                copy_sha_button(ui, &self.save_icon, &right.id, toast_id);
                            });
                        }
                    });
            } else if let Some(error) = &self.details_error {
                egui::ScrollArea::vertical()
                    .id_salt("commit-error")
                    .max_height(ui.available_height().max(0.0))
                    .show(ui, |ui| ui.colored_label(colors.removed.foreground, error));
            }
        }
        if let Some(save) = edit_response {
            self.respond_to_rebase_message(save);
        }
        if commit && let Some(root) = active {
            self.operate(ctx, root, Operation::Commit(self.editor.trim().to_owned()));
        }
        panel_divider(ui, splitter_id);
        self.files(ui, ctx);
        paint_copy_sha_toast(ctx, toast_id);
    }

    fn files(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let reveal_conflict = std::mem::take(&mut self.reveal_conflict);
        let colors = theme::palette(ctx);
        let worktree = matches!(self.selection, Selection::Worktree);
        let state = self.active.as_ref().and_then(|root| self.repos.get(root));
        let status_busy =
            state.is_some_and(|state| state.status_busy && state.rebase_message.is_none());
        let count = if worktree {
            state.map_or(0, |state| state.changes().len())
        } else {
            self.details
                .as_ref()
                .map_or(0, |details| details.files.len())
        };
        let can_update_index = self
            .active
            .as_ref()
            .is_some_and(|root| !self.operations.contains(root));
        let mut chosen = None;
        let mut external = false;
        #[cfg(windows)]
        let mut open = None;
        let mut index_operation = None;
        let mut select_all = None;
        let files = if worktree {
            state.map(|state| state.changes()).unwrap_or_default()
        } else {
            self.details
                .as_ref()
                .map(|details| details.files.as_slice())
                .unwrap_or_default()
        };
        let selection = &mut self.file_selection;
        if let Some(area) = selection.area
            && !selection.paths.is_empty()
        {
            let available: BTreeSet<_> = files
                .iter()
                .filter(|file| file.area == area && selection.paths.contains(&file.path))
                .map(|file| file.path.as_str())
                .collect();
            selection
                .paths
                .retain(|path| available.contains(path.as_str()));
        }
        ui.horizontal(|ui| {
            heading(ui, "文件", Some(count));
            if worktree && status_busy {
                ui.spinner();
            }
            let selected_count = selection.paths.len();
            if selected_count > 1 {
                ui.colored_label(colors.muted, format!("已选 {selected_count} 项"));
            }
        });
        let query_changed = ui
            .add(
                filter_field(
                    &mut self.file_query,
                    RichText::new("筛选文件…").color(colors.subtle),
                )
                .desired_width(f32::INFINITY),
            )
            .changed();
        if query_changed {
            selection.clear();
        }
        let reset_scroll = std::mem::take(&mut self.reset_file_scroll) || query_changed;
        if worktree && let Some(error) = state.and_then(|state| state.status_error.as_ref()) {
            ui.colored_label(colors.removed.foreground, error);
        }
        let collapsed_groups_id = ui.id().with("collapsed-file-groups");
        if reveal_conflict {
            ctx.data_mut(|data| {
                data.get_temp_mut_or_default::<Vec<FileGroup>>(collapsed_groups_id)
                    .retain(|group| *group != FileGroup::Conflict);
            });
        }
        let collapsed_groups = ctx
            .data(|data| data.get_temp::<Vec<FileGroup>>(collapsed_groups_id))
            .unwrap_or_default();
        let entries = file_rows(files, worktree, &self.file_query, &collapsed_groups);
        if entries.is_empty() {
            if !files.is_empty() {
                ui.label(
                    RichText::new("未找到匹配的文件")
                        .color(colors.muted)
                        .small(),
                );
            } else if !status_busy && !self.details_busy {
                ui.label(
                    RichText::new(if worktree {
                        "没有待比较的文件"
                    } else {
                        "该提交没有文件变更"
                    })
                    .color(colors.muted)
                    .small(),
                );
            }
        }
        let mut directories_by_name: HashMap<&str, Vec<&str>> = HashMap::new();
        for file in files {
            let (name, directory) = file_name_and_directory(&file.path);
            directories_by_name.entry(name).or_default().push(directory);
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let list = egui::ScrollArea::vertical().id_salt(("file-list", self.details_busy));
            let list = if reset_scroll || reveal_conflict {
                list.vertical_scroll_offset(0.0)
            } else {
                list
            };
            list.auto_shrink([false, false])
                .show_rows(ui, ROW, entries.len(), |ui, visible| {
                    let name_font = FontId::proportional(13.0);
                    let code_font = FontId::monospace(12.0);
                    let baseline_offset = centered_baseline(ui.painter(), name_font.clone());
                    for index in visible {
                        let (_, rect) = ui.allocate_space(Vec2::new(ui.available_width(), ROW));
                        let painter = ui.painter();
                        let right = rect.right() - FILE_RIGHT_INSET;
                        let baseline = rect.center().y + baseline_offset;
                        let file = match entries[index] {
                            FileRow::Group { name, group, count } => {
                                let response = ui
                                    .interact(rect, collapsed_groups_id.with(name), Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::CollapsingHeader,
                                        ui.is_enabled(),
                                        name,
                                    )
                                });
                                let collapsed = collapsed_groups.contains(&group);
                                if response.clicked() {
                                    ctx.data_mut(|data| {
                                        let groups = data
                                            .get_temp_mut_or_default::<Vec<FileGroup>>(
                                                collapsed_groups_id,
                                            );
                                        if collapsed {
                                            groups.retain(|entry| *entry != group);
                                        } else {
                                            groups.push(group);
                                        }
                                    });
                                    ctx.request_repaint();
                                }
                                let fill = if response.hovered() || response.has_focus() {
                                    colors.hover
                                } else {
                                    colors.control
                                };
                                let background =
                                    rect.shrink2(Vec2::new(0.0, FILE_GROUP_VERTICAL_INSET));
                                painter.rect_filled(background, 4.0, fill);
                                let marker = painter.layout_no_wrap(
                                    if collapsed { "+" } else { "-" }.to_owned(),
                                    code_font.clone(),
                                    colors.muted,
                                );
                                let title = painter.layout_no_wrap(
                                    name.to_owned(),
                                    FontId::proportional(11.0),
                                    colors.muted,
                                );
                                let count = painter.layout_no_wrap(
                                    count.to_string(),
                                    code_font.clone(),
                                    colors.muted,
                                );
                                paint_baseline(
                                    painter,
                                    rect.left() + 6.0,
                                    baseline,
                                    marker,
                                    colors.muted,
                                );
                                paint_baseline(
                                    painter,
                                    rect.left() + FILE_NAME_INSET,
                                    baseline,
                                    title,
                                    colors.muted,
                                );
                                paint_baseline(
                                    painter,
                                    right - count.size().x,
                                    baseline,
                                    count,
                                    colors.muted,
                                );
                                continue;
                            }
                            FileRow::File(file) => file,
                        };
                        let row_id = ui.id().with((&self.active, &file.path, file.area));
                        let response = ui.interact(rect, row_id, Sense::click());
                        let area = file.area;
                        let can_extend = entries[index].range_file(area).is_some();
                        if can_extend
                            && response.has_focus()
                            && ctx.memory(|memory| memory.allows_interaction(response.layer_id))
                            && ctx.input_mut(|input| {
                                input.consume_key(egui::Modifiers::COMMAND, egui::Key::A)
                            })
                        {
                            selection.select_area(area);
                            selection.anchor = Some(file.path.clone());
                            select_all = Some(area);
                        }
                        let is_selected =
                            selection.area == Some(area) && selection.paths.contains(&file.path);
                        if is_selected || response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                4.0,
                                if is_selected {
                                    colors.selection
                                } else {
                                    colors.hover
                                },
                            );
                        }
                        let color = match file.code {
                            'A' | '?' => colors.added.foreground,
                            'D' => colors.removed.foreground,
                            'U' => colors.warning,
                            'R' => colors.accent,
                            _ => colors.warning,
                        };
                        let code =
                            painter.layout_no_wrap(file.code.to_string(), code_font.clone(), color);
                        paint_baseline(painter, rect.left() + 6.0, baseline, code, color);
                        let (short, directory) = file_name_and_directory(&file.path);
                        let label = if file.is_gitlink() {
                            format!("{short} · Gitlink")
                        } else {
                            short.to_owned()
                        };
                        let name_x = rect.left() + FILE_NAME_INSET;
                        let mut name_width = (right - name_x).max(0.0);
                        if !directory.is_empty() {
                            let text_width = (name_width - FILE_COLUMN_GAP).max(0.0);
                            let natural_name_width = painter
                                .layout_no_wrap(label.clone(), name_font.clone(), colors.text)
                                .size()
                                .x;
                            let directory_width =
                                text_width - natural_name_width.min(text_width * 0.60);
                            let directory_galley = file_directory(
                                painter,
                                directory,
                                &directories_by_name[short],
                                directory_width,
                                colors.subtle,
                            );
                            let directory_size = directory_galley.size().x;
                            paint_baseline(
                                painter,
                                right - directory_size,
                                baseline,
                                directory_galley,
                                colors.subtle,
                            );
                            name_width = text_width - directory_size;
                        }
                        let name =
                            fit_line(painter, label, name_font.clone(), colors.text, name_width);
                        paint_baseline(painter, name_x, baseline, name, colors.text);
                        if response.clicked() {
                            response.request_focus();
                            let modifiers = click_modifiers(&response);
                            let extend_range = can_extend && modifiers.shift;
                            let toggle_selection = modifiers.command;
                            if extend_range {
                                select_file_range(&entries, index, area, selection);
                                chosen = Some(file.clone());
                            } else if toggle_selection {
                                selection.select_area(area);
                                selection.anchor = Some(file.path.clone());
                                if !selection.paths.remove(&file.path) {
                                    selection.paths.insert(file.path.clone());
                                    chosen = Some(file.clone());
                                }
                            } else {
                                selection.select_single(file);
                                chosen = Some(file.clone());
                            }
                            if response.double_clicked()
                                && !toggle_selection
                                && !extend_range
                                && self.settings.matching_tool(&file.path).is_some()
                            {
                                external = true;
                            }
                            ctx.request_repaint();
                        }
                        response.context_menu(|ui| {
                            if can_extend && ui.button(file_select_all_label(area)).clicked() {
                                selection.select_area(area);
                                selection.anchor = Some(file.path.clone());
                                select_all = Some(area);
                                response.request_focus();
                                ui.close_menu();
                            }
                            if ui.button("复制路径").clicked() {
                                ui.ctx().copy_text(file.path.clone());
                                ui.close_menu();
                            }
                            #[cfg(windows)]
                            if worktree
                                && file.code == 'U'
                                && !file.is_gitlink()
                                && ui.button("在记事本打开工作树文件").clicked()
                            {
                                open = Some(file.path.clone());
                                ui.close_menu();
                            }
                            if worktree && file.area != Area::Commit {
                                let batch = selection.area == Some(area)
                                    && selection.paths.len() > 1
                                    && selection.paths.contains(&file.path);
                                let label = if batch {
                                    index_batch_label(area, selection.paths.len())
                                } else if file.area == Area::Staged {
                                    "取消暂存".to_owned()
                                } else if file.code == 'U' {
                                    "暂存解决结果".to_owned()
                                } else {
                                    "暂存".to_owned()
                                };
                                if ui
                                    .add_enabled(can_update_index, egui::Button::new(label))
                                    .clicked()
                                {
                                    index_operation = if batch {
                                        selected_index_operation(files, selection)
                                    } else {
                                        file.index_operation()
                                    };
                                    ui.close_menu();
                                }
                            }
                            if self.settings.matching_tool(&file.path).is_some()
                                && ui.button("用外部工具比较").clicked()
                            {
                                chosen = Some(file.clone());
                                external = true;
                                ui.close_menu();
                            }
                        });
                        let mut tooltip = if let Some(old) = &file.old_path {
                            format!("{old}  →  {}", file.path)
                        } else {
                            file.path.clone()
                        };
                        tooltip.push_str(&format!("\n{MULTI_SELECT_MODIFIER} + 单击切换选择"));
                        if can_extend {
                            tooltip.push_str(&format!(
                                "\nShift + 单击选择范围\n{MULTI_SELECT_MODIFIER} + A {}",
                                file_select_all_label(area)
                            ));
                        }
                        response.on_hover_text(tooltip);
                    }
                });
        });
        if let Some(area) = select_all {
            select_file_rows(&entries, area, selection);
            ctx.request_repaint();
        }
        if let Some(file) = chosen {
            let tool = external
                .then(|| self.settings.matching_tool(&file.path).cloned())
                .flatten();
            self.choose_file(ctx, file);
            if let Some(tool) = tool {
                self.external(ctx, tool);
            }
        }
        #[cfg(windows)]
        if let Some(path) = open {
            self.open_conflict_file(&path);
        }
        if let (Some(operation), Some(root)) = (index_operation, self.active.clone()) {
            self.operate(ctx, root, operation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, area: Area) -> Change {
        Change {
            path: path.to_owned(),
            old_path: None,
            code: 'M',
            area,
            left_gitlink: false,
            right_gitlink: false,
        }
    }

    #[test]
    fn stage_selection_excludes_other_rows_and_keeps_both_rename_paths() {
        let files = [
            Change {
                code: 'R',
                old_path: Some("from.txt".into()),
                ..change("to.txt", Area::Unstaged)
            },
            change("also.txt", Area::Unstaged),
            change("other.txt", Area::Unstaged),
            change("staged.txt", Area::Staged),
        ];
        let selection = FileSelection {
            area: Some(Area::Unstaged),
            paths: BTreeSet::from(["to.txt".into(), "also.txt".into(), "staged.txt".into()]),
            anchor: None,
        };
        let Some(Operation::Stage(paths)) = selected_index_operation(&files, &selection) else {
            panic!("expected one stage operation");
        };
        assert_eq!(paths, ["also.txt", "from.txt", "to.txt"]);
    }

    #[test]
    fn unstaged_range_tracks_visible_rows_and_keeps_its_anchor() {
        let files = [
            Change {
                code: 'U',
                ..change("dir/conflicted.txt", Area::Unstaged)
            },
            change("dir/b.txt", Area::Staged),
            change("dir/a.txt", Area::Unstaged),
            change("hidden.txt", Area::Unstaged),
            change("dir/b.txt", Area::Unstaged),
            change("dir/c.txt", Area::Unstaged),
            change("dir/d.txt", Area::Unstaged),
        ];
        let rows = file_rows(&files, true, "dir/", &[]);
        let area = Area::Unstaged;
        let row_for = |path: &str| {
            rows.iter()
                .position(|row| row.range_file(area).is_some_and(|file| file.path == path))
                .unwrap()
        };
        let mut selection = FileSelection {
            area: Some(area),
            paths: BTreeSet::from(["not in the range".into()]),
            anchor: Some("dir/c.txt".into()),
        };
        select_file_range(&rows, row_for("dir/a.txt"), area, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["dir/a.txt".into(), "dir/b.txt".into(), "dir/c.txt".into()])
        );
        select_file_range(&rows, row_for("dir/d.txt"), area, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["dir/c.txt".into(), "dir/d.txt".into()])
        );
        assert_eq!(selection.anchor.as_deref(), Some("dir/c.txt"));

        selection.anchor = Some("hidden.txt".into());
        select_file_range(&rows, row_for("dir/b.txt"), area, &mut selection);
        assert_eq!(selection.paths, BTreeSet::from(["dir/b.txt".into()]));
        assert_eq!(selection.anchor.as_deref(), Some("dir/b.txt"));
    }

    #[test]
    fn select_all_unstaged_uses_filtered_rows_for_batch_staging() {
        let files = [
            change("src/a.txt", Area::Unstaged),
            change("src/b.txt", Area::Unstaged),
            change("elsewhere/c.txt", Area::Unstaged),
            change("src/staged.txt", Area::Staged),
            Change {
                code: 'U',
                ..change("src/conflict.txt", Area::Unstaged)
            },
        ];
        let rows = file_rows(&files, true, "src/", &[]);
        let mut selection = FileSelection::default();
        select_file_rows(&rows, Area::Unstaged, &mut selection);
        let Some(Operation::Stage(paths)) = selected_index_operation(&files, &selection) else {
            panic!("expected one stage operation");
        };
        assert_eq!(paths, ["src/a.txt", "src/b.txt"]);
    }

    #[test]
    fn staged_selection_ignores_the_unstaged_version_and_includes_rename_paths() {
        let files = [
            change("src/renamed.txt", Area::Unstaged),
            change("src/unstaged.txt", Area::Unstaged),
            Change {
                code: 'R',
                old_path: Some("old.txt".into()),
                ..change("src/renamed.txt", Area::Staged)
            },
            change("src/other.txt", Area::Staged),
            change("excluded.txt", Area::Staged),
        ];
        let rows = file_rows(&files, true, "src/", &[]);
        let mut selection = FileSelection {
            area: Some(Area::Unstaged),
            paths: BTreeSet::from(["src/renamed.txt".into(), "src/unstaged.txt".into()]),
            anchor: Some("src/renamed.txt".into()),
        };
        let end = rows
            .iter()
            .position(|row| {
                row.range_file(Area::Staged)
                    .is_some_and(|file| file.path == "src/other.txt")
            })
            .unwrap();
        select_file_range(&rows, end, Area::Staged, &mut selection);
        assert_eq!(selection.paths, BTreeSet::from(["src/other.txt".into()]));
        assert_eq!(selection.anchor.as_deref(), Some("src/other.txt"));
        select_file_rows(&rows, Area::Staged, &mut selection);
        let Some(Operation::Unstage(paths)) = selected_index_operation(&files, &selection) else {
            panic!("expected one unstage operation");
        };
        assert_eq!(paths, ["old.txt", "src/other.txt", "src/renamed.txt"]);
    }

    #[test]
    fn history_selection_uses_the_filtered_order_and_has_no_index_operation() {
        let files = [
            change("src/a.txt", Area::Commit),
            change("hidden.txt", Area::Commit),
            change("src/b.txt", Area::Commit),
            change("src/c.txt", Area::Commit),
        ];
        let rows = file_rows(&files, false, "src/", &[]);
        let mut selection = FileSelection::default();
        selection.select_single(&files[2]);
        select_file_range(&rows, 0, Area::Commit, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["src/a.txt".into(), "src/b.txt".into()])
        );
        select_file_rows(&rows, Area::Commit, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["src/a.txt".into(), "src/b.txt".into(), "src/c.txt".into()])
        );
        assert!(selected_index_operation(&files, &selection).is_none());
    }

    #[test]
    fn file_filter_matches_names_and_relative_paths() {
        let files = [
            change("文档/Sample Notes.md", Area::Commit),
            change("other/Sample Notes.md", Area::Commit),
        ];
        let rows = file_rows(&files, false, " 文档\\sAMPLE n ", &[]);
        let [FileRow::File(file)] = rows.as_slice() else {
            panic!("expected one matching file");
        };
        assert!(std::ptr::eq(*file, &files[0]));
        assert_eq!(file_rows(&files, false, "SAMPLE NOTES", &[]).len(), 2);
        assert_eq!(file_rows(&files, false, "  ", &[]).len(), 2);
        assert!(file_rows(&files, false, "missing", &[]).is_empty());
    }

    #[test]
    fn file_filter_counts_matching_rows_and_hides_empty_groups() {
        let files = [
            change("src/main.rs", Area::Staged),
            change("src/main.rs", Area::Unstaged),
            change("README.md", Area::Unstaged),
        ];
        let rows = file_rows(&files, true, "src/", &[]);
        let [
            FileRow::Group {
                group: FileGroup::Staged,
                count: 1,
                ..
            },
            FileRow::File(staged),
            FileRow::Group {
                group: FileGroup::Unstaged,
                count: 1,
                ..
            },
            FileRow::File(unstaged),
        ] = rows.as_slice()
        else {
            panic!("expected one matching file in each group");
        };
        assert_eq!(staged.area, Area::Staged);
        assert_eq!(unstaged.area, Area::Unstaged);

        let readme = file_rows(&files, true, "readme", &[]);
        assert!(matches!(
            readme.as_slice(),
            [FileRow::Group { group: FileGroup::Unstaged, count: 1, .. }, FileRow::File(file)] if file.path == "README.md"
        ));
    }

    #[test]
    fn collapsed_group_keeps_matching_count_and_hides_only_its_files() {
        let files = [
            change("src/main.rs", Area::Staged),
            change("README.md", Area::Staged),
            change("src/lib.rs", Area::Unstaged),
        ];
        let rows = file_rows(&files, true, "src/", &[FileGroup::Staged]);
        assert!(matches!(
            rows.as_slice(),
            [
                FileRow::Group { group: FileGroup::Staged, count: 1, .. },
                FileRow::Group { group: FileGroup::Unstaged, count: 1, .. },
                FileRow::File(file),
            ] if file.path == "src/lib.rs"
        ));
    }
}
