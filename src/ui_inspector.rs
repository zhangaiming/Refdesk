use crate::app::{Desk, Dialog, FileOpen, FileSelection, Selection};
use crate::desktop::TRASH_NAME;
use crate::file_browser::DirectoryMenu;
use crate::git::{Area, Change, ConflictChoice, ConflictStages, DeleteMode, Operation};
use crate::theme;
use crate::ui::{
    MULTI_SELECT_MODIFIER, ROW, centered_baseline, click_modifiers, filter_field, fit_line,
    heading, paint_baseline, save_icon_button,
};
use eframe::egui::{self, Align, FontId, Layout, Rect, RichText, Sense, UiBuilder, Vec2};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

const FILE_TREE_ROW_HEIGHT: f32 = 20.0;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum FileGroup {
    Conflict,
    Ignored,
    Unchanged,
    Staged,
    Unstaged,
}

impl FileGroup {
    fn of(file: &Change) -> Self {
        if file.code == '!' {
            Self::Ignored
        } else if file.code == '=' {
            Self::Unchanged
        } else if file.code == 'U' {
            Self::Conflict
        } else if file.area == Area::Staged {
            Self::Staged
        } else {
            Self::Unstaged
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DirectoryKey {
    pub group: Option<FileGroup>,
    run: Option<(usize, usize)>,
    path: String,
}

pub(crate) type FoldedDirectories = Arc<BTreeSet<DirectoryKey>>;

#[cfg_attr(test, derive(Clone))]
pub(crate) enum FileRow {
    Directory {
        key: DirectoryKey,
        label: String,
        depth: usize,
        end: usize,
    },
    Group {
        name: &'static str,
        group: FileGroup,
        count: usize,
        end: usize,
    },
    File(Change, usize),
}

pub(crate) fn directory_selection_target<'a>(
    rows: impl Iterator<Item = &'a FileRow> + Clone,
    selection: &FileSelection,
) -> Option<(usize, &'a Change)> {
    let mut files = rows.enumerate().filter_map(|(i, row)| match row {
        FileRow::Group { .. } | FileRow::Directory { .. } => None,
        FileRow::File(file, _) => Some((i, file)),
    });
    let first = files.clone().next();
    files
        .find(|(_, file)| selection.area == Some(file.area) && selection.paths.contains(&file.path))
        .or(first)
}

impl FileRow {
    fn range_path(&self, area: Area) -> Option<&str> {
        match self {
            Self::Directory { key, .. } if key.area() == area => Some(&key.path),
            _ => self.range_file(area).map(|file| file.path.as_str()),
        }
    }

    fn range_file(&self, area: Area) -> Option<&Change> {
        match self {
            Self::File(file, _)
                if file.area == area
                    && file.code != 'U'
                    && (area == Area::Commit || !file.browse_only()) =>
            {
                Some(file)
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct FileTree<'a> {
    directories: BTreeMap<&'a str, FileTree<'a>>,
    files: Vec<&'a Change>,
}

fn relative_file_path<'a>(path: &'a str, scope: &str) -> &'a str {
    let path = path.trim_end_matches('/');
    path.strip_prefix(scope)
        .and_then(|tail| tail.strip_prefix('/'))
        .unwrap_or(path)
}

impl<'a> FileTree<'a> {
    fn insert(&mut self, file: &'a Change, folder: &str) {
        let mut node = self;
        let path = relative_file_path(&file.path, folder);
        if let Some((parent, _)) = path.rsplit_once('/') {
            for part in parent.split('/') {
                node = node.directories.entry(part).or_default();
            }
        }
        node.files.push(file);
    }

    fn append(self, rows: &mut Vec<FileRow>, parent: &str, depth: usize, group: Option<FileGroup>) {
        for (name, mut directory) in self.directories {
            let mut label = name.to_owned();
            while directory.files.is_empty()
                && directory.directories.len() == 1
                && let Some((next, child)) = directory.directories.pop_first()
            {
                label.push('/');
                label.push_str(next);
                directory = child;
            }
            let path = if parent.is_empty() {
                label.clone()
            } else {
                format!("{parent}/{label}")
            };
            let key = DirectoryKey {
                group,
                path,
                run: None,
            };
            let header = rows.len();
            // Children follow their directory in the virtualized row list.
            rows.push(FileRow::Directory {
                key: key.clone(),
                label,
                depth,
                end: 0,
            });
            directory.append(rows, &key.path, depth + 1, group);
            let end = rows.len();
            if let FileRow::Directory {
                end: subtree_end, ..
            } = &mut rows[header]
            {
                *subtree_end = end;
            }
        }
        rows.extend(
            self.files
                .into_iter()
                .cloned()
                .map(|file| FileRow::File(file, depth)),
        );
    }
}

impl DirectoryKey {
    fn can_extend(&self) -> bool {
        matches!(
            self.group,
            None | Some(FileGroup::Staged | FileGroup::Unstaged)
        )
    }

    fn area(&self) -> Area {
        match self.group {
            None => Area::Commit,
            Some(FileGroup::Staged) => Area::Staged,
            Some(_) => Area::Unstaged,
        }
    }

    fn descendants<'a>(&'a self, files: &'a [Change]) -> impl Iterator<Item = &'a Change> + Clone {
        let files = self.run.map_or(files, |(start, end)| {
            files.get(start..end).unwrap_or_default()
        });
        files.iter().filter(|file| {
            self.group.is_none_or(|group| FileGroup::of(file) == group)
                && file
                    .path
                    .strip_prefix(&self.path)
                    .is_some_and(|tail| tail.starts_with('/'))
        })
    }

    fn fold_subtree(&self, files: &[Change], folded: &mut FoldedDirectories) {
        let dirs = Arc::make_mut(folded);
        dirs.insert(self.clone());
        for file in self.descendants(files) {
            let mut path = file.path.trim_end_matches('/');
            while let Some((parent, _)) = path.rsplit_once('/') {
                if parent.len() <= self.path.len() {
                    break;
                }
                dirs.insert(DirectoryKey {
                    run: None,
                    group: self.group,
                    path: parent.to_owned(),
                });
                path = parent;
            }
        }
    }

    fn expand_subtree(&self, folded: &mut FoldedDirectories) {
        if self.run.is_some() {
            Arc::make_mut(folded).remove(self);
            return;
        }
        let prefix = format!("{}/", self.path);
        Arc::make_mut(folded).retain(|dir| {
            dir.group != self.group || (dir.path != self.path && !dir.path.starts_with(&prefix))
        });
    }
}

const FILE_GROUPS: [(&str, FileGroup); 5] = [
    ("冲突", FileGroup::Conflict),
    ("已暂存", FileGroup::Staged),
    ("未暂存", FileGroup::Unstaged),
    ("未修改", FileGroup::Unchanged),
    ("已忽略", FileGroup::Ignored),
];

// Preserve ranking across recurring worktree groups and directories.
fn ranked_rows(files: &[Change], grouped: bool, tree: bool, folder: &str) -> Vec<FileRow> {
    fn parent(file: &Change) -> &str {
        file.path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }
    let mut rows = Vec::with_capacity(files.len());
    let mut start = 0;
    for section in files.chunk_by(|a, b| !grouped || FileGroup::of(a) == FileGroup::of(b)) {
        let group = grouped.then(|| FileGroup::of(&section[0]));
        let header = rows.len();
        if let Some(group) = group {
            let (name, _) = FILE_GROUPS.into_iter().find(|(_, g)| *g == group).unwrap();
            rows.push(FileRow::Group {
                name,
                group,
                count: section.len(),
                end: 0,
            });
        }
        for run in section.chunk_by(|a, b| !tree || parent(a) == parent(b)) {
            let path = parent(&run[0]);
            let nested = tree && !path.is_empty() && path != folder;
            if nested {
                rows.push(FileRow::Directory {
                    key: DirectoryKey {
                        group,
                        path: path.into(),
                        run: Some((start, start + run.len())),
                    },
                    label: relative_file_path(path, folder).into(),
                    depth: 0,
                    end: rows.len() + 1 + run.len(),
                });
            }
            rows.extend(
                run.iter()
                    .cloned()
                    .map(|file| FileRow::File(file, usize::from(nested))),
            );
            start += run.len();
        }
        let end = rows.len();
        if let FileRow::Group { end: limit, .. } = &mut rows[header] {
            *limit = end;
        }
    }
    rows
}

fn listing_rows(files: &[Change], grouped: bool, tree: bool, folder: &str) -> Vec<FileRow> {
    let mut rows = Vec::with_capacity(files.len() + 2);
    let mut append = |section: Option<(&'static str, FileGroup)>| {
        let selected = files
            .iter()
            .filter(|file| section.is_none_or(|(_, group)| FileGroup::of(file) == group));
        let header = rows.len();
        if let Some((name, group)) = section {
            let count = selected.clone().count();
            if count == 0 {
                return;
            }
            rows.push(FileRow::Group {
                name,
                group,
                count,
                end: 0,
            });
        }
        if tree {
            let mut root = FileTree::default();
            for file in selected {
                root.insert(file, folder);
            }
            root.append(&mut rows, folder, 0, section.map(|(_, group)| group));
        } else {
            rows.extend(selected.cloned().map(|file| FileRow::File(file, 0)));
        }
        let end = rows.len();
        if let Some(FileRow::Group { end: group_end, .. }) = rows.get_mut(header) {
            *group_end = end;
        }
    };
    if grouped {
        for section in FILE_GROUPS {
            append(Some(section));
        }
    } else {
        append(None);
    }
    rows
}

pub(crate) struct FileListing {
    pub files: std::sync::Arc<Vec<Change>>,
    rows: Vec<FileRow>,
    directories: HashMap<String, Vec<usize>>,
}
impl FileListing {
    pub fn new(files: std::sync::Arc<Vec<Change>>, key: &crate::file_browser::SearchKey) -> Self {
        let rows = if key.options.fuzzy_active(&key.query)
            && key.options.fuzzy_sort == crate::file_browser::Sort::Grouped
        {
            ranked_rows(&files, key.grouped, key.options.tree, &key.folder)
        } else {
            listing_rows(&files, key.grouped, key.options.tree, &key.folder)
        };
        let mut directories = HashMap::<String, Vec<usize>>::new();
        if !key.options.tree {
            for (i, file) in files.iter().enumerate() {
                let (name, _) = file_name_and_directory(&file.path);
                directories.entry(name.to_owned()).or_default().push(i);
            }
        }
        Self {
            files,
            rows,
            directories,
        }
    }
}

// The full row order belongs to the search result. Only indexes change when the user folds rows.
#[derive(Default)]
pub(crate) struct RowVisibility {
    request: Option<u64>,
    directories: FoldedDirectories,
    groups: Vec<FileGroup>,
    indices: Option<Arc<Vec<usize>>>,
}

impl RowVisibility {
    pub fn rows<'a>(
        &mut self,
        listing: &'a FileListing,
        request: u64,
        directories: &FoldedDirectories,
        groups: &[FileGroup],
    ) -> VisibleRows<'a> {
        if self.request != Some(request)
            || !Arc::ptr_eq(&self.directories, directories)
            || self.groups != groups
        {
            self.indices = if directories.is_empty() && groups.is_empty() {
                None
            } else {
                let mut indices = Vec::new();
                let mut i = 0;
                while i < listing.rows.len() {
                    indices.push(i);
                    i = match &listing.rows[i] {
                        FileRow::Directory { key, end, .. } if directories.contains(key) => *end,
                        FileRow::Group { group, end, .. } if groups.contains(group) => *end,
                        _ => i + 1,
                    };
                }
                Some(Arc::new(indices))
            };
            self.request = Some(request);
            self.directories = directories.clone();
            self.groups = groups.to_vec();
        }
        VisibleRows {
            rows: &listing.rows,
            indices: self.indices.clone(),
        }
    }
}

pub(crate) struct VisibleRows<'a> {
    rows: &'a [FileRow],
    indices: Option<Arc<Vec<usize>>>,
}

impl<'a> VisibleRows<'a> {
    fn len(&self) -> usize {
        self.indices
            .as_ref()
            .map_or(self.rows.len(), |indices| indices.len())
    }
    fn source_index(&self, index: usize) -> usize {
        self.indices
            .as_ref()
            .map_or(index, |indices| indices[index])
    }
    fn row(&self, index: usize) -> &'a FileRow {
        &self.rows[self.source_index(index)]
    }
    pub fn iter(&self) -> impl Iterator<Item = &'a FileRow> + Clone + '_ {
        (0..self.len()).map(|index| self.row(index))
    }
}

fn batch_index_operation<'a>(
    area: Area,
    files: impl Iterator<Item = &'a Change>,
) -> Option<Operation> {
    let operation = match area {
        Area::Staged => Operation::Unstage,
        Area::Unstaged => Operation::Stage,
        Area::Commit => return None,
    };
    let paths: BTreeSet<_> = files
        .filter(|file| file.area == area && !file.browse_only())
        .flat_map(Change::index_paths)
        .cloned()
        .collect();
    (!paths.is_empty()).then(|| operation(paths.into_iter().collect()))
}

impl FileSelection {
    fn has_selected_child(paths: &BTreeSet<String>, key: &DirectoryKey) -> bool {
        let prefix = format!("{}/", key.path);
        paths
            .range(prefix.clone()..)
            .next()
            .is_some_and(|path| path.starts_with(&prefix))
    }

    fn prune_directories(&mut self, files: &[Change]) {
        self.directories.retain(|key| {
            if key.run.is_some() {
                key.descendants(files)
                    .any(|file| self.paths.contains(&file.path))
            } else {
                Self::has_selected_child(&self.paths, key)
            }
        });
    }

    fn directory_selected(&self, key: &DirectoryKey) -> bool {
        if self.directories.is_empty() || self.area != Some(key.area()) {
            return false;
        }
        if self.directories.contains(key) {
            return true;
        }
        // Keep the group when walking up compacted paths such as specs/workbench-layout.
        let mut parent = key.clone();
        while let Some(slash) = parent.path.rfind('/') {
            parent.path.truncate(slash);
            if self.directories.contains(&parent) {
                return Self::has_selected_child(&self.paths, key);
            }
        }
        false
    }

    pub(crate) fn move_directories(&mut self, area: Area) {
        self.prune_directories(&[]);
        self.directories = std::mem::take(&mut self.directories)
            .into_iter()
            .map(|mut key| {
                key.group = Some(if area == Area::Staged {
                    FileGroup::Staged
                } else {
                    FileGroup::Unstaged
                });
                key
            })
            .collect();
    }

    fn select_directory(&mut self, key: &DirectoryKey, files: &[Change], toggle: bool) {
        if !toggle {
            self.clear();
        }
        self.select_area(key.area());
        self.anchor = Some(key.path.clone());
        if self.directory_selected(key) {
            for file in key.descendants(files) {
                self.paths.remove(&file.path);
            }
            self.prune_directories(files);
        } else {
            self.directories.insert(key.clone());
            self.paths
                .extend(key.descendants(files).map(|file| file.path.clone()));
        }
    }
}

fn select_file_range(
    rows: &VisibleRows<'_>,
    end: usize,
    area: Area,
    selection: &mut FileSelection,
) {
    let Some(path) = rows.row(end).range_path(area) else {
        return;
    };
    selection.select_area(area);
    let start = selection
        .anchor
        .as_deref()
        .and_then(|path| {
            rows.iter().position(|row| match row {
                FileRow::Directory { key, .. } => {
                    key.path == path && selection.directories.contains(key)
                }
                _ => row.range_path(area) == Some(path),
            })
        })
        .unwrap_or_else(|| {
            selection.anchor = Some(path.to_owned());
            end
        });
    let range = start.min(end)..=start.max(end);
    select_file_rows(range.clone().map(|i| rows.row(i)), area, selection);
    // File-to-file ranges still skip folded rows. Directory ranges include whole subtrees.
    if ![start, end]
        .iter()
        .any(|&i| matches!(rows.row(i), FileRow::Directory { .. }))
    {
        return;
    }
    let mut covered = 0;
    for i in range {
        let FileRow::Directory {
            key,
            end: subtree_end,
            ..
        } = rows.row(i)
        else {
            continue;
        };
        if key.area() != area || (i != start && i != end && !key.can_extend()) {
            continue;
        }
        selection.directories.insert(key.clone());
        let first = rows.source_index(i) + 1;
        if first >= covered {
            selection
                .paths
                .extend(
                    rows.rows[first..*subtree_end]
                        .iter()
                        .filter_map(|row| match row {
                            FileRow::File(file, _) => Some(file.path.clone()),
                            _ => None,
                        }),
                );
            covered = *subtree_end;
        }
    }
}

fn select_file_rows<'a>(
    rows: impl Iterator<Item = &'a FileRow>,
    area: Area,
    selection: &mut FileSelection,
) {
    selection.select_area(area);
    selection.directories.clear();
    selection.paths = rows
        .filter_map(|row| row.range_file(area))
        .map(|file| file.path.clone())
        .collect();
}

fn file_targets<'a>(
    rows: &'a [FileRow],
    clicked: &'a Change,
    selection: &FileSelection,
) -> Vec<&'a Change> {
    if selection.area != Some(clicked.area)
        || selection.paths.len() <= 1
        || !selection.paths.contains(&clicked.path)
    {
        return vec![clicked];
    }
    selected_files(rows, selection)
}

fn selected_files<'a>(rows: &'a [FileRow], selection: &FileSelection) -> Vec<&'a Change> {
    // Include selected rows outside the viewport and inside folded directories.
    rows.iter()
        .filter_map(|row| match row {
            FileRow::File(file, _)
                if Some(file.area) == selection.area && selection.paths.contains(&file.path) =>
            {
                Some(file)
            }
            _ => None,
        })
        .collect()
}

fn plain_paths(targets: &[&Change]) -> String {
    targets
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn copy_paths_menu(
    ui: &mut egui::Ui,
    targets: &[&Change],
    details: Option<&crate::git::Details>,
    head: Option<&str>,
    shortcut: bool,
) -> bool {
    if ui.button("复制行号和内容").clicked() {
        ui.ctx()
            .copy_text(versioned_paths(targets.iter().copied(), details, head));
        ui.close_menu();
        return true;
    }
    let mut copy = egui::Button::new("复制路径");
    if shortcut {
        copy = copy.shortcut_text(format!("{MULTI_SELECT_MODIFIER}+C"));
    }
    if ui.add(copy).clicked() {
        ui.ctx().copy_text(plain_paths(targets));
        ui.close_menu();
        return true;
    }
    false
}

fn versioned_paths<'a>(
    files: impl Iterator<Item = &'a Change>,
    details: Option<&crate::git::Details>,
    head: Option<&str>,
) -> String {
    files
        .map(|file| {
            let pair = crate::git::compare(file, details, head);
            let (path, version) = if matches!(pair.right, crate::git::Version::Empty) {
                (pair.left_path, pair.left)
            } else {
                (pair.right_path, pair.right)
            };
            match version.context_label() {
                Some(label) => format!("{path}（版本：{label}）"),
                None => path,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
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

fn tree_indent(depth: usize, rect: Rect) -> f32 {
    (depth as f32 * 14.0).min((rect.width() - 90.0).max(0.0))
}

fn file_name_and_directory(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    path.rsplit_once('/')
        .map_or((path, ""), |(directory, name)| (name, directory))
}

fn file_directory<'a>(
    painter: &egui::Painter,
    directory: &str,
    same_name_directories: impl Iterator<Item = &'a str>,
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
    crate::shortcuts::message_matches(ui, draft);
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
        self.reveal_pane(crate::layout::Pane::Commit);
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
        let section = ui.available_rect_before_wrap();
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
            crate::ui::view_header(ui, |ui| {
                heading(
                    ui,
                    crate::layout::Pane::Commit,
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
                let head = self.state().and_then(|s| s.status.as_ref()?.head.clone());
                let target = self.state().and_then(|s| s.amend_head.clone());
                let mut amend = target.is_some();
                commit_message_box(
                    ui,
                    &mut self.editor,
                    egui::Id::new(COMMIT_MESSAGE_ID),
                    if amend {
                        "留空沿用上一提交说明，或输入新说明…"
                    } else {
                        "写下本次提交的说明…"
                    },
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
                                    && (if amend {
                                        target == head
                                            && (staged > 0 || !self.editor.trim().is_empty())
                                    } else {
                                        staged > 0 && !self.editor.trim().is_empty()
                                    })
                                    && !busy,
                                egui::Button::new(
                                    RichText::new(if amend { "修订提交" } else { "提交" })
                                        .color(colors.accent)
                                        .strong(),
                                ),
                            )
                            .clicked();
                        if ui
                            .add_enabled(
                                !busy && normal_commit && (head.is_some() || amend),
                                egui::Checkbox::new(&mut amend, "修订上一提交"),
                            )
                            .on_hover_text("git commit --amend：用暂存内容或新说明改写上一提交")
                            .changed()
                            && let Some(repo) = active.as_ref().and_then(|r| self.repos.get_mut(r))
                        {
                            repo.amend_head = if amend { head.clone() } else { None };
                        }
                    });
                });
            } else if let Some(details) = &self.details {
                if crate::shortcuts::message_matches(ui, &details.message) {
                    return;
                }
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
            let message = self.editor.trim().to_owned();
            let operation = match self.state().and_then(|s| s.amend_head.clone()) {
                Some(head) => Operation::Amend { head, message },
                None => Operation::Commit(message),
            };
            self.operate(ctx, root, operation);
        }
        paint_copy_sha_toast(ctx, toast_id);
    }

    pub(crate) fn files(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let reveal_conflict = std::mem::take(&mut self.reveal_conflict);
        let colors = theme::palette(ctx);
        let worktree = matches!(self.selection, Selection::Worktree);
        let options_before = self.browser.options;
        if file_toolbar(
            ui,
            &mut self.browser.options,
            &self.file_query,
            worktree,
            true,
        ) && let Some(root) = &self.active
        {
            self.browser.exception_draft = Some(
                self.settings
                    .search_ignore_exceptions
                    .get(root)
                    .map(|paths| paths.join("\n"))
                    .unwrap_or_default(),
            );
        }
        if let Some(draft) = &mut self.browser.exception_draft {
            let mut open = true;
            let mut save = false;
            egui::Window::new("搜索例外路径")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("每行一个仓库相对路径。目录包含其子目录。");
                    ui.add(
                        egui::TextEdit::multiline(draft)
                            .hint_text("例如：Library/Reports")
                            .desired_rows(5),
                    );
                    match crate::git::exception_paths(draft.lines()) {
                        Ok(paths) => {
                            if ui.button("保存").clicked()
                                && let Some(root) = &self.active
                            {
                                if paths.is_empty() {
                                    self.settings.search_ignore_exceptions.remove(root);
                                } else {
                                    self.settings
                                        .search_ignore_exceptions
                                        .insert(root.clone(), paths);
                                }
                                save = true;
                            }
                        }
                        Err(err) => {
                            ui.colored_label(colors.removed.foreground, err.to_string());
                        }
                    }
                });
            if save || !open {
                self.browser.exception_draft = None;
            }
            if save {
                self.save();
            }
        }
        if self.browser.options != options_before {
            self.settings.file_view = self.browser.options;
            self.save();
        }
        if !self.browser.folder.is_empty() {
            let scope = ui
                .button(format!("{}  ×", self.browser.folder))
                .on_hover_text("清除目录范围");
            if scope.clicked() {
                self.browser.set_folder(String::new());
            }
            let mut menu = DirectoryMenu::new(self.active.as_deref());
            scope.context_menu(|ui| menu.show(ui, &self.browser.folder));
            if let Some(action) = menu.action {
                action.run(self, ctx);
            }
        }
        let query_changed = file_search_input(ui, &mut self.file_query, self.browser.options.regex);
        let expanded = !self.file_query.trim().is_empty()
            || self.browser.options.unchanged
            || (worktree && self.browser.options.ignored);
        self.prepare_browser(ctx, expanded);
        if expanded {
            self.browser.progress(ui);
        }
        let collapsed_groups_id = ui
            .id()
            .with(("collapsed-file-groups", !self.file_query.trim().is_empty()));
        if query_changed {
            self.browser.folded_dirs = Default::default();
        }
        if reveal_conflict {
            Arc::make_mut(&mut self.browser.folded_dirs)
                .retain(|dir| dir.group != Some(FileGroup::Conflict));
            ctx.data_mut(|data| {
                data.get_temp_mut_or_default::<Vec<FileGroup>>(collapsed_groups_id)
                    .retain(|group| *group != FileGroup::Conflict);
            });
        }
        let collapsed_groups = ctx
            .data(|data| data.get_temp::<Vec<FileGroup>>(collapsed_groups_id))
            .unwrap_or_default();
        let recursion_changed = self.browser.options.recursive != options_before.recursive;
        self.browser.reveal_directory_selection |= recursion_changed;
        if query_changed
            || (!recursion_changed && !self.browser.options.same_filters_and_sort(options_before))
        {
            self.file_selection.clear();
        }
        self.reset_file_scroll |= query_changed || reveal_conflict;
        let Some(result) = self.file_search(ctx) else {
            if self.active.is_some() {
                ui.spinner();
            }
            return;
        };
        if self.browser.reveal_directory_selection && expanded && self.browser.catalog.is_none() {
            ui.spinner();
            return;
        }
        let visible = self.browser.visibility.rows(
            &result.listing,
            self.browser.search_request,
            &self.browser.folded_dirs,
            &collapsed_groups,
        );
        let mut reveal_row = None;
        if std::mem::take(&mut self.browser.reveal_directory_selection) {
            if let Some((row, file)) =
                directory_selection_target(visible.iter(), &self.file_selection)
            {
                reveal_row = Some(row);
                if self.file_selection.area != Some(file.area)
                    || !self.file_selection.paths.contains(&file.path)
                {
                    self.file_selection.select_single(file);
                }
                if self.file.as_ref() != Some(file) {
                    self.choose_file(ctx, file.clone());
                }
            } else {
                self.file_selection.clear();
                self.clear_diff();
            }
        }
        let listing_changed = self.browser.rendered_request != self.browser.search_request;
        self.browser.rendered_request = self.browser.search_request;
        let state = self.active.as_ref().and_then(|root| self.repos.get(root));
        let actions = FileRows {
            root: self.active.as_deref(),
            settings: &self.settings,
            selection: &mut self.file_selection,
            visible,
            folded_dirs: &mut self.browser.folded_dirs,
            details: self.details.as_ref(),
            head: state
                .and_then(|r| r.status.as_ref())
                .and_then(|s| s.head.as_deref()),
            options: self.browser.options,
            query: &self.file_query,
            folder: &self.browser.folder,
            worktree,
            status: state.and_then(|state| state.status.as_ref()),
            can_update_index: self
                .active
                .as_ref()
                .is_some_and(|r| !self.operations.contains(r)),
            details_busy: self.details_busy,
            status_busy: state.is_some_and(|r| r.status_busy && r.rebase_message.is_none()),
            status_error: state.and_then(|r| r.status_error.as_deref()),
        }
        .show(
            ui,
            &result,
            listing_changed,
            reveal_row,
            std::mem::take(&mut self.reset_file_scroll),
            collapsed_groups_id,
        );
        self.apply_file_actions(ctx, actions, false);
    }

    pub(crate) fn apply_file_actions(
        &mut self,
        ctx: &egui::Context,
        actions: FileActions,
        history: bool,
    ) {
        let FileActions {
            directory,
            launches,
            folder_choice,
            log_path,
            blame,
            chosen,
            operation,
            merge_workbook,
            #[cfg(windows)]
            open,
        } = actions;
        if let Some(action) = directory {
            match action {
                crate::file_browser::DirectoryAction::History(path) if history => {
                    self.show_history_file_log(ctx, path, true)
                }
                other => other.run(self, ctx),
            }
        }
        if let Some(folder) = folder_choice {
            if history {
                if let Some(log) = &mut self.browser.log {
                    log.files.set_folder(folder);
                }
            } else {
                self.browser.set_folder(folder);
            }
        }
        if let Some((pair, old_path)) = blame {
            self.start_blame(ctx, pair, old_path);
        }
        if let Some((path, dir)) = log_path {
            if history {
                self.show_history_file_log(ctx, path, dir);
            } else {
                self.show_path_log(ctx, path, dir);
            }
        }
        if let Some(file) = chosen {
            if history {
                self.select_path_file(ctx, file);
            } else {
                self.choose_file(ctx, file);
            }
        }
        if !launches.is_empty() {
            self.open_files(ctx, launches);
        }
        #[cfg(windows)]
        if let Some(path) = open {
            self.open_conflict_file(&path);
        }
        if let (Some((path, stages)), Some(root)) = (merge_workbook, self.active.clone()) {
            self.open_workbook_merge(ctx, root, path, stages);
        }
        let (Some(operation), Some(root)) = (operation, self.active.clone()) else {
            return;
        };
        match operation {
            Operation::ResolveConflict {
                ref path,
                ref stages,
                choice,
            } => {
                let action = if choice == ConflictChoice::StageDeletion {
                    "文件已从工作树移除。暂存删除并解决这个冲突"
                } else if stages.deletes(choice) {
                    "采用所选版本的删除结果并暂存"
                } else if choice == ConflictChoice::Recreate {
                    "覆盖工作树文件并重建冲突标记"
                } else {
                    "覆盖工作树文件并暂存所选版本"
                };
                self.dialog = Some(Dialog::Operation {
                    root,
                    title: choice.label(),
                    question: format!("{action}？\n{path}"),
                    operation,
                });
            }
            Operation::DeleteFiles { ref paths, mode } => {
                let target = if paths.len() == 1 {
                    format!("「{}」", paths[0])
                } else {
                    format!("这 {} 个文件", paths.len())
                };
                let conflict_selected = self
                    .state()
                    .and_then(|state| state.status.as_ref())
                    .is_some_and(|status| {
                        paths.iter().any(|path| status.conflicts.contains_key(path))
                    });
                let mut question = match mode {
                    DeleteMode::Trash => {
                        format!("将{target}从工作树移到{TRASH_NAME}？暂存区中的版本会保留。")
                    }
                    DeleteMode::Permanent => format!(
                        "永久删除工作树中的{target}？\n文件不会进入{TRASH_NAME}。暂存区中的版本会保留。"
                    ),
                };
                if conflict_selected {
                    question.push_str("\n冲突文件移除后，可用「暂存删除」解决冲突。");
                }
                self.dialog = Some(Dialog::Operation {
                    root,
                    title: mode.label(),
                    question,
                    operation,
                });
            }
            Operation::DiscardFiles { tracked, untracked } => {
                let count = tracked.len() + untracked.len();
                let target = match (tracked.as_slice(), untracked.as_slice()) {
                    ([path], []) | ([], [path]) => format!("「{path}」的改动"),
                    _ => format!("这 {count} 个文件的改动"),
                };
                let mut question = format!("丢弃{target}？");
                if !tracked.is_empty() {
                    question.push_str(&format!(
                        "\n{} 个已跟踪文件将恢复到暂存区中的版本，未暂存改动无法撤销。",
                        tracked.len()
                    ));
                }
                if !untracked.is_empty() {
                    question.push_str(&format!(
                        "\n{} 个未跟踪文件将移到{TRASH_NAME}。",
                        untracked.len()
                    ));
                }
                self.dialog = Some(Dialog::Operation {
                    root,
                    operation: Operation::DiscardFiles { tracked, untracked },
                    title: "丢弃改动",
                    question,
                });
            }
            other => self.operate(ctx, root, other),
        }
    }
}

pub(crate) fn file_toolbar(
    ui: &mut egui::Ui,
    options: &mut crate::file_browser::Options,
    query: &str,
    worktree: bool,
    main: bool,
) -> bool {
    let mut edit_exceptions = false;
    if crate::shortcuts::active(ui, crate::layout::Pane::Files) {
        for (key, value, enabled) in [
            (egui::Key::Num0, &mut options.recursive, true),
            (egui::Key::Num1, &mut options.unchanged, true),
            (egui::Key::Num2, &mut options.untracked, worktree),
            (egui::Key::Num3, &mut options.ignored, worktree),
        ] {
            if enabled && crate::shortcuts::pressed(ui, egui::Modifiers::COMMAND, key) {
                *value = !*value;
            }
        }
    }
    if !main {
        crate::ui::view_menu(ui, |ui| {
            options.display_menu(ui);
        });
    }
    crate::ui::view_header(ui, |ui| {
        if main {
            heading(ui, crate::layout::Pane::Files, "文件", None);
        } else {
            ui.strong("文件");
        }
        ui.toggle_value(&mut options.regex, ".*")
            .on_hover_text("开启正则搜索，关闭后恢复模糊搜索");
        ui.menu_button("筛选", |ui| {
            ui.checkbox(&mut options.recursive, "包含子目录");
            ui.separator();
            ui.add_enabled_ui(worktree, |ui| {
                ui.checkbox(&mut options.untracked, "未跟踪");
                ui.checkbox(&mut options.ignored, "已忽略");
            });
            ui.checkbox(&mut options.unchanged, "未修改");
            ui.separator();
            ui.add_enabled_ui(worktree, |ui| {
                ui.checkbox(&mut options.respect_ignores, "搜索时遵循 .gitignore");
                if ui.button("搜索例外路径…").clicked() {
                    edit_exceptions = true;
                    ui.close_menu();
                }
            });
        });
        ui.menu_button("排序", |ui| {
            use crate::file_browser::Sort::*;
            let fuzzy = options.fuzzy_active(query);
            let sort = if fuzzy {
                &mut options.fuzzy_sort
            } else {
                &mut options.sort
            };
            for (key, label) in [
                (
                    Grouped,
                    if fuzzy {
                        "相关度"
                    } else {
                        "按变更分组"
                    },
                ),
                (Path, "路径"),
                (Name, "文件名"),
                (State, "状态"),
            ] {
                if ui.selectable_value(sort, key, label).clicked() {
                    ui.close_menu();
                }
            }
        });
    });
    edit_exceptions
}
fn file_focus_key() -> egui::Id {
    egui::Id::new("focused-file-control")
}

fn remember_file_focus(ctx: &egui::Context, response: &egui::Response) {
    if response.has_focus() {
        ctx.data_mut(|d| d.insert_temp(file_focus_key(), response.id));
    }
}

fn focus_tree_selection(ctx: &egui::Context, tree_id: egui::Id) {
    ctx.memory_mut(|m| m.request_focus(tree_id));
    ctx.data_mut(|d| d.insert_temp(file_focus_key(), tree_id));
}

pub(crate) fn file_control_focused(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .is_some_and(|id| ctx.data(|d| d.get_temp::<egui::Id>(file_focus_key()) == Some(id)))
}

pub(crate) fn file_search_input(ui: &mut egui::Ui, query: &mut String, regex: bool) -> bool {
    let find = crate::shortcuts::find(ui, crate::layout::Pane::Files);
    let clear = crate::shortcuts::escape(ui, crate::layout::Pane::Files);
    if clear {
        query.clear();
    }
    // Keep keyboard focus in this panel while an index change rebuilds the tree.
    let tree_id = ui.id().with("file-tree-selection");
    if clear
        || (crate::shortcuts::active(ui, crate::layout::Pane::Files)
            && ui
                .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("focus-files-by-key")))
                .unwrap_or(false))
    {
        focus_tree_selection(ui.ctx(), tree_id);
    }
    if ui.memory(|m| m.has_focus(tree_id)) {
        let focus = ui.interact(
            Rect::from_min_size(ui.cursor().min, Vec2::ZERO),
            tree_id,
            Sense::focusable_noninteractive(),
        );
        remember_file_focus(ui.ctx(), &focus);
    }
    let colors = theme::palette(ui.ctx());
    let response = ui
        .add(
            filter_field(
                query,
                RichText::new(if regex {
                    "正则表达式…"
                } else {
                    "模糊搜索…"
                })
                .color(colors.subtle),
            )
            .id(ui.id().with("file-search"))
            .desired_width(f32::INFINITY),
        )
        .on_hover_text(format!("{MULTI_SELECT_MODIFIER}+F 筛选文件"));
    if find {
        response.request_focus();
    }
    remember_file_focus(ui.ctx(), &response);
    response.changed() || clear
}

fn batch_label(label: &str, eligible: usize, total: usize) -> String {
    if total <= 1 {
        label.to_owned()
    } else if eligible == total {
        format!("{label} ({eligible})")
    } else {
        format!("{label} ({eligible}/{total})")
    }
}

fn local_targets(
    response: &egui::Response,
    root: &std::path::Path,
    targets: &[&Change],
    listing_changed: bool,
) -> Arc<crate::desktop::LocalTargets> {
    // Only probe the filesystem once per menu, even when hovering over a submenu.
    let cache = egui::Id::new("file-menu-local-targets");
    let key = targets
        .iter()
        .fold(response.id, |id, file| id.with(&file.path));
    if !response.secondary_clicked()
        && !listing_changed
        && let Some((cached_key, local)) = response
            .ctx
            .data(|data| data.get_temp::<(egui::Id, Arc<crate::desktop::LocalTargets>)>(cache))
        && cached_key == key
    {
        return local;
    }
    let local = Arc::new(crate::desktop::LocalTargets::collect(
        targets.iter().map(|file| root.join(&file.path)),
    ));
    response
        .ctx
        .data_mut(|data| data.insert_temp(cache, (key, local.clone())));
    local
}

fn open_menu(
    ui: &mut egui::Ui,
    local: &crate::desktop::LocalTargets,
    total: usize,
    launches: &mut Vec<FileOpen>,
) {
    use crate::desktop_apps::{Installed, installed, preferred};
    let file_count = local.files.len();
    let folder_count = local.folders.len();
    let folder_label = |label: &str| {
        if total > 1 {
            format!("{label} ({folder_count} 个目录)")
        } else {
            label.to_owned()
        }
    };
    let open = |ui: &mut egui::Ui,
                label: &str,
                app: Option<&'static Installed>,
                jobs: &mut Vec<FileOpen>| {
        let terminal = app.is_some_and(|app| app.app.is_terminal());
        let (enabled, text) = if terminal {
            (folder_count > 0, folder_label(label))
        } else {
            (file_count > 0, batch_label(label, file_count, total))
        };
        let response = ui.add_enabled(enabled, egui::Button::new(text));
        if response.clicked() {
            match app {
                Some(app) if terminal => jobs.extend(
                    local
                        .folders
                        .keys()
                        .cloned()
                        .map(|path| FileOpen::App(app, path)),
                ),
                Some(app) => jobs.extend(
                    local
                        .files
                        .iter()
                        .cloned()
                        .map(|path| FileOpen::App(app, path)),
                ),
                None => jobs.extend(local.files.iter().cloned().map(FileOpen::Default)),
            }
            ui.close_menu();
        }
        response
    };
    let manager = |ui: &mut egui::Ui, label: &str, jobs: &mut Vec<FileOpen>| {
        if ui
            .add_enabled(folder_count > 0, egui::Button::new(folder_label(label)))
            .on_hover_text("在文件管理器中定位工作树路径")
            .on_disabled_hover_text("工作树中没有此路径或其父目录")
            .clicked()
        {
            jobs.extend(
                local
                    .folders
                    .iter()
                    .map(|(dir, files)| FileOpen::Folder(dir.clone(), files.clone())),
            );
            ui.close_menu();
        }
    };
    open(ui, "打开", None, launches)
        .on_hover_text("用默认应用打开工作树中的文件")
        .on_disabled_hover_text("工作树中没有此文件");
    let apps = installed();
    if let Some(kind) = local.files.first().and_then(|path| preferred(path))
        && let Some(app) = apps.iter().find(|app| app.app == kind)
        && local
            .files
            .iter()
            .skip(1)
            .all(|path| preferred(path) == Some(kind))
    {
        open(
            ui,
            &format!("用 {} 打开", app.app.name()),
            Some(app),
            launches,
        );
    }
    ui.menu_button("打开方式", |ui| {
        for app in apps {
            open(ui, app.app.name(), Some(app), launches);
        }
        ui.separator();
        open(ui, "默认应用", None, launches);
        manager(ui, "文件管理器", launches);
    });
    manager(ui, "打开文件管理器", launches);
}

#[derive(Default)]
pub(crate) struct FileActions {
    pub directory: Option<crate::file_browser::DirectoryAction>,
    launches: Vec<FileOpen>,
    pub folder_choice: Option<String>,
    log_path: Option<(String, bool)>,
    blame: Option<(crate::git::Compare, Option<String>)>,
    pub chosen: Option<Change>,
    operation: Option<Operation>,
    merge_workbook: Option<(String, ConflictStages)>,
    #[cfg(windows)]
    open: Option<String>,
}

pub(crate) struct FileRows<'a> {
    pub root: Option<&'a std::path::Path>,
    pub settings: &'a crate::settings::Settings,
    pub selection: &'a mut FileSelection,
    pub visible: VisibleRows<'a>,
    pub folded_dirs: &'a mut FoldedDirectories,
    pub details: Option<&'a crate::git::Details>,
    pub head: Option<&'a str>,
    pub options: crate::file_browser::Options,
    pub query: &'a str,
    pub folder: &'a str,
    pub worktree: bool,
    pub status: Option<&'a crate::git::Status>,
    pub can_update_index: bool,
    pub details_busy: bool,
    pub status_busy: bool,
    pub status_error: Option<&'a str>,
}
#[derive(Clone, Copy)]
enum FileCommand {
    ToggleStage,
    Discard,
    Delete(DeleteMode),
}

fn file_write_shortcut(input: &mut egui::InputState, area: Area) -> Option<FileCommand> {
    let (index, command) = input.events.iter().enumerate().find_map(|(index, event)| {
        let egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        if *key == egui::Key::Delete && modifiers.is_none() {
            return Some((index, FileCommand::Delete(DeleteMode::Trash)));
        }
        if area == Area::Staged
            && *key == egui::Key::T
            && modifiers.matches_exact(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)
        {
            return Some((index, FileCommand::ToggleStage));
        }
        if !modifiers.matches_exact(egui::Modifiers::COMMAND) {
            return None;
        }
        let command = match key {
            egui::Key::Z => FileCommand::Discard,
            egui::Key::D => FileCommand::Delete(DeleteMode::Trash),
            egui::Key::T => FileCommand::ToggleStage,
            _ => return None,
        };
        Some((index, command))
    })?;
    input.events.remove(index);
    Some(command)
}

fn file_shortcuts(
    ctx: &egui::Context,
    rows: &[FileRow],
    selection: &FileSelection,
    area: Area,
    can_write: bool,
) -> Option<FileCommand> {
    if selection.area == Some(area) && !selection.paths.is_empty() {
        if ctx.input_mut(|i| {
            i.events.contains(&egui::Event::Copy)
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::C)
        }) {
            ctx.copy_text(plain_paths(&selected_files(rows, selection)));
        } else if can_write {
            return ctx.input_mut(|i| file_write_shortcut(i, area));
        }
    }
    None
}

fn file_write_menu(
    ui: &mut egui::Ui,
    targets: &[&Change],
    clicked: Option<&Change>,
    enabled: bool,
    status: Option<&crate::git::Status>,
) -> Option<FileCommand> {
    let first = *targets.first()?;
    if first.area == Area::Commit {
        return None;
    }
    let count = targets.len();
    let button = |ui: &mut egui::Ui, label: String, key: &str, allowed| {
        let mut button = egui::Button::new(label);
        if clicked.is_some() && !key.is_empty() {
            button = button.shortcut_text(format!("{MULTI_SELECT_MODIFIER}+{key}"));
        }
        let pressed = ui.add_enabled(enabled && allowed, button).clicked();
        if pressed {
            ui.close_menu();
        }
        pressed
    };
    let deletable = |file: &Change| deletable_row(file, status);
    if count > 1 || clicked.is_none_or(deletable) {
        let allowed = targets.iter().copied().all(deletable);
        for (mode, key) in [(DeleteMode::Trash, "D"), (DeleteMode::Permanent, "")] {
            let label = if clicked.is_none() {
                match mode {
                    DeleteMode::Trash => format!("移到{TRASH_NAME}：目录内文件 ({count})…"),
                    DeleteMode::Permanent => format!("永久删除目录内文件 ({count})…"),
                }
            } else {
                batch_label(mode.label(), count, count)
            };
            if button(ui, label, key, allowed) {
                return Some(FileCommand::Delete(mode));
            }
        }
    }
    let index_count = targets.iter().filter(|file| !file.browse_only()).count();
    if index_count > 0 {
        let missing = count == 1 && missing_conflict(first, status).is_some();
        let label = match clicked {
            _ if missing => ConflictChoice::StageDeletion.label().into(),
            None if first.area == Area::Staged => format!("取消暂存目录内文件 ({index_count})"),
            None => format!("暂存目录内文件 ({index_count})"),
            Some(_) if count > 1 => index_batch_label(first.area, index_count),
            Some(file) if file.area == Area::Staged => "取消暂存".into(),
            Some(file) if file.code == 'U' => "暂存解决结果".into(),
            Some(_) => "暂存".into(),
        };
        if button(
            ui,
            label,
            if first.area == Area::Staged {
                "Shift+T"
            } else {
                "T"
            },
            true,
        ) {
            return Some(FileCommand::ToggleStage);
        }
    }
    let discard_count = targets.iter().filter(|file| file.can_discard()).count();
    if discard_count > 0 {
        let label = if clicked.is_none() {
            format!("丢弃目录内改动 ({discard_count})…")
        } else if count > 1 {
            format!("丢弃所选改动 ({discard_count})…")
        } else {
            "丢弃改动…".into()
        };
        if button(ui, label, "Z", true) {
            return Some(FileCommand::Discard);
        }
    }
    None
}

impl FileCommand {
    fn operation(
        self,
        targets: &[&Change],
        status: Option<&crate::git::Status>,
    ) -> Option<Operation> {
        let first = *targets.first()?;
        if first.area == Area::Commit {
            return None;
        }
        if targets.len() == 1
            && matches!(self, Self::ToggleStage | Self::Delete(_))
            && let Some(stages) = missing_conflict(first, status)
        {
            return Some(Operation::ResolveConflict {
                path: first.path.clone(),
                stages: stages.clone(),
                choice: ConflictChoice::StageDeletion,
            });
        }
        match self {
            Self::ToggleStage if targets.len() == 1 => first.index_operation(),
            Self::ToggleStage => batch_index_operation(first.area, targets.iter().copied()),
            Self::Discard => {
                let (untracked, tracked): (Vec<_>, Vec<_>) = targets
                    .iter()
                    .copied()
                    .filter(|file| file.can_discard())
                    .partition(|file| file.can_move_to_trash());
                (!tracked.is_empty() || !untracked.is_empty()).then(|| Operation::DiscardFiles {
                    tracked: tracked.into_iter().map(|file| file.path.clone()).collect(),
                    untracked: untracked
                        .into_iter()
                        .map(|file| file.path.clone())
                        .collect(),
                })
            }
            Self::Delete(mode) if targets.iter().all(|file| deletable_row(file, status)) => {
                Some(Operation::DeleteFiles {
                    paths: targets.iter().map(|file| file.path.clone()).collect(),
                    mode,
                })
            }
            Self::Delete(_) => None,
        }
    }
}

fn missing_conflict<'a>(
    file: &Change,
    status: Option<&'a crate::git::Status>,
) -> Option<&'a ConflictStages> {
    status
        .and_then(|status| status.conflicts.get(&file.path))
        .filter(|stages| !file.is_gitlink() && stages.worktree_missing())
}

fn deletable_row(file: &Change, status: Option<&crate::git::Status>) -> bool {
    file.area != Area::Commit
        && !file.is_gitlink()
        && file.code != 'D'
        && !file.path.ends_with('/')
        && missing_conflict(file, status).is_none()
}

impl FileRows<'_> {
    pub fn show(
        self,
        ui: &mut egui::Ui,
        result: &crate::file_browser::SearchResult,
        listing_changed: bool,
        reveal_row: Option<usize>,
        reset_scroll: bool,
        collapsed_groups_id: egui::Id,
    ) -> FileActions {
        let Self {
            root,
            settings,
            selection,
            visible: entries,
            folded_dirs,
            details,
            head,
            options,
            query,
            folder,
            worktree,
            can_update_index,
            status,
            details_busy,
            status_busy,
            status_error,
        } = self;
        let ctx = ui.ctx().clone();
        let colors = theme::palette(&ctx);
        let listing = &result.listing;
        let files = listing.files.as_slice();
        let mut directory_menu = DirectoryMenu::new(root);
        let mut log_path = None;
        let mut blame = None;
        let mut launches = Vec::new();
        let mut folder_choice = None;
        let mut chosen = None;
        let external = |file: &Change, tool: &crate::settings::Tool| {
            FileOpen::Compare(Box::new((
                tool.clone(),
                crate::git::compare_status(file, details, status),
            )))
        };
        #[cfg(windows)]
        let mut open = None;
        let mut operation = None;
        let shortcuts = crate::shortcuts::active(ui, crate::layout::Pane::Files);
        let tree_id = ui.id().with("file-tree-selection");
        let can_update_index = can_update_index && selection.index_request.is_none();
        let mut merge_workbook = None;
        let mut select_all = None;
        let mut select_all_anchor = None;
        if listing_changed
            && selection.index_request.is_none()
            && let Some(area) = selection.area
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
            selection.prune_directories(files);
        }
        if shortcuts && !crate::shortcuts::editing(ui) && !selection.paths.is_empty() {
            use crate::shortcuts::pressed;
            use egui::{Key, Modifiers};
            let history = pressed(ui, Modifiers::COMMAND, Key::L);
            let trace = pressed(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
            let relative = pressed(ui, Modifiers::ALT | Modifiers::SHIFT, Key::Insert);
            let absolute = pressed(ui, Modifiers::ALT, Key::Insert);
            if history || trace || relative || absolute {
                let targets = selected_files(&listing.rows, selection);
                if history && selection.directories.len() == 1 {
                    if let Some(dir) = selection.directories.first() {
                        log_path = Some((dir.path.clone(), true));
                    }
                } else if (history || trace) && selection.directories.is_empty() {
                    let target = targets
                        .iter()
                        .copied()
                        .find(|file| selection.anchor.as_ref() == Some(&file.path))
                        .or_else(|| targets.first().copied());
                    if let Some(file) = target {
                        if history {
                            log_path = Some((file.path.clone(), false));
                        } else if !file.is_gitlink() && !file.path.ends_with('/') {
                            blame = Some((
                                crate::git::compare(file, details, head),
                                file.old_path.clone(),
                            ));
                        }
                    }
                } else if relative && !targets.is_empty() {
                    ctx.copy_text(plain_paths(&targets));
                } else if absolute
                    && !targets.is_empty()
                    && let Some(root) = root
                {
                    ctx.copy_text(
                        targets
                            .iter()
                            .map(|file| {
                                root.join(&file.path)
                                    .display()
                                    .to_string()
                                    .replace('/', std::path::MAIN_SEPARATOR_STR)
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
            }
        }
        if let Some(area) = selection.area
            && shortcuts
            && ctx.memory(|m| {
                m.has_focus(tree_id) && m.allows_interaction(ui.layer_id()) && !m.any_popup_open()
            })
        {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
                && selection.directories.iter().all(DirectoryKey::can_extend)
            {
                select_all = Some(area);
            } else if let Some(command) = file_shortcuts(
                &ctx,
                &listing.rows,
                selection,
                area,
                worktree && can_update_index,
            ) {
                operation = command.operation(&selected_files(&listing.rows, selection), status);
            }
        }
        ui.horizontal(|ui| {
            ui.small(format!("{} 项", files.len()));
            if worktree && status_busy {
                ui.spinner();
            }
            if selection.paths.len() > 1 || !selection.directories.is_empty() {
                ui.colored_label(colors.muted, format!("已选 {} 项", selection.paths.len()));
            }
        });

        if worktree && let Some(error) = status_error {
            ui.colored_label(colors.removed.foreground, error);
        }
        if let Some(error) = result.error.as_deref() {
            ui.colored_label(
                colors.removed.foreground,
                format!("无效的正则表达式：{error}"),
            );
        } else if entries.len() == 0 {
            if !query.is_empty()
                || !folder.is_empty()
                || options
                    != (crate::file_browser::Options {
                        tree: options.tree,
                        ..Default::default()
                    })
            {
                ui.label(
                    RichText::new("未找到匹配的文件")
                        .color(colors.muted)
                        .small(),
                );
            } else if !status_busy && !details_busy {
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
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let row_height = if options.tree {
                FILE_TREE_ROW_HEIGHT
            } else {
                ROW
            };
            let group_inset = if options.tree {
                2.0
            } else {
                FILE_GROUP_VERTICAL_INSET
            };
            let list = egui::ScrollArea::vertical().id_salt(("file-list", details_busy));
            let list = if let Some(row) = reveal_row {
                list.vertical_scroll_offset(row as f32 * row_height)
            } else if reset_scroll {
                list.vertical_scroll_offset(0.0)
            } else {
                list
            };
            list.auto_shrink([false, false]).show_rows(
                ui,
                row_height,
                entries.len(),
                |ui, visible| {
                    let name_font = FontId::proportional(13.0);
                    let code_font = FontId::monospace(12.0);
                    let baseline_offset = centered_baseline(ui.painter(), name_font.clone());
                    for index in visible {
                        let (_, rect) =
                            ui.allocate_space(Vec2::new(ui.available_width(), row_height));
                        let painter = ui.painter();
                        let right = rect.right() - FILE_RIGHT_INSET;
                        let baseline = rect.center().y + baseline_offset;
                        let (file, depth) = match entries.row(index) {
                            FileRow::Group {
                                name, group, count, ..
                            } => {
                                let response = ui
                                    .interact(
                                        rect,
                                        collapsed_groups_id
                                            .with((name, entries.source_index(index))),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::CollapsingHeader,
                                        ui.is_enabled(),
                                        name,
                                    )
                                });
                                let collapsed = ctx
                                    .data(|data| {
                                        data.get_temp::<Vec<FileGroup>>(collapsed_groups_id)
                                    })
                                    .is_some_and(|groups| groups.contains(group));
                                if response.clicked() {
                                    ctx.data_mut(|data| {
                                        let groups = data
                                            .get_temp_mut_or_default::<Vec<FileGroup>>(
                                                collapsed_groups_id,
                                            );
                                        if collapsed {
                                            groups.retain(|entry| entry != group);
                                        } else {
                                            groups.push(*group);
                                        }
                                    });
                                    ctx.request_repaint();
                                }
                                let fill = if response.hovered() || response.has_focus() {
                                    colors.hover
                                } else {
                                    colors.control
                                };
                                let background = rect.shrink2(Vec2::new(0.0, group_inset));
                                painter.rect_filled(background, 4.0, fill);
                                let marker = painter.layout_no_wrap(
                                    if collapsed { "+" } else { "-" }.to_owned(),
                                    code_font.clone(),
                                    colors.muted,
                                );
                                let title = painter.layout_no_wrap(
                                    (*name).to_owned(),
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
                            FileRow::Directory {
                                key, label, depth, ..
                            } => {
                                let folded = folded_dirs.contains(key);
                                let response = ui.interact(
                                    rect,
                                    ui.id()
                                        .with(("file-dir", root, key.group, &key.path, key.run)),
                                    Sense::click(),
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::CollapsingHeader,
                                        ui.is_enabled(),
                                        label.as_str(),
                                    )
                                });
                                let inset = tree_indent(*depth, rect);
                                let center =
                                    egui::pos2(rect.left() + inset + 10.0, rect.center().y);
                                if response.clicked() {
                                    let modifiers = click_modifiers(&response);
                                    if response
                                        .interact_pointer_pos()
                                        .is_some_and(|p| p.x < center.x + 10.0)
                                    {
                                        let dirs = Arc::make_mut(folded_dirs);
                                        if folded {
                                            dirs.remove(key);
                                        } else {
                                            dirs.insert(key.clone());
                                        }
                                    } else if modifiers.shift {
                                        select_file_range(&entries, index, key.area(), selection);
                                    } else {
                                        selection.select_directory(key, files, modifiers.command);
                                    }
                                    if !selection.directories.is_empty() {
                                        focus_tree_selection(&ctx, tree_id);
                                    }
                                    ctx.request_repaint();
                                }
                                let selected = selection.directory_selected(key);
                                if selected {
                                    painter.rect_filled(rect, 4.0, colors.selection);
                                } else if response.hovered() || response.has_focus() {
                                    painter.rect_filled(rect, 4.0, colors.hover);
                                }
                                let mut icon = response.clone();
                                icon.rect = Rect::from_center_size(center, Vec2::splat(12.0));
                                egui::collapsing_header::paint_default_icon(
                                    ui,
                                    if folded { 0.0 } else { 1.0 },
                                    &icon,
                                );
                                let painter = ui.painter();
                                let x = rect.left() + inset + FILE_NAME_INSET;
                                let label = fit_line(
                                    painter,
                                    label.clone(),
                                    name_font.clone(),
                                    colors.text,
                                    (right - x).max(0.0),
                                );
                                paint_baseline(painter, x, baseline, label, colors.text);
                                response.on_hover_text(&key.path).context_menu(|ui| {
                                    directory_menu.show(ui, &key.path);
                                    let targets = if selected {
                                        selected_files(&listing.rows, selection)
                                    } else {
                                        key.descendants(files).collect()
                                    };
                                    if copy_paths_menu(ui, &targets, details, head, selected)
                                        && selected
                                    {
                                        focus_tree_selection(&ctx, tree_id);
                                    }
                                    if worktree {
                                        ui.separator();
                                        if let Some(command) = file_write_menu(
                                            ui,
                                            &targets,
                                            targets.first().copied().filter(|_| selected),
                                            can_update_index,
                                            status,
                                        ) {
                                            operation = command.operation(&targets, status);
                                            if selected {
                                                focus_tree_selection(&ctx, tree_id);
                                            }
                                        }
                                    }

                                    ui.separator();
                                    if ui.button("折叠全部").clicked() {
                                        key.fold_subtree(files, folded_dirs);
                                        ui.close_menu();
                                    }
                                    if ui.button("展开全部").clicked() {
                                        key.expand_subtree(folded_dirs);
                                        ui.close_menu();
                                    }
                                });
                                continue;
                            }
                            FileRow::File(file, depth) => (file, *depth),
                        };
                        let row_id = ui.id().with((root, &file.path, file.area));
                        let response = ui.interact(rect, row_id, Sense::click());
                        let area = file.area;
                        let can_extend = entries.row(index).range_file(area).is_some();
                        if can_extend
                            && shortcuts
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
                        let mut command = None;
                        if shortcuts
                            && response.has_focus()
                            && ctx.memory(|m| {
                                m.allows_interaction(response.layer_id) && !m.any_popup_open()
                            })
                        {
                            command = file_shortcuts(
                                &ctx,
                                &listing.rows,
                                selection,
                                area,
                                worktree && is_selected && can_update_index,
                            );
                        }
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
                            '=' | '!' => colors.muted,
                            'A' | '?' => colors.added.foreground,
                            'D' => colors.removed.foreground,
                            'U' => colors.warning,
                            'R' => colors.accent,
                            _ => colors.warning,
                        };
                        let code =
                            painter.layout_no_wrap(file.code.to_string(), code_font.clone(), color);
                        let inset = tree_indent(depth, rect);
                        paint_baseline(painter, rect.left() + inset + 6.0, baseline, code, color);
                        let missing_conflict = missing_conflict(file, status);
                        let worktree_deleted = missing_conflict.is_some()
                            || (worktree && area == Area::Unstaged && file.code == 'D');
                        let name_color = match (file.code, area) {
                            ('U', _) => colors.removed.foreground,
                            (_, Area::Staged) => colors.added.foreground,
                            _ => colors.text,
                        };
                        let name_x = rect.left() + inset + FILE_NAME_INSET;
                        let mut right = right;
                        if worktree_deleted {
                            let status_width = ((right - name_x - FILE_COLUMN_GAP) * 0.55).max(0.0);
                            let full = painter.layout_no_wrap(
                                "工作树已删除".into(),
                                name_font.clone(),
                                colors.warning,
                            );
                            let marker = if full.size().x <= status_width {
                                full
                            } else {
                                fit_line(
                                    painter,
                                    "已删除".into(),
                                    name_font.clone(),
                                    colors.warning,
                                    status_width,
                                )
                            };
                            let x = right - marker.size().x;
                            paint_baseline(painter, x, baseline, marker, colors.warning);
                            right = (x - FILE_COLUMN_GAP).max(name_x);
                        }
                        let (short, directory) = file_name_and_directory(&file.path);
                        let label = if file.is_gitlink() {
                            format!("{short} · Gitlink")
                        } else {
                            short.to_owned()
                        };
                        let label = if worktree
                            && !options.tree
                            && options.active_sort(query) != crate::file_browser::Sort::Grouped
                            && area == Area::Staged
                        {
                            format!("{label} · 已暂存")
                        } else {
                            label
                        };
                        let mut name_width = (right - name_x).max(0.0);
                        if !options.tree && !directory.is_empty() {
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
                                listing.directories[short]
                                    .iter()
                                    .map(|i| file_name_and_directory(&files[*i].path).1),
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
                            let target = Rect::from_min_max(
                                egui::pos2(right - directory_size, rect.top()),
                                egui::pos2(right, rect.bottom()),
                            );
                            let directory_response = ui
                                .interact(target, row_id.with("directory"), Sense::click())
                                .on_hover_text(directory);
                            if directory_response.clicked() {
                                folder_choice = Some(directory.to_owned());
                            }
                            directory_response.context_menu(|ui| {
                                directory_menu.show(ui, directory);
                            });
                            name_width = text_width - directory_size;
                        }
                        let name =
                            fit_line(painter, label, name_font.clone(), name_color, name_width);
                        paint_baseline(painter, name_x, baseline, name, name_color);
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
                                } else {
                                    selection.prune_directories(files);
                                }
                            } else {
                                selection.select_single(file);
                                chosen = Some(file.clone());
                            }
                            if !selection.directories.is_empty() {
                                focus_tree_selection(&ctx, tree_id);
                            }
                            if response.double_clicked()
                                && !toggle_selection
                                && !extend_range
                                && let Some(tool) = settings.matching_tool(&file.path)
                            {
                                launches.push(external(file, tool));
                            }
                            ctx.request_repaint();
                        }
                        remember_file_focus(&ctx, &response);
                        response.context_menu(|ui| {
                            let targets = file_targets(&listing.rows, file, selection);
                            if let Some(root) = root {
                                let local =
                                    local_targets(&response, root, &targets, listing_changed);
                                open_menu(ui, &local, targets.len(), &mut launches);
                                ui.separator();
                            }
                            if can_extend && ui.button(file_select_all_label(area)).clicked() {
                                select_all = Some(area);
                                select_all_anchor = Some(file.path.clone());
                                response.request_focus();
                                ui.close_menu();
                            }
                            let history_label = if targets.len() > 1 {
                                "查看此文件的历史"
                            } else {
                                "查看历史"
                            };
                            if ui
                                .add(
                                    egui::Button::new(history_label)
                                        .shortcut_text(format!("{MULTI_SELECT_MODIFIER}+L")),
                                )
                                .clicked()
                            {
                                log_path = Some((file.path.clone(), false));
                                ui.close_menu();
                            }
                            if !file.is_gitlink()
                                && !file.path.ends_with('/')
                                && ui
                                    .add(
                                        egui::Button::new("逐行追溯 (Blame)").shortcut_text(
                                            format!("{MULTI_SELECT_MODIFIER}+Shift+L"),
                                        ),
                                    )
                                    .on_hover_text("查看此文件每一行的提交、作者和日期")
                                    .clicked()
                            {
                                blame = Some((
                                    crate::git::compare(file, details, head),
                                    file.old_path.clone(),
                                ));
                                ui.close_menu();
                            }
                            if !directory.is_empty() {
                                ui.menu_button(format!("目录 · {directory}"), |ui| {
                                    if ui.button("仅显示此目录").clicked() {
                                        folder_choice = Some(directory.to_owned());
                                        ui.close_menu();
                                    }
                                    directory_menu.show(ui, directory);
                                });
                            }
                            if copy_paths_menu(ui, &targets, details, head, true)
                                && is_selected
                                && !selection.directories.is_empty()
                            {
                                focus_tree_selection(&ctx, tree_id);
                            }
                            if worktree
                                && file.code == 'U'
                                && !file.is_gitlink()
                                && let Some(stages) =
                                    status.and_then(|status| status.conflicts.get(&file.path))
                            {
                                ui.separator();
                                if targets.len() > 1 {
                                    ui.weak("仅处理右键文件的冲突");
                                }
                                if crate::workbook_merge::supported_path(&file.path)
                                    && ui
                                        .add_enabled(
                                            can_update_index && stages.workbook(),
                                            egui::Button::new("合并 Luban 工作簿…"),
                                        )
                                        .clicked()
                                {
                                    merge_workbook = Some((file.path.clone(), stages.clone()));
                                    ui.close_menu();
                                }
                                for choice in [
                                    ConflictChoice::Ours,
                                    ConflictChoice::Theirs,
                                    ConflictChoice::Base,
                                    ConflictChoice::Recreate,
                                ] {
                                    if choice == ConflictChoice::Recreate
                                        && crate::diff::is_workbook(&file.path)
                                    {
                                        continue;
                                    }
                                    let label = if stages.deletes(choice) && stages.supports(choice)
                                    {
                                        format!("{} · 删除文件", choice.label())
                                    } else {
                                        choice.label().to_owned()
                                    };
                                    if ui
                                        .add_enabled(
                                            can_update_index && stages.supports(choice),
                                            egui::Button::new(label),
                                        )
                                        .clicked()
                                    {
                                        operation = Some(Operation::ResolveConflict {
                                            path: file.path.clone(),
                                            stages: stages.clone(),
                                            choice,
                                        });
                                        ui.close_menu();
                                    }
                                }
                            }
                            #[cfg(windows)]
                            if worktree
                                && file.code == 'U'
                                && !file.is_gitlink()
                                && missing_conflict.is_none()
                                && !crate::diff::is_workbook(&file.path)
                                && ui.button("在记事本打开工作树文件").clicked()
                            {
                                open = Some(file.path.clone());
                                ui.close_menu();
                            }
                            if worktree && targets.len() > 1 && file.code == 'U' {
                                ui.separator();
                            }
                            if worktree
                                && let Some(action) = file_write_menu(
                                    ui,
                                    &targets,
                                    Some(file),
                                    can_update_index,
                                    status,
                                )
                            {
                                operation = action.operation(&targets, status);
                                if is_selected && !selection.directories.is_empty() {
                                    focus_tree_selection(&ctx, tree_id);
                                }
                            }
                            let mut matching_tool = settings.tool_matcher();
                            let matches: Vec<_> = targets
                                .iter()
                                .filter_map(|file| {
                                    matching_tool(&file.path).map(|tool| (*file, tool))
                                })
                                .collect();
                            if !matches.is_empty()
                                && ui
                                    .button(batch_label(
                                        "用外部工具比较",
                                        matches.len(),
                                        targets.len(),
                                    ))
                                    .clicked()
                            {
                                if targets.len() == 1 {
                                    chosen = Some(file.clone());
                                }
                                launches.extend(
                                    matches.into_iter().map(|(file, tool)| external(file, tool)),
                                );
                                ui.close_menu();
                            }
                        });
                        if let Some(action) = command {
                            operation = action
                                .operation(&file_targets(&listing.rows, file, selection), status);
                        }
                        let mut tooltip = if let Some(old) = &file.old_path {
                            format!("{old}  →  {}", file.path)
                        } else {
                            file.path.clone()
                        };
                        if missing_conflict.is_some() {
                            tooltip.push_str("\n工作树已删除，冲突未解决");
                        } else if worktree_deleted {
                            tooltip.push_str("\n工作树已删除");
                        } else if file.code == 'U' {
                            tooltip.push_str("\n冲突未解决");
                        } else if area == Area::Staged {
                            tooltip.push_str("\n已暂存");
                        }
                        tooltip.push_str(&format!("\n{MULTI_SELECT_MODIFIER} + 单击切换选择"));
                        if can_extend {
                            tooltip.push_str(&format!(
                                "\nShift + 单击选择范围\n{MULTI_SELECT_MODIFIER} + A {}",
                                file_select_all_label(area)
                            ));
                        }
                        response.on_hover_text(tooltip);
                    }
                },
            );
        });
        if let Some(area) = select_all {
            select_file_rows(entries.iter(), area, selection);
            if let Some(anchor) = select_all_anchor {
                selection.anchor = Some(anchor);
            }
            ctx.request_repaint();
        }
        FileActions {
            directory: directory_menu.action,
            launches,
            folder_choice,
            log_path,
            blame,
            chosen,
            operation,
            merge_workbook,
            #[cfg(windows)]
            open,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected_index_operation(files: &[Change], selection: &FileSelection) -> Option<Operation> {
        batch_index_operation(
            selection.area?,
            files
                .iter()
                .filter(|file| selection.paths.contains(&file.path)),
        )
    }

    fn file_rows(
        files: &[Change],
        grouped: bool,
        query: &str,
        collapsed: &[FileGroup],
    ) -> Vec<FileRow> {
        let listing = crate::file_browser::SearchKey {
            query: query.into(),
            folder: String::new(),
            options: Default::default(),
            grouped,
        }
        .search(&crate::file_browser::Paths::new(files, &[]), || false)
        .unwrap()
        .listing;
        RowVisibility::default()
            .rows(&listing, 1, &Default::default(), collapsed)
            .iter()
            .cloned()
            .collect()
    }

    fn visible_tree(
        files: &[Change],
        grouped: bool,
        folder: &str,
        folded: &FoldedDirectories,
    ) -> Vec<FileRow> {
        let listing = FileListing {
            rows: listing_rows(files, grouped, true, folder),
            files: Arc::new(files.to_vec()),
            directories: Default::default(),
        };
        RowVisibility::default()
            .rows(&listing, 1, folded, &[])
            .iter()
            .cloned()
            .collect()
    }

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
    fn fuzzy_tree_keeps_exact_names_first_across_worktree_groups() {
        let mut exact = change("z/IMG_VS.PNG", Area::Unstaged);
        exact.code = '=';
        let files = [
            change("a/img_vs.png.meta", Area::Staged),
            exact,
            change("b/img_vs.png", Area::Staged),
        ];
        let mut key = crate::file_browser::SearchKey {
            query: "img_vs.png".into(),
            folder: String::new(),
            grouped: true,
            options: crate::file_browser::Options {
                tree: true,
                ..Default::default()
            },
        };
        let paths = crate::file_browser::Paths::new(&files, &[]);
        let order = |key: &crate::file_browser::SearchKey| {
            key.search(&paths, || false)
                .unwrap()
                .listing
                .rows
                .into_iter()
                .filter_map(|row| match row {
                    FileRow::File(file, _) => Some(file.path),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            order(&key),
            ["b/img_vs.png", "z/IMG_VS.PNG", "a/img_vs.png.meta"]
        );
        key.options.tree = false;
        assert_eq!(
            order(&key),
            ["b/img_vs.png", "z/IMG_VS.PNG", "a/img_vs.png.meta"]
        );
        key.options.tree = true;
        key.query.clear();
        assert_eq!(order(&key), ["a/img_vs.png.meta", "b/img_vs.png"]);
    }

    #[test]
    fn ranked_directory_runs_fold_and_select_independently() {
        let files = [
            "scope/a/img_vs.png",
            "scope/b/img_vs.png",
            "scope/a/img_vs.png.meta",
            "scope/a/img_vs_bg.png",
        ]
        .map(|path| change(path, Area::Commit));
        let rows = ranked_rows(&files, false, true, "scope");
        let [
            FileRow::Directory {
                key: first, label, ..
            },
            FileRow::File(_, 1),
            FileRow::Directory { label: middle, .. },
            FileRow::File(_, 1),
            FileRow::Directory { key: last, .. },
            FileRow::File(_, 1),
            FileRow::File(_, 1),
        ] = rows.as_slice()
        else {
            panic!("expected three runs")
        };
        assert_eq!((label.as_str(), middle.as_str()), ("a", "b"));
        let mut selection = FileSelection::default();
        selection.select_directory(last, &files, false);
        assert_eq!(
            selection.paths,
            BTreeSet::from([files[2].path.clone(), files[3].path.clone()])
        );
        assert!(!selection.directory_selected(first));
        selection.select_directory(first, &files, true);
        selection.select_directory(first, &files, true);
        assert!(!selection.directory_selected(first));
        assert!(selection.directory_selected(last));
        let mut folded = Default::default();
        first.fold_subtree(&files, &mut folded);
        last.fold_subtree(&files, &mut folded);
        last.expand_subtree(&mut folded);
        assert_eq!(*folded, BTreeSet::from([first.clone()]));
        let listing = FileListing {
            files: Arc::new(files.to_vec()),
            rows,
            directories: Default::default(),
        };
        let mut visibility = RowVisibility::default();
        let visible = visibility.rows(&listing, 1, &folded, &[]);
        assert_eq!(
            visible
                .iter()
                .filter(|row| matches!(row, FileRow::File(..)))
                .count(),
            3
        );
    }

    #[test]
    fn recursive_folding_changes_only_the_clicked_directory_in_its_group() {
        let staged = Some(FileGroup::Staged);
        let key = |group, path: &str| DirectoryKey {
            run: None,
            group,
            path: path.into(),
        };
        let target = key(staged, "scope/sdk");
        let files = [
            change("scope/sdk/android/ui/main.rs", Area::Staged),
            change("scope/sdk/info.txt", Area::Staged),
            change("scope/sdk-extra/lib.rs", Area::Staged),
            change("scope/sdk/ios/main.rs", Area::Unstaged),
        ];
        let outside = BTreeSet::from([
            key(staged, "scope/sdk-extra"),
            key(Some(FileGroup::Unstaged), "scope/sdk"),
        ]);
        let mut folded = Arc::new(outside.clone());
        // A manually folded child can still have expanded ancestors and descendants.
        Arc::make_mut(&mut folded).insert(key(staged, "scope/sdk/android/ui"));
        target.fold_subtree(&files, &mut folded);
        let mut expected = outside.clone();
        expected.extend([
            target.clone(),
            key(staged, "scope/sdk/android"),
            key(staged, "scope/sdk/android/ui"),
        ]);
        assert_eq!(*folded, expected);
        target.expand_subtree(&mut folded);
        assert_eq!(*folded, outside);

        let history = key(None, "scope/sdk/android/ui");
        history.fold_subtree(
            &[change("scope/sdk/android/ui/main.rs", Area::Commit)],
            &mut folded,
        );
        assert!(folded.contains(&history));
        history.expand_subtree(&mut folded);
        assert_eq!(*folded, outside);
    }

    #[test]
    fn directory_commands_follow_filtered_group_and_rename_paths() {
        let files = [
            Change {
                code: 'R',
                old_path: Some("old/name.txt".into()),
                ..change("src/ui/name.txt", Area::Staged)
            },
            change("src/ui/name.txt", Area::Unstaged),
            change("src/ui/nested/menu.txt", Area::Staged),
            change("src/ui/hidden.rs", Area::Staged),
            change("src/ui-extra/name.txt", Area::Staged),
        ];
        let key = DirectoryKey {
            run: None,
            group: Some(FileGroup::Staged),
            path: "src/ui".into(),
        };
        let search = crate::file_browser::SearchKey {
            query: r"\.txt$".into(),
            folder: String::new(),
            grouped: true,
            options: crate::file_browser::Options {
                tree: true,
                regex: true,
                ..Default::default()
            },
        };
        let listing = search
            .search(&crate::file_browser::Paths::new(&files, &[]), || false)
            .unwrap()
            .listing;
        let mut selection = FileSelection::default();
        selection.select_directory(&key, &listing.files, false);
        let nested = DirectoryKey {
            run: None,
            group: key.group,
            path: "src/ui/nested".into(),
        };
        assert!(selection.directory_selected(&nested));
        assert!(!selection.directory_selected(&DirectoryKey {
            group: Some(FileGroup::Unstaged),
            ..nested.clone()
        }));
        let targets = selected_files(&listing.rows, &selection);
        assert_eq!(
            plain_paths(&targets),
            "src/ui/nested/menu.txt\nsrc/ui/name.txt"
        );
        assert!(targets.iter().all(|file| file.area == Area::Staged));
        assert!(
            matches!(FileCommand::ToggleStage.operation(&targets, None), Some(Operation::Unstage(paths)) if paths == ["old/name.txt", "src/ui/name.txt", "src/ui/nested/menu.txt"])
        );
        assert!(FileCommand::Discard.operation(&targets, None).is_none());
        selection.select_directory(&nested, &listing.files, true);
        assert!(!selection.directory_selected(&nested));
        assert_eq!(selection.paths, BTreeSet::from(["src/ui/name.txt".into()]));
        let unstaged = DirectoryKey {
            group: Some(FileGroup::Unstaged),
            ..key
        };
        selection.select_directory(&unstaged, &listing.files, true);
        assert_eq!(selection.directories, BTreeSet::from([unstaged]));
        assert!(
            matches!(selected_index_operation(&listing.files, &selection),
            Some(Operation::Stage(paths)) if paths == ["src/ui/name.txt"])
        );
        let history = change("src/ui/history.txt", Area::Commit);
        for command in [
            FileCommand::ToggleStage,
            FileCommand::Discard,
            FileCommand::Delete(DeleteMode::Trash),
        ] {
            assert!(command.operation(&[&history], None).is_none());
        }
    }

    #[test]
    fn shift_range_between_a_folded_directory_and_a_file_keeps_its_anchor() {
        let area = Area::Unstaged;
        let files = [
            change("src/sub/a.txt", area),
            change("src/b.txt", area),
            change("c.txt", area),
            change("d.txt", area),
        ];
        let key = DirectoryKey {
            run: None,
            group: Some(FileGroup::Unstaged),
            path: "src".into(),
        };
        let listing = FileListing {
            rows: listing_rows(&files, true, true, ""),
            files: Arc::new(files.to_vec()),
            directories: Default::default(),
        };
        let visible = RowVisibility::default().rows(
            &listing,
            1,
            &Arc::new(BTreeSet::from([key.clone()])),
            &[],
        );
        let mut selection = FileSelection::default();
        selection.select_directory(&key, &files, false);
        select_file_range(&visible, 2, area, &mut selection);
        assert_eq!(selection.anchor.as_deref(), Some("src"));
        assert_eq!(
            selection.paths,
            BTreeSet::from(["src/sub/a.txt".into(), "src/b.txt".into(), "c.txt".into()])
        );
        selection.select_single(&files[2]);
        select_file_range(&visible, 1, area, &mut selection);
        assert_eq!(selection.anchor.as_deref(), Some("c.txt"));
        assert_eq!(selection.directories, BTreeSet::from([key]));
        assert_eq!(selection.paths.len(), 3);
        select_file_range(&visible, 3, area, &mut selection);
        assert!(selection.directories.is_empty());
        assert_eq!(
            selection.paths,
            BTreeSet::from(["c.txt".into(), "d.txt".into()])
        );
    }

    #[test]
    fn file_tree_compacts_single_child_paths_and_indents_by_visible_depth() {
        let chain = "sdk/maxngame/android/java/com/oak/sdk/maxngame";
        let files = [
            change(&format!("{chain}/MaxnGameBridge.java"), Area::Commit),
            change("src/客户端/ui/button.rs", Area::Commit),
            change("src/服务端/main.rs", Area::Commit),
            change("src/服务端/tools/bin/check.rs", Area::Commit),
        ];
        let rows = visible_tree(&files, false, "", &Default::default());
        assert!(matches!(&rows[..], [
            FileRow::Directory { key, label, depth: 0, .. }, FileRow::File(bridge, 1),
            FileRow::Directory { label: branch, depth: 0, .. },
            FileRow::Directory { label: client, depth: 1, .. }, FileRow::File(_, 2),
            FileRow::Directory { label: server, depth: 1, .. },
            FileRow::Directory { label: tools, depth: 2, .. }, FileRow::File(_, 3), FileRow::File(_, 2)
        ] if key.path == chain && label == chain && bridge == &files[0] && branch == "src"
            && client == "客户端/ui" && server == "服务端" && tools == "tools/bin"));

        let folded = Arc::new(BTreeSet::from([DirectoryKey {
            run: None,
            group: None,
            path: chain.into(),
        }]));
        let rows = visible_tree(&files, false, "", &folded);
        assert!(matches!(&rows[0], FileRow::Directory { label, .. } if label == chain));
        assert!(matches!(&rows[1], FileRow::Directory { label, .. } if label == "src"));
    }

    #[test]
    fn trees_keep_scoped_directories_and_selection_independent_per_group() {
        let files = [
            change("文档/库/a.rs", Area::Staged),
            change("文档/库/a.rs", Area::Unstaged),
            change("文档/库/子/b.rs", Area::Unstaged),
            change("文档/z.rs", Area::Unstaged),
        ];
        let folded = Arc::new(BTreeSet::from([DirectoryKey {
            run: None,
            group: Some(FileGroup::Staged),
            path: "文档/库".into(),
        }]));
        let rows = visible_tree(&files, true, "文档", &folded);
        assert!(matches!(rows.as_slice(), [
            FileRow::Group { group: FileGroup::Staged, count: 1, .. },
            FileRow::Directory { .. },
            FileRow::Group { group: FileGroup::Unstaged, count: 3, .. },
            FileRow::Directory { key: parent, .. },
            FileRow::Directory { key: child, .. },
            FileRow::File(b, _), FileRow::File(a, _), FileRow::File(z, _),
        ] if parent.path == "文档/库" && child.path == "文档/库/子" && b == &files[2] && a == &files[1] && z == &files[3]));
        let mut selection = FileSelection::default();
        select_file_rows(rows.iter(), Area::Unstaged, &mut selection);
        let Some(Operation::Stage(paths)) = selected_index_operation(&files, &selection) else {
            panic!("expected visible unstaged files");
        };
        assert_eq!(paths, ["文档/z.rs", "文档/库/a.rs", "文档/库/子/b.rs"]);
        assert!(
            directory_selection_target(rows.iter(), &selection)
                .is_some_and(|(_, f)| f == &files[2])
        );
    }

    #[test]
    fn directory_jump_uses_display_order_and_skips_group_headers() {
        let rows = [
            FileRow::Group {
                name: "已暂存",
                group: FileGroup::Staged,
                count: 1,
                end: 2,
            },
            FileRow::File(change("a", Area::Staged), 0),
            FileRow::File(change("z", Area::Unstaged), 0),
            FileRow::File(change("a", Area::Unstaged), 0),
        ];
        let selected = FileSelection {
            area: Some(Area::Unstaged),
            paths: ["a".into(), "z".into()].into(),
            anchor: None,
            ..Default::default()
        };
        assert_eq!(
            directory_selection_target(rows.iter(), &selected)
                .unwrap()
                .0,
            2
        );
        assert_eq!(
            directory_selection_target(rows.iter(), &FileSelection::default())
                .unwrap()
                .0,
            1
        );
        assert!(directory_selection_target(rows[..1].iter(), &selected).is_none());
    }

    #[test]
    fn context_paths_use_clicked_selection_and_existing_file_revision() {
        use crate::git::{Details, Version};
        let files = [
            change("a.json", Area::Unstaged),
            change("b.json", Area::Unstaged),
            change("a.json", Area::Staged),
        ];
        let selection = FileSelection {
            area: Some(Area::Unstaged),
            paths: ["a.json".into(), "b.json".into()].into(),
            anchor: None,
            ..Default::default()
        };
        let rows = listing_rows(&files, true, false, "");
        let selected = file_targets(&rows, &files[1], &selection);
        assert_eq!(plain_paths(&selected), "a.json\nb.json");
        assert_eq!(
            versioned_paths(selected.into_iter(), None, None),
            "a.json\nb.json"
        );
        assert_eq!(
            versioned_paths(
                file_targets(&rows, &files[2], &selection).into_iter(),
                None,
                None
            ),
            "a.json（版本：暂存区）"
        );
        let details = Details {
            title: String::new(),
            message: String::new(),
            date: String::new(),
            author: String::new(),
            files: vec![],
            from: Version::Commit("parent".into()),
            to: Version::Commit("revision".into()),
            base: Version::Empty,
        };
        let mut historical = change("new/path", Area::Commit);
        assert_eq!(
            versioned_paths([&historical].into_iter(), Some(&details), None),
            "new/path（版本：revision）"
        );
        historical.code = 'D';
        assert_eq!(
            versioned_paths([&historical].into_iter(), Some(&details), None),
            "new/path（版本：parent）"
        );
    }

    #[test]
    fn copy_uses_filtered_tree_order_and_only_the_clicked_area() {
        let files = [
            change("root.txt", Area::Commit),
            change("资料/带 空格.txt", Area::Commit),
            change("other.txt", Area::Commit),
        ];
        let rows = listing_rows(&files, false, true, "");
        let selection = FileSelection {
            area: Some(Area::Commit),
            paths: [
                "root.txt".into(),
                "资料/带 空格.txt".into(),
                "filtered.txt".into(),
            ]
            .into(),
            anchor: None,
            ..Default::default()
        };
        assert_eq!(
            plain_paths(&file_targets(&rows, &files[0], &selection)),
            "资料/带 空格.txt\nroot.txt"
        );
        assert_eq!(
            plain_paths(&file_targets(&rows, &files[2], &selection)),
            "other.txt"
        );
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
            ..Default::default()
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
        let visible = VisibleRows {
            rows: &rows,
            indices: None,
        };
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
            ..Default::default()
        };
        select_file_range(&visible, row_for("dir/a.txt"), area, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["dir/a.txt".into(), "dir/b.txt".into(), "dir/c.txt".into()])
        );
        select_file_range(&visible, row_for("dir/d.txt"), area, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["dir/c.txt".into(), "dir/d.txt".into()])
        );
        assert_eq!(selection.anchor.as_deref(), Some("dir/c.txt"));

        selection.anchor = Some("hidden.txt".into());
        select_file_range(&visible, row_for("dir/b.txt"), area, &mut selection);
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
        select_file_rows(rows.iter(), Area::Unstaged, &mut selection);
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
        let visible = VisibleRows {
            rows: &rows,
            indices: None,
        };
        let mut selection = FileSelection {
            area: Some(Area::Unstaged),
            paths: BTreeSet::from(["src/renamed.txt".into(), "src/unstaged.txt".into()]),
            anchor: Some("src/renamed.txt".into()),
            ..Default::default()
        };
        let end = rows
            .iter()
            .position(|row| {
                row.range_file(Area::Staged)
                    .is_some_and(|file| file.path == "src/other.txt")
            })
            .unwrap();
        select_file_range(&visible, end, Area::Staged, &mut selection);
        assert_eq!(selection.paths, BTreeSet::from(["src/other.txt".into()]));
        assert_eq!(selection.anchor.as_deref(), Some("src/other.txt"));
        select_file_rows(rows.iter(), Area::Staged, &mut selection);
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
        let visible = VisibleRows {
            rows: &rows,
            indices: None,
        };
        let mut selection = FileSelection::default();
        selection.select_single(&files[2]);
        select_file_range(&visible, 0, Area::Commit, &mut selection);
        assert_eq!(
            selection.paths,
            BTreeSet::from(["src/a.txt".into(), "src/b.txt".into()])
        );
        select_file_rows(rows.iter(), Area::Commit, &mut selection);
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
        let [FileRow::File(file, _)] = rows.as_slice() else {
            panic!("expected one matching file");
        };
        assert_eq!(file, &files[0]);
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
            FileRow::File(staged, _),
            FileRow::Group {
                group: FileGroup::Unstaged,
                count: 1,
                ..
            },
            FileRow::File(unstaged, _),
        ] = rows.as_slice()
        else {
            panic!("expected one matching file in each group");
        };
        assert_eq!(staged.area, Area::Staged);
        assert_eq!(unstaged.area, Area::Unstaged);

        let readme = file_rows(&files, true, "readme", &[]);
        assert!(matches!(
            readme.as_slice(),
            [FileRow::Group { group: FileGroup::Unstaged, count: 1, .. }, FileRow::File(file, _)] if file.path == "README.md"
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
                FileRow::Group { group: FileGroup::Unstaged, count: 1, .. },
                FileRow::File(file, _),
                FileRow::Group { group: FileGroup::Staged, count: 1, .. },
            ] if file.path == "src/lib.rs"
        ));
    }
}
