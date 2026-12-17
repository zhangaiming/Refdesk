use crate::app::Desk;
use crate::builtin_diff::ActiveDiff;
use crate::file_browser::{DirectoryMenu, Options, Paths, SearchKey, SearchResult};
use crate::git::{Compare, Details, History, PATH_LOG_PAGE, PathCommit};
use crate::graph::GraphBuilder;
use crate::history::Row;
use crate::ui_inspector::{
    FileActions, FileRows, directory_selection_target, file_search_input, file_toolbar,
};
use crate::{layout::Pane, shortcuts};
use eframe::egui;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct HistoryFiles {
    pub options: Options,
    visibility: crate::ui_inspector::RowVisibility,
    folded_dirs: crate::ui_inspector::FoldedDirectories,
    query: String,
    folder: String,
    pub selection: crate::app::FileSelection,
    pub requested: Option<SearchKey>,
    pub request: u64,
    pub result: Option<Result<SearchResult, String>>,
    pub paths: Option<Arc<Paths>>,
    pub expanded: bool,
    pub token: Arc<()>,
    pub listing_changed: bool,
    reveal: bool,
    reset_scroll: bool,
}

impl HistoryFiles {
    pub fn key(&self) -> SearchKey {
        SearchKey {
            query: self.query.clone(),
            folder: self.folder.clone(),
            options: self.options,
            grouped: false,
        }
    }
    pub fn set_folder(&mut self, folder: String) {
        if folder != self.folder {
            self.folded_dirs = Default::default();
            self.folder = folder;
            self.reveal = true;
        }
    }
    pub fn reset_commit(&mut self) {
        *self = Self {
            options: self.options,
            query: std::mem::take(&mut self.query),
            folder: std::mem::take(&mut self.folder),
            reveal: true,
            ..Default::default()
        };
    }
}

pub(crate) struct PathLog {
    pub path: String,
    pub directory: bool,
    pub revision: Option<String>,
    pub pin_revision: bool,
    pub request: u64,
    pub rows: Vec<Row>,
    graph: GraphBuilder,
    file_names: Vec<Option<String>>,
    pub busy: bool,
    pub more: bool,
    error: Option<String>,
    pub selected: Option<usize>,
    pub details_request: u64,
    pub parents: Vec<String>,
    pub details: Option<Result<Arc<Details>, String>>,
    pub file: Option<crate::git::Change>,
    pub files: HistoryFiles,
    pub pair: Option<Compare>,
    pub diff: Option<Box<dyn ActiveDiff>>,
    changes_only: bool,
}

impl PathLog {
    pub fn new(
        path: String,
        directory: bool,
        revision: Option<String>,
        changes_only: bool,
        options: Options,
    ) -> Self {
        Self {
            path,
            directory,
            revision,
            pin_revision: false,
            request: 0,
            rows: vec![],
            graph: GraphBuilder::default(),
            file_names: vec![],
            busy: false,
            more: true,
            error: None,
            selected: None,
            details_request: 0,
            parents: Vec::new(),
            details: None,
            file: None,
            files: HistoryFiles {
                options,
                ..Default::default()
            },
            pair: None,
            diff: None,
            changes_only,
        }
    }

    pub fn finish(&mut self, result: Result<(Option<String>, Vec<PathCommit>), String>) {
        self.busy = false;
        match result {
            Ok((revision, mut rows)) => {
                self.revision = revision;
                self.error = None;
                self.more = self.directory && rows.len() > PATH_LOG_PAGE;
                if self.more {
                    rows.truncate(PATH_LOG_PAGE);
                }
                for row in rows {
                    self.file_names.push(row.file_path);
                    let graph = self.graph.push(&row.commit);
                    self.rows.push(Row {
                        commit: row.commit,
                        graph,
                    });
                }
            }
            Err(message) => self.error = Some(message),
        }
    }

    pub fn preferred_file(&self, details: &Details) -> Option<usize> {
        let path = self
            .selected
            .and_then(|i| self.file_names[i].as_deref())
            .unwrap_or(&self.path);
        let matches = |p: &str| {
            p == path
                || self.directory
                    && (path.is_empty()
                        || p.strip_prefix(path)
                            .is_some_and(|tail| tail.starts_with('/')))
        };
        details
            .files
            .iter()
            .position(|f| matches(&f.path) || f.old_path.as_deref().is_some_and(matches))
            .or_else(|| (!details.files.is_empty()).then_some(0))
    }
}

impl Desk {
    pub(crate) fn path_log_window(&mut self, ctx: &egui::Context) {
        let fallback = History::default();
        let overview = self
            .active
            .as_ref()
            .and_then(|root| self.repos.get(root))
            .and_then(|repo| repo.history_info())
            .unwrap_or(&fallback);
        let Some(log) = &mut self.browser.log else {
            return;
        };
        let title = format!(
            "提交历史 · {}",
            if log.path.is_empty() {
                "整个仓库"
            } else {
                &log.path
            }
        );
        let window = crate::ui_dialogs::dialog_window(ctx, &title)
            .id(egui::Id::new("path-log"))
            .default_size(egui::vec2(1040.0, 700.0))
            .min_size(egui::vec2(400.0, 350.0))
            .resizable(true);
        let mut next = false;
        let mut commit = None;
        let mut actions = FileActions::default();
        let mut clear_diff = false;
        let mut full_value = None;
        let close = crate::ui_dialogs::show_dialog(window, ctx, &title, self.focused, |ui| {
            ui.push_id((&log.path, &log.revision), |ui| {
                let height = ui.available_height();
                shortcuts::track(ui, Pane::History, ui.available_rect_before_wrap());
                if (shortcuts::copy(ui, Pane::History) || shortcuts::copy(ui, Pane::Commit))
                    && let Some(row) = log.selected.and_then(|i| log.rows.get(i))
                {
                    ctx.copy_text(row.commit.id.clone());
                }
                ui.horizontal(|ui| {
                    ui.strong("提交图");
                    if log.busy {
                        ui.spinner();
                    } else if let Some(error) = &log.error {
                        ui.label(error);
                        next = ui.button("重试").clicked();
                    } else if log.more {
                        next = ui.button("加载更多").clicked();
                    } else if log.rows.is_empty() {
                        ui.label("此路径没有提交历史");
                    }
                });
                commit = crate::ui_history::path_graph(
                    ui,
                    &log.rows,
                    log.graph.lanes,
                    overview,
                    log.selected,
                    (height * 0.31).max(65.0),
                );
                ui.separator();
                let middle_height = (height * 0.31).max(126.0);
                ui.columns(2, |columns| {
                    shortcuts::track(&columns[0], Pane::Commit, columns[0].max_rect());
                    columns[0].strong("提交详情");
                    if let Some(Ok(details)) = &log.details {
                        shortcuts::message_matches(&mut columns[0], &details.message);
                    }
                    egui::ScrollArea::vertical()
                        .id_salt(("commit-detail", log.selected))
                        .max_height(middle_height - 22.0)
                        .auto_shrink([false, false])
                        .show(&mut columns[0], |ui| {
                            if let Some(row) = log.selected.map(|i| &log.rows[i]) {
                                ui.label(format!(
                                    "作者  {}    日期  {}",
                                    row.commit.author, row.commit.date
                                ));
                                ui.add(
                                    egui::Label::new(format!("提交  {}", row.commit.id)).truncate(),
                                )
                                .on_hover_text(&row.commit.id);
                                match &log.details {
                                    Some(Ok(details)) => {
                                        if log.parents.is_empty() {
                                            ui.label("根提交");
                                        }
                                        for id in &log.parents {
                                            ui.label(format!("父提交  {}", &id[..8]))
                                                .on_hover_text(id);
                                        }
                                        ui.separator();
                                        ui.label(&details.message);
                                    }
                                    Some(Err(error)) => {
                                        ui.colored_label(
                                            crate::theme::palette(ctx).removed.foreground,
                                            error,
                                        );
                                    }
                                    None => {
                                        ui.spinner();
                                    }
                                }
                            }
                        });
                    let ui = &mut columns[1];
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), middle_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            shortcuts::track(ui, Pane::Files, ui.max_rect());
                            let files = &mut log.files;
                            let before = files.options;
                            file_toolbar(ui, &mut files.options, &files.query, false, false);
                            if !files.folder.is_empty() {
                                let label = ui
                                    .button(format!("{}  ×", files.folder))
                                    .on_hover_text("清除目录范围");
                                let mut menu = DirectoryMenu::new(self.active.as_deref());
                                label.context_menu(|ui| menu.show(ui, &files.folder));
                                actions.directory = menu.action;
                                if label.clicked() {
                                    files.set_folder(String::new());
                                }
                            }
                            let changed =
                                file_search_input(ui, &mut files.query, files.options.regex);
                            if changed {
                                files.folded_dirs = Default::default();
                            }
                            if changed || !files.options.same_filters_and_sort(before) {
                                files.reset_scroll = true;
                                if before.recursive != files.options.recursive {
                                    files.reveal = true;
                                } else {
                                    files.selection.clear();
                                }
                            }
                            if files.requested.as_ref() != Some(&files.key()) {
                                return;
                            }
                            match &files.result {
                                Some(Ok(result)) => {
                                    let visible = files.visibility.rows(
                                        &result.listing,
                                        files.request,
                                        &files.folded_dirs,
                                        &[],
                                    );
                                    let mut reveal_row = None;
                                    let mut reveal_file = None;
                                    if std::mem::take(&mut files.reveal) {
                                        if let Some((i, file)) = directory_selection_target(
                                            visible.iter(),
                                            &files.selection,
                                        ) {
                                            reveal_row = Some(i);
                                            if !files.selection.paths.contains(&file.path) {
                                                files.selection.select_single(file);
                                            }
                                            if log.file.as_ref() != Some(file) {
                                                reveal_file = Some(file.clone());
                                            }
                                        } else {
                                            files.selection.clear();
                                            clear_diff = true;
                                        }
                                    }
                                    let scope_action = actions.directory.take();
                                    actions = FileRows {
                                        root: self.active.as_deref(),
                                        settings: &self.settings,
                                        selection: &mut files.selection,
                                        visible,
                                        folded_dirs: &mut files.folded_dirs,
                                        details: log
                                            .details
                                            .as_ref()
                                            .and_then(|r| r.as_ref().ok())
                                            .map(Arc::as_ref),
                                        head: None,
                                        options: files.options,
                                        query: &files.query,
                                        folder: &files.folder,
                                        worktree: false,
                                        status: None,
                                        can_update_index: false,
                                        details_busy: false,
                                        status_busy: false,
                                        status_error: None,
                                    }
                                    .show(
                                        ui,
                                        result,
                                        std::mem::take(&mut files.listing_changed),
                                        reveal_row,
                                        std::mem::take(&mut files.reset_scroll),
                                        ui.id().with("groups"),
                                    );
                                    actions.directory = actions.directory.take().or(scope_action);
                                    actions.chosen = actions.chosen.take().or(reveal_file);
                                }
                                Some(Err(error)) => {
                                    ui.colored_label(
                                        crate::theme::palette(ctx).removed.foreground,
                                        error,
                                    );
                                    if ui.button("重试").clicked() {
                                        files.requested = None;
                                    }
                                }
                                None => {
                                    ui.spinner();
                                }
                            }
                        },
                    );
                });
                ui.separator();
                shortcuts::track(ui, Pane::Diff, ui.available_rect_before_wrap());
                let path = log.file.as_ref().map(|file| file.path.as_str());
                if let (Some(pair), Some(diff)) = (&log.pair, &mut log.diff) {
                    diff.poll(ctx);
                    let mut panel = crate::ui_diff::Panel::history(
                        pair,
                        path,
                        &mut log.changes_only,
                        &mut full_value,
                    );
                    diff.show(ui, &mut panel);
                } else {
                    crate::ui_diff::history_title(ui, path);
                }
            });
        });
        if close {
            self.browser.log = None;
            return;
        }
        if let Some(value) = full_value {
            self.show_full_line = Some(value);
        }
        if let Some(index) = commit {
            self.select_path_commit(ctx, index);
        } else {
            if clear_diff && let Some(log) = &mut self.browser.log {
                log.diff = None;
                log.file = None;
                log.pair = None;
            }
            self.apply_file_actions(ctx, actions, true);
            self.search_path_files(ctx);
        }
        if next {
            self.more_path_log(ctx);
        }
    }
}
