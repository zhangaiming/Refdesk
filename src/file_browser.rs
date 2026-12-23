use crate::{app::Desk, git::Change, layout::Pane, ui::heading};
use eframe::egui;
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{Atom, AtomKind, CaseMatching, Normalization},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Sort {
    #[default]
    Grouped,
    Path,
    Name,
    State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    pub untracked: bool,
    pub unchanged: bool,
    pub ignored: bool,
    pub respect_ignores: bool,
    pub sort: Sort,
    pub fuzzy_sort: Sort,
    pub regex: bool,
    pub recursive: bool,
    pub tree: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            untracked: true,
            unchanged: false,
            ignored: false,
            respect_ignores: true,
            sort: Sort::Grouped,
            fuzzy_sort: Sort::Grouped,
            regex: false,
            recursive: true,
            tree: false,
        }
    }
}

impl Options {
    pub fn display_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let target = if self.tree {
            "以列表形式展示"
        } else {
            "以树状形式展示"
        };
        if ui.button(target).clicked() {
            self.tree = !self.tree;
            ui.close_menu();
            return true;
        }
        false
    }

    pub fn same_filters_and_sort(self, other: Self) -> bool {
        self == Self {
            tree: self.tree,
            ..other
        }
    }

    pub fn fuzzy_active(&self, query: &str) -> bool {
        !self.regex && !query.trim().is_empty()
    }

    pub fn active_sort(&self, query: &str) -> Sort {
        if self.fuzzy_active(query) {
            self.fuzzy_sort
        } else {
            self.sort
        }
    }
}

fn in_folder(path: &str, folder: &str, recursive: bool) -> bool {
    if !recursive {
        return path.rsplit_once('/').map_or("", |(parent, _)| parent) == folder;
    }
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|tail| tail.starts_with('/'))
}

pub(crate) enum FileQuery {
    Empty,
    Fuzzy {
        filename_query: Option<String>,
        atom: Atom,
        matcher: Box<Matcher>,
        buffer: Vec<char>,
    },
    Regex(regex_automata::meta::Regex),
}
impl FileQuery {
    pub(crate) fn new(query: &str, options: Options) -> Result<Self, String> {
        if query.trim().is_empty() {
            return Ok(Self::Empty);
        }
        if !options.regex {
            let needle = query.trim().replace('\\', "/");
            return Ok(Self::Fuzzy {
                filename_query: (!needle.contains('/')).then(|| needle.to_lowercase()),
                atom: Atom::new(
                    &needle,
                    CaseMatching::Ignore,
                    Normalization::Smart,
                    AtomKind::Fuzzy,
                    false,
                ),
                matcher: Box::new(Matcher::new(Config::DEFAULT.match_paths())),
                buffer: Vec::new(),
            });
        }
        regex_automata::meta::Regex::builder()
            .syntax(regex_automata::util::syntax::Config::new().case_insensitive(true))
            .build(query)
            .map(Self::Regex)
            .map_err(|e| format!("{:#}", anyhow::Error::new(e)))
    }
    pub(crate) fn score(&mut self, path: &str) -> Option<(bool, u16)> {
        match self {
            Self::Fuzzy {
                atom,
                matcher,
                buffer,
                filename_query,
            } => {
                if filename_query.is_some() {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    if let Some(score) = atom.score(Utf32Str::new(name, buffer), matcher) {
                        return Some((true, score));
                    }
                    if name == path {
                        return None;
                    }
                }
                atom.score(Utf32Str::new(path, buffer), matcher)
                    .map(|score| (false, score))
            }
            Self::Empty => Some((false, 0)),
            Self::Regex(re) => (re.is_match(path)
                || path
                    .rsplit_once('/')
                    .is_some_and(|(_, name)| re.is_match(name)))
            .then_some((false, 0)),
        }
    }
}

pub(crate) struct Paths {
    files: Vec<Change>,
    dirs: BTreeMap<String, Vec<String>>,
    changed_dirs: BTreeSet<String>,
}
impl Paths {
    pub fn new(changes: &[Change], extras: &[Change]) -> Self {
        let occupied: BTreeSet<&str> = changes
            .iter()
            .flat_map(|f| {
                std::iter::once(f.path.as_str())
                    .chain(f.old_path.as_deref().filter(|_| f.code == 'R'))
            })
            .collect();
        let mut files = changes.to_vec();
        files.extend(
            extras
                .iter()
                .filter(|f| !occupied.contains(f.path.as_str()))
                .cloned(),
        );
        let mut dirs = BTreeMap::<String, Vec<String>>::new();
        let mut seen = BTreeSet::new();
        for f in &files {
            let mut path = f.path.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                if !seen.insert(parent) {
                    break;
                }
                dirs.entry(
                    parent
                        .rsplit_once('/')
                        .map_or("", |(dir, _)| dir)
                        .to_owned(),
                )
                .or_default()
                .push(parent.to_owned());
                path = parent;
            }
        }
        for children in dirs.values_mut() {
            children.sort();
        }
        let mut changed_dirs = BTreeSet::new();
        for file in &files {
            if file.area == crate::git::Area::Commit || file.browse_only() {
                continue;
            }
            changed_dirs.insert(String::new());
            for path in std::iter::once(file.path.as_str())
                .chain(file.old_path.as_deref().filter(|_| file.code == 'R'))
            {
                let mut current = path;
                while let Some((parent, _)) = current.rsplit_once('/') {
                    if changed_dirs.contains(parent) {
                        break;
                    }
                    changed_dirs.insert(parent.to_owned());
                    current = parent;
                }
            }
        }
        Self {
            files,
            dirs,
            changed_dirs,
        }
    }

    pub fn search_directories(&self, query: &str, regex: bool) -> Result<Vec<String>, String> {
        let mut pattern = FileQuery::new(
            query,
            Options {
                regex,
                ..Options::default()
            },
        )?;
        let mut matches: Vec<_> = self
            .dirs
            .values()
            .flatten()
            .filter_map(|path| pattern.score(path).map(|score| (score, path)))
            .collect();
        matches
            .sort_unstable_by(|(a, path_a), (b, path_b)| b.cmp(a).then_with(|| path_a.cmp(path_b)));
        Ok(matches.into_iter().map(|(_, path)| path.clone()).collect())
    }
    fn matching(
        &self,
        query: &mut FileQuery,
        folder: &str,
        options: Options,
        canceled: impl Fn() -> bool,
    ) -> Vec<Change> {
        let empty = matches!(query, FileQuery::Empty);
        let sort = if matches!(query, FileQuery::Fuzzy { .. }) {
            options.fuzzy_sort
        } else {
            options.sort
        };
        let mut rows: Vec<_> = self
            .files
            .iter()
            .enumerate()
            .take_while(|(i, _)| i % 256 != 0 || !canceled())
            .map(|(_, file)| file)
            .filter(|file| {
                in_folder(&file.path, folder, options.recursive)
                    && (!empty
                        || match file.code {
                            '?' => options.untracked,
                            '=' => options.unchanged,
                            '!' => options.ignored,
                            _ => true,
                        })
            })
            .filter_map(|file| {
                let score = query.score(&file.path)?;
                let exact = match &*query {
                    FileQuery::Fuzzy {
                        filename_query: Some(needle),
                        ..
                    } if score.0 => {
                        let name = file.path.rsplit('/').next()?;
                        name.eq_ignore_ascii_case(needle)
                            || (!name.is_ascii() && name.to_lowercase() == *needle)
                    }
                    _ => false,
                };
                Some(((exact, score), file))
            })
            .collect();
        if canceled() {
            return Vec::new();
        }
        rows.sort_by(|(sa, a), (sb, b)| {
            let field = match sort {
                Sort::Grouped if !empty => {
                    let secondary = |file: &Change| matches!(file.code, '?' | '=' | '!');
                    sb.0.cmp(&sa.0)
                        .then_with(|| secondary(a).cmp(&secondary(b)))
                        .then_with(|| sb.1.cmp(&sa.1))
                }
                Sort::Grouped => sb.cmp(sa),
                Sort::Path => std::cmp::Ordering::Equal,
                Sort::Name => a.path.rsplit('/').next().cmp(&b.path.rsplit('/').next()),
                Sort::State => a.code.cmp(&b.code),
            };
            field.then_with(|| a.path.cmp(&b.path))
        });
        rows.into_iter().map(|(_, file)| file.clone()).collect()
    }
}

type CatalogResult = Result<Arc<Vec<Change>>, String>;
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SearchKey {
    pub query: String,
    pub folder: String,
    pub options: Options,
    pub grouped: bool,
}

pub(crate) struct SearchResult {
    pub error: Option<String>,
    pub listing: crate::ui_inspector::FileListing,
}
impl SearchKey {
    pub fn search(&self, paths: &Paths, canceled: impl Fn() -> bool) -> Option<SearchResult> {
        let mut pattern = FileQuery::new(&self.query, self.options);
        let files = pattern
            .as_mut()
            .map(|p| paths.matching(p, &self.folder, self.options, &canceled))
            .unwrap_or_default();
        if canceled() {
            return None;
        }
        Some(SearchResult {
            error: pattern.err(),
            listing: crate::ui_inspector::FileListing::new(Arc::new(files), self),
        })
    }
}
#[derive(Default)]
pub(crate) struct Browser {
    pub options: Options,
    pub visibility: crate::ui_inspector::RowVisibility,
    pub folded_dirs: crate::ui_inspector::FoldedDirectories,
    pub directory_query: String,
    pub directory_regex: bool,
    pub directory_request: u64,
    pub directory_result: Option<Result<Vec<String>, String>>,
    pub select_first: bool,
    pub reveal_directory_selection: bool,
    pub folder: String,
    pub source: Option<(Option<String>, u64)>,
    pub request: u64,
    pub ignored_scope: crate::git::IgnoredScope,
    pub exception_draft: Option<String>,
    pub catalog: Option<CatalogResult>,
    pub paths: Option<Arc<Paths>>,
    pub index_request: u64,
    pub search_key: Option<SearchKey>,
    pub search_token: Arc<()>,
    pub search_request: u64,
    pub rendered_request: u64,
    pub result: Option<Arc<SearchResult>>,
    pub log: Option<PathLog>,
    pub blame: Option<crate::blame::BlameWindow>,
}
impl Browser {
    pub fn set_folder(&mut self, folder: String) {
        if self.folder != folder {
            self.folded_dirs = Default::default();
            self.folder = folder;
            self.reveal_directory_selection = true;
        }
    }

    pub fn invalidate(&mut self) {
        self.directory_request = 0;
        self.directory_result = None;
        self.paths = None;
        self.index_request = 0;
        self.search_key = None;
        self.search_token = Arc::new(());
        self.search_request = 0;
        self.result = None;
    }
    pub fn reset(&mut self) {
        *self = Self {
            options: self.options,
            ..Self::default()
        };
    }
    #[cfg(test)]
    fn visible(&mut self, query: &str) -> Arc<Vec<Change>> {
        let key = SearchKey {
            query: query.into(),
            folder: self.folder.clone(),
            options: self.options,
            grouped: false,
        };
        let result = Arc::new(key.search(self.paths.as_ref().unwrap(), || false).unwrap());
        self.result = Some(result.clone());
        result.listing.files.clone()
    }
    pub fn progress(&self, ui: &mut egui::Ui) {
        match &self.catalog {
            None if self.request != 0 => {
                ui.spinner();
            }
            Some(Err(err)) => {
                ui.colored_label(crate::theme::palette(ui.ctx()).removed.foreground, err);
            }
            _ => {}
        }
    }
}

use crate::path_history::PathLog;

pub(crate) enum DirectoryAction {
    Open(std::path::PathBuf),
    History(String),
}

impl DirectoryAction {
    pub fn run(self, desk: &mut Desk, ctx: &egui::Context) {
        match self {
            Self::History(path) => desk.show_path_log(ctx, path, true),
            Self::Open(path) => {
                if let Err(error) = crate::desktop::Action::Open.run(&path) {
                    desk.tell(format!("无法打开 {}：{error}", path.display()), true);
                }
            }
        }
    }
}

pub(crate) struct DirectoryMenu<'a> {
    root: Option<&'a std::path::Path>,
    pub action: Option<DirectoryAction>,
}

impl<'a> DirectoryMenu<'a> {
    pub fn new(root: Option<&'a std::path::Path>) -> Self {
        Self { root, action: None }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, directory: &str) {
        let local = self
            .root
            .map(|root| root.join(directory))
            .filter(|p| p.is_dir());
        if ui
            .add_enabled(local.is_some(), egui::Button::new("文件管理器"))
            .on_disabled_hover_text("工作树中没有此目录")
            .clicked()
            && let Some(path) = local
        {
            self.action = Some(DirectoryAction::Open(path));
            ui.close_menu();
        }
        if ui.button("查看历史").clicked() {
            self.action = Some(DirectoryAction::History(directory.to_owned()));
            ui.close_menu();
        }
    }
}

fn directory_label(
    ui: &mut egui::Ui,
    path: &str,
    name: &str,
    changed: bool,
    selected: &mut String,
    menu: &mut DirectoryMenu,
) {
    let mut text = egui::RichText::new(name);
    if changed {
        text = text.color(crate::theme::palette(ui.ctx()).removed.foreground);
    }
    let response = ui.selectable_label(selected == path, text);
    if response.clicked() {
        *selected = path.to_owned();
    }
    response.context_menu(|ui| menu.show(ui, path));
}

fn directory_rows(
    ui: &mut egui::Ui,
    paths: &Paths,
    parent: &str,
    selected: &mut String,
    menu: &mut DirectoryMenu,
) {
    let dirs = &paths.dirs;
    let Some(children) = dirs.get(parent) else {
        return;
    };
    for path in children {
        let name = path.rsplit('/').next().unwrap_or(path);
        let label = |ui: &mut egui::Ui, selected: &mut String, menu: &mut DirectoryMenu| {
            directory_label(
                ui,
                path,
                name,
                paths.changed_dirs.contains(path),
                selected,
                menu,
            );
        };
        if dirs.contains_key(path) {
            let id = ui.make_persistent_id(("dir", path));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| label(ui, selected, menu))
                .body(|ui| directory_rows(ui, paths, path, selected, menu));
        } else {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().indent);
                label(ui, selected, menu);
            });
        }
    }
}

impl Desk {
    pub(crate) fn directory_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut changed = false;
        crate::ui::view_header(ui, |ui| {
            heading(ui, Pane::Directories, "目录树", None);
            changed = ui
                .toggle_value(&mut self.browser.directory_regex, "正则")
                .on_hover_text("使用正则表达式搜索目录")
                .changed();
        });
        let hint = if self.browser.directory_regex {
            "目录正则表达式…"
        } else {
            "模糊搜索目录…"
        };
        if crate::shortcuts::escape(ui, Pane::Directories) {
            changed |= !self.browser.directory_query.is_empty();
            self.browser.directory_query.clear();
        }
        let find = crate::shortcuts::find(ui, Pane::Directories);
        let edit = ui.add(
            crate::ui::filter_field(&mut self.browser.directory_query, hint)
                .desired_width(f32::INFINITY),
        );
        if find {
            edit.request_focus();
        }
        changed |= edit.changed();
        if changed {
            self.browser.directory_request = 0;
            self.browser.directory_result = None;
        }
        self.prepare_browser(ctx, true);
        self.browser.progress(ui);

        let root_label = if self.browser.options.recursive {
            "整个仓库"
        } else {
            "仓库根目录"
        };
        self.search_directories(ctx);
        let mut menu = DirectoryMenu::new(self.active.as_deref());
        let mut folder = self.browser.folder.clone();
        let paths = self.browser.paths.as_ref();
        directory_label(
            ui,
            "",
            root_label,
            paths.is_some_and(|p| p.changed_dirs.contains("")),
            &mut folder,
            &mut menu,
        );
        if let Some(paths) = paths {
            if self.browser.directory_query.trim().is_empty() {
                egui::ScrollArea::both()
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.push_id(&self.active, |ui| {
                            directory_rows(ui, paths, "", &mut folder, &mut menu)
                        });
                    });
            } else {
                match &self.browser.directory_result {
                    Some(Ok(rows)) if rows.is_empty() => {
                        ui.label("未找到匹配的目录");
                    }
                    Some(Ok(rows)) => {
                        let height = ui.spacing().interact_size.y;
                        egui::ScrollArea::both()
                            .id_salt(("directory-results", self.browser.directory_request))
                            .auto_shrink([false, true])
                            .show_rows(ui, height, rows.len(), |ui, range| {
                                for path in &rows[range] {
                                    directory_label(
                                        ui,
                                        path,
                                        path,
                                        paths.changed_dirs.contains(path),
                                        &mut folder,
                                        &mut menu,
                                    );
                                }
                            });
                    }
                    Some(Err(error)) => {
                        ui.colored_label(
                            crate::theme::palette(ctx).removed.foreground,
                            format!("无效的正则表达式：{error}"),
                        );
                    }
                    None => {
                        ui.spinner();
                    }
                }
            }
        }
        if crate::shortcuts::key(
            ui,
            Pane::Directories,
            egui::Modifiers::COMMAND,
            egui::Key::L,
        ) {
            menu.action = Some(DirectoryAction::History(folder.clone()));
        }
        self.browser.set_folder(folder);
        if let Some(action) = menu.action {
            action.run(self, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Area;
    fn entry(path: &str, code: char) -> Change {
        Change {
            path: path.into(),
            code,
            area: Area::Unstaged,
            old_path: None,
            left_gitlink: false,
            right_gitlink: false,
        }
    }
    #[test]
    fn directory_menu_opens_only_the_clicked_local_directory() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        std::fs::create_dir(repo.path().join("目录 A"))?;
        std::fs::write(repo.path().join("file"), b"")?;
        for theme in crate::theme::Theme::load(repo.path()) {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            for (path, available) in [
                ("", true),
                ("目录 A", true),
                ("missing", false),
                ("file", false),
            ] {
                let mut menu = DirectoryMenu::new(Some(repo.path()));
                let mut frame = |events| {
                    ctx.run(
                        egui::RawInput {
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| menu.show(ui, path));
                        },
                    )
                };
                let output = frame(vec![]);
                let pos = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.job.text == "文件管理器" => {
                            Some(t.pos + t.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                    .expect("file manager menu item");
                frame(vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                }
                match menu.action {
                    Some(DirectoryAction::Open(target)) => {
                        assert!(available);
                        assert_eq!(target, repo.path().join(path));
                    }
                    None => assert!(!available),
                    Some(DirectoryAction::History(_)) => panic!("unexpected history action"),
                }
            }
        }
        Ok(())
    }

    #[test]
    fn directory_status_and_search_include_nested_paths() {
        let mut renamed = entry("new/renamed", 'R');
        renamed.old_path = Some("old/sub/file".into());
        renamed.area = Area::Staged;
        let mut historical = entry("history/entry", 'M');
        historical.area = Area::Commit;
        let paths = Paths::new(
            &[renamed, historical, entry("src/Nested/file", '?')],
            &[
                entry("clean/file", '='),
                entry("ignored/file", '!'),
                entry("old/sub/other", '='),
            ],
        );
        assert_eq!(
            paths.changed_dirs,
            ["", "new", "old", "old/sub", "src", "src/Nested"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(
            paths.search_directories("nstd", false).unwrap(),
            ["src/Nested"]
        );
        assert_eq!(
            paths.search_directories("^nested$", true).unwrap(),
            ["src/Nested"]
        );
        assert!(paths.search_directories("[", true).is_err());
    }

    #[test]
    fn fuzzy_abbreviations_rank_matches_and_respect_scope_and_sort() {
        let mut browser = Browser {
            paths: Some(Arc::new(Paths::new(
                &[
                    entry("a/uixxxxhxxxxist.rs", '?'),
                    entry("z/uihist.rs", '!'),
                    entry("z/history_ui.rs", 'M'),
                    entry("z/目录树.rs", '='),
                ],
                &[],
            ))),
            ..Default::default()
        };
        let rows = browser.visible("UIHIST");
        assert_eq!(
            rows.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["z/uihist.rs", "a/uixxxxhxxxxist.rs"]
        );
        browser.options.fuzzy_sort = Sort::Path;
        assert_eq!(browser.visible("uihist")[0].path, "a/uixxxxhxxxxist.rs");
        browser.folder = "z".into();
        assert_eq!(browser.visible("uihist").len(), 1);
        assert_eq!(browser.visible("目树")[0].path, "z/目录树.rs");
        assert_eq!(browser.visible("")[0].path, "z/history_ui.rs");
    }

    #[test]
    fn ghoul_service_prefers_filename_hits_even_when_browsing_by_path() {
        let asset = "Assets/Res/AutoGen/ServicesAssets/GhoulSealServiceAsset.asset";
        let source = "Assets/Scripts/Game/GhoulSeal/GhoulSealServiceAsset.cs";
        let unrelated = "Assets/Res/AutoGen/ServicesAssets/HeroSoulGameServiceAsset.asset";
        let mut browser = Browser {
            options: serde_json::from_str(r#"{"sort":"Path","unchanged":true}"#).unwrap(),
            paths: Some(Arc::new(Paths::new(
                &[entry(asset, '='), entry(unrelated, '='), entry(source, '=')],
                &[],
            ))),
            ..Default::default()
        };
        let names =
            |rows: Arc<Vec<Change>>| rows.iter().map(|row| row.path.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(browser.visible("GhoulService")),
            [asset, source, unrelated]
        );
        assert_eq!(names(browser.visible("")), [asset, unrelated, source]);
        browser.options.fuzzy_sort = Sort::Path;
        assert_eq!(
            names(browser.visible("GhoulService")),
            [asset, unrelated, source]
        );
    }

    #[test]
    fn regex_matches_names_and_paths_and_recovers_from_invalid_input() {
        let mut browser = Browser {
            paths: Some(Arc::new(Paths::new(
                &[
                    entry("src/UI_menu.rs", '='),
                    entry("test/ui_1.rs", '!'),
                    entry("src/ui_menuXrs", 'M'),
                ],
                &[],
            ))),
            ..Default::default()
        };
        let pattern = r"^ui_\w+\.rs$";
        assert!(browser.visible(pattern).is_empty());
        browser.options.regex = true;
        assert_eq!(browser.visible(pattern).len(), 2);
        assert_eq!(browser.visible(r"^src/UI_.*\.rs$").len(), 1);
        browser.folder = "test".into();
        assert_eq!(browser.visible(r"^ui_\d\.rs$")[0].path, "test/ui_1.rs");
        assert!(browser.visible("[").is_empty());
        assert!(browser.result.as_ref().unwrap().error.as_ref().is_some());
        assert_eq!(browser.visible(pattern).len(), 1);
        assert!(browser.result.as_ref().unwrap().error.as_ref().is_none());
        assert!(browser.visible("").is_empty());
    }

    #[test]
    fn directory_depth_filters_browsing_and_search_at_root_and_in_folders() {
        let mut browser = Browser {
            paths: Some(Arc::new(Paths::new(
                &[
                    entry("a.txt", 'M'),
                    entry("a/b.txt", 'M'),
                    entry("a/sub/c.txt", '?'),
                    entry("ab/d.txt", 'M'),
                ],
                &[],
            ))),
            ..Default::default()
        };
        let old_options: Options = serde_json::from_str("{}").unwrap();
        assert!(old_options.recursive);
        assert!(!old_options.tree);
        for (query, regex) in [("", false), ("tt", false), (r"\.txt$", true)] {
            browser.options.regex = regex;
            browser.folder.clear();
            browser.options.recursive = true;
            assert_eq!(browser.visible(query).len(), 4);
            browser.options.recursive = false;
            assert_eq!(browser.visible(query).len(), 1);
            assert_eq!(browser.visible(query)[0].path, "a.txt");
            browser.folder = "a".into();
            assert_eq!(browser.visible(query).len(), 1);
            assert_eq!(browser.visible(query)[0].path, "a/b.txt");
            browser.options.recursive = true;
            assert_eq!(browser.visible(query).len(), 2);
        }
    }

    #[test]
    fn search_includes_hidden_states_and_sorting_preserves_directory_boundaries() {
        let paths = Paths::new(
            &[entry("a/z.txt", 'M'), entry("a/sub/b.txt", '?')],
            &[
                entry("a/z.txt", '='),
                entry("ab/a.txt", '='),
                entry("a/sub/a.txt", '!'),
            ],
        );
        assert_eq!(paths.dirs[""], ["a", "ab"]);
        assert_eq!(paths.dirs["a"], ["a/sub"]);
        let filter = |q: &str, folder: &str, options: Options| {
            paths.matching(
                &mut FileQuery::new(q, options).unwrap(),
                folder,
                options,
                || false,
            )
        };
        let names = |rows: Vec<Change>| rows.into_iter().map(|f| f.path).collect::<Vec<_>>();
        let mut opts = Options {
            untracked: false,
            ..Options::default()
        };
        assert_eq!(names(filter("", "", opts)), ["a/z.txt"]);
        assert_eq!(filter("TXT", "", opts).len(), 4);
        assert_eq!(filter(r"a\sub", "", opts).len(), 2);
        opts.ignored = true;
        opts.untracked = true;
        opts.unchanged = true;
        assert_eq!(
            names(filter("", "a", opts)),
            ["a/sub/a.txt", "a/sub/b.txt", "a/z.txt"]
        );
        opts.sort = Sort::Path;
        assert_eq!(
            names(filter("", "", opts)),
            ["a/sub/a.txt", "a/sub/b.txt", "a/z.txt", "ab/a.txt"]
        );
        opts.sort = Sort::Name;
        assert_eq!(
            names(filter("", "", opts)),
            ["a/sub/a.txt", "ab/a.txt", "a/sub/b.txt", "a/z.txt"]
        );
        opts.sort = Sort::State;
        assert_eq!(
            filter("", "", opts)
                .iter()
                .map(|f| f.code)
                .collect::<String>(),
            "!=?M"
        );
    }
    #[test]
    fn file_panel_search_and_path_menus_use_the_clicked_path() -> anyhow::Result<()> {
        // Desk loads and saves the session at startup. Isolate its settings in a child process.
        const CHILD: &str = "REFDESK_TEST_BROWSER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir()?;
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "file_browser::tests::file_panel_search_and_path_menus_use_the_clicked_path",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("REFDESK_CONFIG", temp.path().join("settings.json"))
                .output()?;
            assert!(
                result.status.success(),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return Ok(());
        }
        use egui::{Event, PointerButton, Pos2};
        use std::time::{Duration, Instant};
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        let git = |args: &[&str]| -> anyhow::Result<()> {
            let out = crate::git::fixture_command(root).args(args).output()?;
            anyhow::ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(())
        };
        git(&["init", "-b", "main"])?;
        std::fs::create_dir(root.join("docs"))?;
        std::fs::write(root.join("docs/notes.txt"), "notes")?;
        std::fs::write(root.join(".gitignore"), "ignored.txt")?;
        git(&["add", "."])?;
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "Add notes",
        ])?;
        std::fs::write(root.join(".gitignore"), "ignored.txt\n# second revision\n")?;
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-am",
            "Update ignore rules",
        ])?;
        std::fs::write(root.join("ignored.txt"), "ignored")?;
        std::fs::write(root.join("example.cs"), "class Example {}")?;
        std::fs::write(root.join("report.CsV"), "value")?;
        let ctx = egui::Context::default();
        let mut desk = Desk::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            vec![root.into()],
            false,
            Instant::now(),
        );
        let preview_pane = std::cell::Cell::new(Pane::Files);
        let menu_center = std::cell::Cell::new(Pos2::ZERO);
        let copied = std::cell::RefCell::new(String::new());
        let row_backgrounds = std::cell::RefCell::new(Vec::new());
        let frame = |desk: &mut Desk, events| {
            desk.events(&ctx);
            desk.request_operation_followups(&ctx);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(900.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("dirs")
                        .exact_width(180.0)
                        .show(ctx, |ui| {
                            let pane_right = ui.available_rect_before_wrap().right();
                            let tree = ui.scope(|ui| desk.directory_panel(ui, ctx));
                            if desk.browser.paths.is_some() {
                                assert!(
                                    (tree.response.rect.right() - pane_right).abs() <= 1.0,
                                    "directory tree should fill the pane even for short names"
                                );
                            }
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        menu_center.set(
                            ui.available_rect_before_wrap().right_top() + egui::vec2(-12.0, 12.0),
                        );
                        desk.draw_pane(ui, preview_pane.get(), ctx);
                    });
                    desk.path_log_window(ctx);
                    desk.blame_window(ctx);
                },
            );
            for command in &output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied.replace(text.clone());
                }
            }
            row_backgrounds.replace(
                output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Rect(r) if r.rect.height() == 20.0 => Some((r.rect, r.fill)),
                        _ => None,
                    })
                    .collect(),
            );
            output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(t) = shape.shape {
                        Some((t.galley.job.text.clone(), t.pos + t.galley.size() * 0.5))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let find = |desk: &mut Desk, text: &str, rightmost: bool| {
            let started = Instant::now();
            loop {
                let rows = frame(desk, vec![]);
                if let Some((_, pos)) = rows
                    .iter()
                    .filter(|(s, _)| s == text)
                    .max_by_key(|(_, p)| if rightmost { p.x as i32 } else { -(p.x as i32) })
                {
                    break *pos;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(4),
                    "missing {text:?}: {rows:?}"
                );
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        let click = |desk: &mut Desk, pos: Pos2, button| {
            frame(desk, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    desk,
                    vec![Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        // A status result can render before the directory catalog arrives and rebuilds the list.
        // Use the settled rows when sending pointer events immediately after a refresh.
        let wait_for_files = |desk: &mut Desk, refresh: bool| {
            let previous = desk
                .browser
                .catalog
                .as_ref()
                .and_then(|c| c.as_ref().ok())
                .cloned();
            let previous_status = desk.browse_context().1;
            if refresh {
                desk.refresh(&ctx);
            }
            let start = Instant::now();
            loop {
                frame(desk, vec![]);
                if desk
                    .state()
                    .is_some_and(|state| !state.status_busy && state.status.is_some())
                    && desk.browser.result.is_some()
                    && (!refresh || previous_status != desk.browse_context().1)
                    && let Some(Ok(files)) = &desk.browser.catalog
                    && previous.as_ref().is_none_or(|old| !Arc::ptr_eq(old, files))
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "waiting for the file catalog"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for_files(&mut desk, false);
        let directory_field = find(&mut desk, "模糊搜索目录…", false);
        click(&mut desk, directory_field, PointerButton::Primary);
        frame(&mut desk, vec![Event::Text("dcs".into())]);
        find(&mut desk, "docs", false);
        assert_eq!(
            desk.browser
                .directory_result
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap(),
            &["docs"]
        );
        assert!(desk.file_query.is_empty());
        for _ in 0..3 {
            frame(
                &mut desk,
                vec![Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        find(&mut desk, "模糊搜索目录…", false);
        for (name, app, visuals) in [
            (
                "example.cs",
                crate::desktop_apps::App::Code,
                egui::Visuals::dark(),
            ),
            (
                "report.CsV",
                crate::desktop_apps::App::Excel,
                egui::Visuals::light(),
            ),
        ] {
            ctx.set_visuals(visuals);
            let row = find(&mut desk, name, true);
            click(&mut desk, row, PointerButton::Secondary);
            find(&mut desk, crate::git::DeleteMode::Trash.label(), false);
            find(&mut desk, "永久删除", false);
            find(&mut desk, "打开方式", false);
            let copy_context = find(&mut desk, "复制行号和内容", false);
            let label = format!("用 {} 打开", app.name());
            assert_eq!(
                frame(&mut desk, vec![])
                    .iter()
                    .any(|(text, _)| text == &label),
                crate::desktop_apps::installed()
                    .iter()
                    .any(|item| item.app == app)
            );
            click(&mut desk, copy_context, PointerButton::Primary);
            assert_eq!(copied.borrow().as_str(), name);
            click(&mut desk, row, PointerButton::Secondary);
            let copy = find(&mut desk, "复制路径", false);
            click(&mut desk, copy, PointerButton::Primary);
        }
        find(&mut desk, "模糊搜索…", false);
        let shortcut = |desk: &mut Desk, key, modifiers| {
            for pressed in [true, false] {
                frame(
                    desk,
                    vec![Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                );
            }
        };
        let press = |desk: &mut Desk, key| shortcut(desk, key, egui::Modifiers::COMMAND);
        let row = find(&mut desk, "example.cs", true);
        click(&mut desk, row, PointerButton::Primary);
        press(&mut desk, egui::Key::Z);
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::Operation { operation: crate::git::Operation::DiscardFiles {untracked, ..}, .. }) if untracked == ["example.cs"])
        );
        let command_click = |desk: &mut Desk, pos| {
            frame(desk, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    desk,
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::COMMAND,
                    }],
                );
            }
        };
        let second = find(&mut desk, "report.CsV", true);
        command_click(&mut desk, second);
        assert_eq!(desk.file_selection.paths.len(), 2);
        desk.settings.tools.push(crate::settings::Tool {
            pattern: "*.csv".into(),
            command: "example-diff".into(),
            ..Default::default()
        });
        click(&mut desk, row, PointerButton::Secondary);
        find(&mut desk, "打开 (2)", false);
        find(&mut desk, "打开文件管理器 (1 个目录)", false);
        find(&mut desk, "用外部工具比较 (1/2)", false);
        let copy = find(&mut desk, "复制路径", false);
        click(&mut desk, copy, PointerButton::Primary);
        assert_eq!(copied.borrow().as_str(), "example.cs\nreport.CsV");
        assert_eq!(desk.file_selection.paths.len(), 2);
        assert_eq!(desk.file.as_ref().unwrap().path, "report.CsV");
        desk.settings.tools.clear();
        desk.open_files(
            &ctx,
            (0..11)
                .map(|n| crate::app::FileOpen::Default(root.join(format!("missing-{n}"))))
                .collect(),
        );
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::OpenFiles { jobs, .. }) if jobs.len() == 11)
        );
        click(&mut desk, row, PointerButton::Primary);
        press(&mut desk, egui::Key::A);
        copied.borrow_mut().clear();
        frame(&mut desk, vec![Event::Copy]);
        assert_eq!(copied.borrow().as_str(), "example.cs\nreport.CsV");
        shortcut(&mut desk, egui::Key::Insert, egui::Modifiers::ALT);
        assert_eq!(
            *copied.borrow(),
            format!(
                "{}\n{}",
                root.join("example.cs").display(),
                root.join("report.CsV").display()
            )
        );
        shortcut(
            &mut desk,
            egui::Key::Insert,
            egui::Modifiers::ALT | egui::Modifiers::SHIFT,
        );
        assert_eq!(copied.borrow().as_str(), "example.cs\nreport.CsV");
        press(&mut desk, egui::Key::D);
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::Operation {operation:crate::git::Operation::DeleteFiles { paths, mode: crate::git::DeleteMode::Trash },..}) if paths == ["example.cs","report.CsV"])
        );
        for destination in [crate::git::Area::Staged, crate::git::Area::Unstaged] {
            press(&mut desk, egui::Key::A);
            if destination == crate::git::Area::Unstaged {
                shortcut(
                    &mut desk,
                    egui::Key::T,
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                );
            } else {
                press(&mut desk, egui::Key::T);
            }
            let start = Instant::now();
            loop {
                frame(&mut desk, vec![]);
                let updated = desk.browser.result.as_ref().is_some_and(|r| {
                    r.listing
                        .files
                        .iter()
                        .filter(|f| {
                            f.area == destination
                                && matches!(f.path.as_str(), "example.cs" | "report.CsV")
                        })
                        .count()
                        == 2
                });
                if updated && desk.operations.is_empty() {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "waiting for both files in {destination:?}"
                );
            }
            let row = find(&mut desk, "example.cs", true);
            click(&mut desk, row, PointerButton::Primary);
            assert_eq!(desk.file_selection.area, Some(destination));
        }
        press(&mut desk, egui::Key::F);
        press(&mut desk, egui::Key::D);
        frame(&mut desk, vec![Event::Text("test".into())]);
        assert!(desk.dialog.is_none());
        assert_eq!(desk.file_query, "test");
        press(&mut desk, egui::Key::A);
        frame(&mut desk, vec![Event::Copy]);
        assert_eq!(copied.borrow().as_str(), "test");
        desk.file_query.clear();
        let mode = find(&mut desk, ".*", false);
        click(&mut desk, mode, PointerButton::Primary);
        find(&mut desk, "正则表达式…", false);
        click(&mut desk, mode, PointerButton::Primary);
        find(&mut desk, "模糊搜索…", false);
        click(&mut desk, mode, PointerButton::Primary);
        let pos = find(&mut desk, "正则表达式…", false);
        click(&mut desk, pos, PointerButton::Primary);
        frame(&mut desk, vec![Event::Text(r"^[a-z]+\.txt$".into())]);
        find(&mut desk, "notes.txt", true);
        assert!(
            !frame(&mut desk, vec![])
                .iter()
                .any(|(text, _)| text == "ignored.txt")
        );
        let filter = find(&mut desk, "筛选", false);
        click(&mut desk, filter, PointerButton::Primary);
        let respect = find(&mut desk, "搜索时遵循 .gitignore", false);
        click(&mut desk, respect, PointerButton::Primary);
        find(&mut desk, "ignored.txt", true);
        if !frame(&mut desk, vec![])
            .iter()
            .any(|(text, _)| text == "搜索时遵循 .gitignore")
        {
            click(&mut desk, filter, PointerButton::Primary);
        }
        let respect = find(&mut desk, "搜索时遵循 .gitignore", false);
        click(&mut desk, respect, PointerButton::Primary);
        find(&mut desk, "notes.txt", true);
        assert!(
            !frame(&mut desk, vec![])
                .iter()
                .any(|(text, _)| text == "ignored.txt")
        );
        if !frame(&mut desk, vec![])
            .iter()
            .any(|(text, _)| text == "搜索例外路径…")
        {
            click(&mut desk, filter, PointerButton::Primary);
        }
        let edit = find(&mut desk, "搜索例外路径…", false);
        click(&mut desk, edit, PointerButton::Primary);
        let field = find(&mut desk, "例如：Library/Reports", false);
        click(&mut desk, field, PointerButton::Primary);
        frame(&mut desk, vec![Event::Text("ignored.txt".into())]);
        let save = find(&mut desk, "保存", false);
        click(&mut desk, save, PointerButton::Primary);
        assert!(desk.browser.options.respect_ignores);
        assert_eq!(
            crate::settings::Settings::load()?.search_ignore_exceptions
                [desk.active.as_ref().unwrap()],
            ["ignored.txt"]
        );
        find(&mut desk, "ignored.txt", true);
        for (expected, visuals) in [
            (false, egui::Visuals::light()),
            (true, egui::Visuals::dark()),
        ] {
            ctx.set_visuals(visuals);
            let filter = find(&mut desk, "筛选", false);
            if !frame(&mut desk, vec![])
                .iter()
                .any(|(text, _)| text == "包含子目录")
            {
                click(&mut desk, filter, PointerButton::Primary);
            }
            let toggle = find(&mut desk, "包含子目录", false);
            click(&mut desk, toggle, PointerButton::Primary);
            assert_eq!(desk.settings.file_view.recursive, expected);
            find(&mut desk, "ignored.txt", true);
            let rows = frame(&mut desk, vec![]);
            assert_eq!(rows.iter().any(|(text, _)| text == "notes.txt"), expected);
            assert!(rows.iter().any(|(text, _)| text == "ignored.txt"));
            if rows.iter().any(|(text, _)| text == "包含子目录") {
                click(&mut desk, filter, PointerButton::Primary);
            }
        }
        let name = find(&mut desk, "notes.txt", true);
        click(&mut desk, name, PointerButton::Primary);
        let selected = desk.file.clone().unwrap();
        let theme_dir = repo.path().join(".git/themes");
        std::fs::create_dir_all(&theme_dir)?;
        std::fs::write(
            theme_dir.join("custom.json"),
            include_str!("../assets/themes/neutral-light.json").replace("#CCE6FF", "#FFD5A6"),
        )?;
        let themes = crate::theme::Theme::load(&theme_dir);
        for (theme, target, expected_tree) in [
            ("cool-light", "以树状形式展示", true),
            ("warm-dark", "以列表形式展示", false),
        ] {
            themes.iter().find(|t| t.id == theme).unwrap().apply(&ctx);
            click(&mut desk, menu_center.get(), PointerButton::Primary);
            let choice = find(&mut desk, target, false);
            assert!(
                frame(&mut desk, vec![])
                    .iter()
                    .any(|(label, _)| label == "隐藏此窗格")
            );
            assert_eq!(
                frame(&mut desk, vec![])
                    .iter()
                    .filter(|(label, _)| label.ends_with("形式展示"))
                    .count(),
                1
            );
            click(&mut desk, choice, PointerButton::Primary);
            let name = find(&mut desk, "notes.txt", true);
            assert_eq!(
                crate::settings::Settings::load()?.file_view.tree,
                expected_tree
            );
            assert!(desk.file_selection.paths.contains(&selected.path));
            assert_eq!(desk.file.as_ref(), Some(&selected));
            if expected_tree {
                let request = desk.browser.search_request;
                let loaded = desk.browser.result.clone().unwrap();
                let assert_next_frame = |desk: &mut Desk, notes_visible| {
                    let labels = frame(desk, vec![]);
                    let shown = |name| {
                        labels
                            .iter()
                            .any(|(label, pos)| label == name && pos.x > 180.0)
                    };
                    assert_eq!(shown("notes.txt"), notes_visible);
                    assert!(shown("ignored.txt"));
                    assert_eq!(desk.browser.search_request, request);
                    assert!(Arc::ptr_eq(desk.browser.result.as_ref().unwrap(), &loaded));
                    assert!(desk.file_selection.paths.contains(&selected.path));
                    assert_eq!(desk.file.as_ref(), Some(&selected));
                };
                let directory = find(&mut desk, "docs", true);
                assert!(directory.x < name.x);
                assert_eq!(name.y - directory.y, 20.0);
                let arrow = egui::pos2(198.0, directory.y);
                click(&mut desk, arrow, PointerButton::Primary);
                assert_next_frame(&mut desk, false);
                click(&mut desk, arrow, PointerButton::Primary);
                assert_next_frame(&mut desk, true);
                click(&mut desk, directory, PointerButton::Secondary);
                let collapse = find(&mut desk, "折叠全部", false);
                click(&mut desk, collapse, PointerButton::Primary);
                assert_next_frame(&mut desk, false);
                click(&mut desk, directory, PointerButton::Secondary);
                let expand = find(&mut desk, "展开全部", false);
                click(&mut desk, expand, PointerButton::Primary);
                assert_next_frame(&mut desk, true);
                let group = find(&mut desk, "未修改", true);
                click(&mut desk, group, PointerButton::Primary);
                assert_next_frame(&mut desk, false);
                click(&mut desk, group, PointerButton::Primary);
                assert_next_frame(&mut desk, true);
            } else {
                let directory = find(&mut desk, "docs", true);
                click(&mut desk, directory, PointerButton::Secondary);
                find(&mut desk, "查看历史", false);
                assert!(
                    !frame(&mut desk, vec![])
                        .iter()
                        .any(|(label, _)| matches!(label.as_str(), "折叠全部" | "展开全部"))
                );
                click(&mut desk, name, PointerButton::Primary);
            }
        }
        let original = crate::git::fixture_command(root)
            .args(["rev-parse", "HEAD~1"])
            .output()?;
        let id = String::from_utf8(original.stdout)?;
        for theme in ["cool-light", "warm-dark"] {
            themes.iter().find(|t| t.id == theme).unwrap().apply(&ctx);
            let name = find(&mut desk, "notes.txt", true);
            if theme == "warm-dark" {
                click(&mut desk, name, PointerButton::Primary);
                shortcut(
                    &mut desk,
                    egui::Key::L,
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                );
                assert!(desk.browser.log.is_none());
            } else {
                click(&mut desk, name, PointerButton::Secondary);
                let item = find(&mut desk, "逐行追溯 (Blame)", false);
                click(&mut desk, item, PointerButton::Primary);
            }
            let link = find(&mut desk, &id[..8], false);
            click(&mut desk, link, PointerButton::Primary);
            find(&mut desk, "提交详情", false);
            let start = Instant::now();
            loop {
                frame(&mut desk, vec![]);
                let log = desk.browser.log.as_ref().unwrap();
                if let Some(Ok(details)) = &log.details {
                    assert_eq!(log.rows[log.selected.unwrap()].commit.id, id.trim());
                    assert_eq!(details.message.trim(), "Add notes");
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(6));
            }
            // Exercise the desktop viewport branch as well as the embedded test renderer.
            ctx.set_embed_viewports(false);
            egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
                assert_eq!(viewport.ids.parent, egui::ViewportId::ROOT);
                assert_ne!(viewport.ids.this, viewport.ids.parent);
                assert_eq!(viewport.builder.resizable, Some(true));
                let mut input = egui::RawInput {
                    viewport_id: viewport.ids.this,
                    ..Default::default()
                };
                let child = input.viewports.entry(viewport.ids.this).or_default();
                child.parent = Some(viewport.ids.parent);
                child.outer_rect = Some(egui::Rect::from_min_size(
                    egui::pos2(1200.0, 40.0),
                    egui::vec2(970.0, 580.0),
                ));
                child.events.push(egui::ViewportEvent::Close);
                let _ = ctx.run(input, |ctx| (viewport.viewport_ui_cb)(ctx));
            });
            frame(&mut desk, vec![]);
            assert!(desk.browser.blame.is_none());
            assert!(desk.browser.log.is_some());
            ctx.set_embed_viewports(true);
            desk.browser.log = None;
            frame(&mut desk, vec![]);
        }
        let name = find(&mut desk, "notes.txt", true);
        click(&mut desk, name, PointerButton::Secondary);
        for visuals in [egui::Visuals::light(), egui::Visuals::dark()] {
            ctx.set_visuals(visuals);
            find(&mut desk, "打开", false);
            find(&mut desk, "打开文件管理器", false);
        }
        let log = find(&mut desk, "查看历史", false);
        click(&mut desk, log, PointerButton::Primary);
        assert_eq!(desk.browser.log.as_ref().unwrap().path, "docs/notes.txt");
        let started = Instant::now();
        while desk.browser.log.as_ref().unwrap().busy {
            frame(&mut desk, vec![]);
            assert!(started.elapsed() < Duration::from_secs(4));
        }
        assert_eq!(
            desk.browser.log.as_ref().unwrap().rows[0].commit.subject,
            "Add notes"
        );
        let start = Instant::now();
        loop {
            frame(&mut desk, vec![]);
            let log = desk.browser.log.as_ref().unwrap();
            if log.diff.as_ref().is_some_and(|d| !d.busy()) {
                assert_eq!(log.pair.as_ref().unwrap().right_path, "docs/notes.txt");
                assert!(
                    log.details
                        .as_ref()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .message
                        .contains("Add notes")
                );
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(6),
                "history diff did not load"
            );
        }
        let main_query = desk.file_query.clone();
        let main_file = desk.file.clone();
        desk.browser.log.as_mut().unwrap().files.options.tree = true;
        let start = Instant::now();
        let (directory, request) = loop {
            let labels = frame(&mut desk, vec![]);
            let files = &desk.browser.log.as_ref().unwrap().files;
            if files.requested.as_ref() == Some(&files.key())
                && matches!(files.result, Some(Ok(_)))
                && let Some((_, dir)) = labels.iter().find(|(name, dir)| {
                    name == "docs"
                        && dir.x > 450.0
                        && labels.iter().any(|(name, file)| {
                            name == "notes.txt"
                                && file.x > dir.x
                                && (file.y - dir.y - 20.0).abs() < 1.0
                        })
                })
            {
                break (*dir, files.request);
            }
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "missing history tree: {labels:?}"
            );
        };
        click(&mut desk, directory, PointerButton::Primary);
        copied.borrow_mut().clear();
        frame(&mut desk, vec![Event::Copy]);
        assert_eq!(copied.borrow().as_str(), "docs/notes.txt");
        press(&mut desk, egui::Key::Z);
        assert!(desk.dialog.is_none());
        for expanded in [false, true] {
            click(
                &mut desk,
                directory - egui::vec2(29.0, 0.0),
                PointerButton::Primary,
            );
            let labels = frame(&mut desk, vec![]);
            assert_eq!(
                labels.iter().any(|(name, pos)| name == "notes.txt"
                    && pos.x > directory.x
                    && (pos.y - directory.y - 20.0).abs() < 1.0),
                expanded
            );
            let log = desk.browser.log.as_ref().unwrap();
            assert_eq!(log.files.request, request);
            assert_eq!(log.file.as_ref().unwrap().path, "docs/notes.txt");
        }
        let history_file = find(&mut desk, "notes.txt", true);
        click(&mut desk, history_file, PointerButton::Primary);
        press(&mut desk, egui::Key::A);
        frame(&mut desk, vec![Event::Copy]);
        assert_eq!(copied.borrow().as_str(), "docs/notes.txt\n.gitignore");
        let history_field = find(&mut desk, "正则表达式…", true);
        click(&mut desk, history_field, PointerButton::Primary);
        frame(&mut desk, vec![Event::Text("gitignore$".into())]);
        let row = find(&mut desk, ".gitignore", true);
        click(&mut desk, row, PointerButton::Primary);
        assert_eq!(
            desk.browser
                .log
                .as_ref()
                .unwrap()
                .file
                .as_ref()
                .unwrap()
                .path,
            ".gitignore"
        );
        assert_eq!(desk.file_query, main_query);
        assert_eq!(desk.file, main_file);
        click(&mut desk, row, PointerButton::Secondary);
        let item = find(&mut desk, "查看历史", false);
        click(&mut desk, item, PointerButton::Primary);
        let start = Instant::now();
        loop {
            frame(&mut desk, vec![]);
            let log = desk.browser.log.as_ref().unwrap();
            if !log.busy {
                assert_eq!(log.path, ".gitignore");
                assert_eq!(log.rows.len(), 1);
                assert_eq!(log.rows[0].commit.subject, "Add notes");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(6));
        }
        desk.show_path_log(&ctx, ".gitignore".into(), false);
        desk.show_path_log(&ctx, "docs".into(), true);
        let start = Instant::now();
        loop {
            frame(&mut desk, vec![]);
            let log = desk.browser.log.as_ref().unwrap();
            if let Some(pair) = &log.pair {
                assert_eq!(log.path, "docs");
                assert_eq!(pair.right_path, "docs/notes.txt");
                assert!(matches!(pair.left, crate::git::Version::Empty));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(6));
        }
        desk.browser.log = None;
        frame(&mut desk, vec![]);
        let dir = find(&mut desk, "docs", true);
        click(&mut desk, dir, PointerButton::Secondary);
        find(&mut desk, "文件管理器", false);
        let log = find(&mut desk, "查看历史", false);
        click(&mut desk, log, PointerButton::Primary);
        let log = desk.browser.log.take().unwrap();
        assert!(log.directory);
        assert_eq!(log.path, "docs");
        frame(&mut desk, vec![]);
        let dir = find(&mut desk, "docs", false);
        click(&mut desk, dir, PointerButton::Primary);
        assert_eq!(desk.browser.folder, "docs");
        find(&mut desk, "notes.txt", true);
        assert_eq!(desk.file.as_ref().unwrap().path, "docs/notes.txt");
        assert!(desk.file_selection.paths.contains("docs/notes.txt"));
        let visible = frame(&mut desk, vec![]);
        assert!(visible.iter().any(|(s, _)| s == "notes.txt"));
        assert!(!visible.iter().any(|(s, _)| s == "ignored.txt"));
        // Exercise directory actions with a different file selected and the subtree folded.
        std::fs::create_dir_all(root.join("batch/child"))?;
        std::fs::write(root.join("batch/one.txt"), "first")?;
        std::fs::write(root.join("batch/child/two.txt"), "second")?;
        desk.browser.options = Options {
            tree: true,
            ..Default::default()
        };
        desk.file_query.clear();
        desk.browser.set_folder(String::new());
        wait_for_files(&mut desk, true);
        find(&mut desk, "one.txt", true);
        let other = find(&mut desk, "example.cs", true);
        click(&mut desk, other, PointerButton::Primary);
        let batch_directory = |desk: &mut Desk| {
            let start = Instant::now();
            loop {
                if let Some((_, at)) = frame(desk, vec![])
                    .into_iter()
                    .rfind(|(text, at)| text == "batch" && at.x > 180.0)
                {
                    break at;
                }
                assert!(start.elapsed() < Duration::from_secs(4));
            }
        };
        let batch = batch_directory(&mut desk);
        click(
            &mut desk,
            egui::pos2(198.0, batch.y),
            PointerButton::Primary,
        );
        let paths = ["batch/child/two.txt", "batch/one.txt"];
        let trash_label = format!("移到{}：目录内文件 (2)…", crate::desktop::TRASH_NAME);
        for (theme_id, label, expected_mode) in [
            (
                "cool-light",
                trash_label.as_str(),
                Some(crate::git::DeleteMode::Trash),
            ),
            (
                "warm-dark",
                "永久删除目录内文件 (2)…",
                Some(crate::git::DeleteMode::Permanent),
            ),
            ("warm-dark", "丢弃目录内改动 (2)…", None),
        ] {
            themes
                .iter()
                .find(|t| t.id == theme_id)
                .unwrap()
                .apply(&ctx);
            let batch = batch_directory(&mut desk);
            click(&mut desk, batch, PointerButton::Secondary);
            let item = find(&mut desk, label, false);
            click(&mut desk, item, PointerButton::Primary);
            let Some(crate::app::Dialog::Operation { operation, .. }) = desk.dialog.take() else {
                panic!("missing confirmation for {label}")
            };
            let mut affected = match operation {
                crate::git::Operation::DeleteFiles { paths, mode }
                    if Some(mode) == expected_mode =>
                {
                    paths
                }
                crate::git::Operation::DiscardFiles { tracked, untracked }
                    if tracked.is_empty() && expected_mode.is_none() =>
                {
                    untracked
                }
                _ => panic!("unexpected confirmation"),
            };
            affected.sort();
            assert_eq!(affected, paths);
            assert!(desk.file_selection.paths.contains("example.cs"));
        }
        for (label, staged) in [
            ("暂存目录内文件 (2)", true),
            ("取消暂存目录内文件 (2)", false),
        ] {
            let batch = batch_directory(&mut desk);
            click(&mut desk, batch, PointerButton::Secondary);
            frame(&mut desk, vec![]);
            let item = find(&mut desk, label, false);
            click(&mut desk, item, PointerButton::Primary);
            let start = Instant::now();
            loop {
                frame(&mut desk, vec![]);
                let area = if staged {
                    crate::git::Area::Staged
                } else {
                    crate::git::Area::Unstaged
                };
                if desk.operations.is_empty()
                    && desk.browser.result.as_ref().is_some_and(|result| {
                        paths.iter().all(|p| {
                            result
                                .listing
                                .files
                                .iter()
                                .any(|f| f.area == area && f.path == *p)
                        })
                    })
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "{label}: {:?}, busy: {:?}",
                    desk.browser.result.as_ref().map(|r| &r.listing.files),
                    desk.operations
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let output = crate::git::fixture_command(root)
                .args(["diff", "--cached", "--name-only"])
                .output()?;
            assert!(output.status.success());
            let expected = if staged {
                paths.join("\n")
            } else {
                String::new()
            };
            assert_eq!(String::from_utf8(output.stdout)?.trim(), expected);
        }
        // A selected directory's menu includes other selected rows.
        let batch = batch_directory(&mut desk);
        command_click(&mut desk, batch);
        click(&mut desk, batch, PointerButton::Secondary);
        let copy = find(&mut desk, "复制路径", false);
        click(&mut desk, copy, PointerButton::Primary);
        assert_eq!(
            copied.borrow().as_str(),
            format!("{}\nexample.cs", paths.join("\n"))
        );
        press(&mut desk, egui::Key::Z);
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::Operation {
            operation: crate::git::Operation::DiscardFiles { untracked, .. }, ..
        }) if untracked.len() == 3)
        );

        // Follow the two files across index refreshes, excluding a previously staged sibling.
        std::fs::write(root.join("batch/already.txt"), "already staged")?;
        git(&["add", "batch/already.txt"])?;
        wait_for_files(&mut desk, true);
        find(&mut desk, "already.txt", true);
        let other = find(&mut desk, "example.cs", true);
        click(&mut desk, other, PointerButton::Primary);
        let batch = batch_directory(&mut desk);
        let row_has_color = |pos, color| {
            row_backgrounds
                .borrow()
                .iter()
                .any(|(rect, fill)| rect.contains(pos) && *fill == color)
        };
        for id in ["cool-light", "warm-dark", "custom"] {
            themes
                .iter()
                .find(|theme| theme.id == id)
                .unwrap()
                .apply(&ctx);
            let colors = crate::theme::palette(&ctx);
            frame(&mut desk, vec![Event::PointerMoved(batch)]);
            frame(&mut desk, vec![]);
            assert!(
                row_has_color(batch, colors.hover),
                "directory hover in {id}"
            );
            click(&mut desk, batch, PointerButton::Primary);
            frame(&mut desk, vec![]);
            assert!(
                row_has_color(batch, colors.selection),
                "directory selection in {id}"
            );
            assert!(crate::ui_inspector::file_control_focused(&ctx));
            let arrow = egui::pos2(198.0, batch.y);
            click(&mut desk, arrow, PointerButton::Primary);
            let child = find(&mut desk, "child", true);
            assert!(row_has_color(child, colors.selection), "subfolder in {id}");
            assert_eq!(desk.file_selection.paths.len(), 2);
            click(&mut desk, arrow, PointerButton::Primary);
            assert!(desk.operations.insert(root.into()));
            click(&mut desk, batch, PointerButton::Secondary);
            let discard = find(&mut desk, "丢弃所选改动 (2)…", false);
            click(&mut desk, discard, PointerButton::Primary);
            assert!(desk.dialog.is_none());
            desk.operations.remove(root);
            // Dismiss the disabled menu, then select a different row for the next hover.
            click(&mut desk, Pos2::new(5.0, 550.0), PointerButton::Primary);
            click(&mut desk, other, PointerButton::Primary);
        }
        click(&mut desk, batch, PointerButton::Primary);
        assert_eq!(
            desk.file_selection.paths,
            BTreeSet::from(paths.map(String::from))
        );
        frame(&mut desk, vec![Event::Copy]);
        assert_eq!(copied.borrow().as_str(), paths.join("\n"));
        for destination in [crate::git::Area::Staged, crate::git::Area::Unstaged] {
            press(&mut desk, egui::Key::T);
            let start = Instant::now();
            loop {
                frame(&mut desk, vec![]);
                if desk.operations.is_empty()
                    && desk.file_selection.area == Some(destination)
                    && desk.browser.result.as_ref().is_some_and(|r| {
                        paths.iter().all(|p| {
                            r.listing
                                .files
                                .iter()
                                .any(|f| f.area == destination && f.path == *p)
                        })
                    })
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "directory shortcut to {destination:?}"
                );
            }
            assert_eq!(
                desk.file_selection.paths,
                BTreeSet::from(paths.map(String::from))
            );
            let index = crate::git::fixture_command(root)
                .args(["diff", "--cached", "--name-only"])
                .output()?;
            assert!(index.status.success());
            let expected = if destination == crate::git::Area::Staged {
                format!("batch/already.txt\n{}", paths.join("\n"))
            } else {
                "batch/already.txt".into()
            };
            assert_eq!(String::from_utf8(index.stdout)?.trim(), expected);
        }
        press(&mut desk, egui::Key::Z);
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::Operation {
            operation: crate::git::Operation::DiscardFiles { tracked, untracked }, ..
        }) if tracked.is_empty() && untracked == paths)
        );
        press(&mut desk, egui::Key::D);
        assert!(
            matches!(desk.dialog.take(), Some(crate::app::Dialog::Operation {
            operation: crate::git::Operation::DeleteFiles { paths: selected, .. }, ..
        }) if selected == paths)
        );
        desk.browser.options.tree = false;
        let mut large: Vec<_> = (0..100_000)
            .map(|i| entry(&format!("assets/Item{i:06}.cs"), '='))
            .collect();
        large.push(entry("src/ItemModified.cs", 'M'));
        large.push(entry("src/ItemMod.cs", '?'));
        desk.settings.search_ignore_exceptions.clear();
        desk.browser.ignored_scope = crate::git::IgnoredScope::None;
        desk.browser.paths = Some(Arc::new(Paths::new(&large, &[])));
        desk.browser.folder.clear();
        desk.browser.options.regex = false;
        desk.file_query.clear();
        let field = find(&mut desk, "模糊搜索…", false);
        click(&mut desk, field, PointerButton::Primary);
        let start = Instant::now();
        frame(&mut desk, vec![Event::Text("item".into())]);
        let broad = desk.browser.search_request;
        let first_frame = start.elapsed();
        let start = Instant::now();
        frame(&mut desk, vec![Event::Text("mod".into())]);
        let second_frame = start.elapsed();
        assert_eq!(desk.file_query, "itemmod");
        assert!(desk.browser.search_request > broad);
        find(&mut desk, "ItemModified.cs", true);
        let result = desk.browser.result.as_ref().unwrap();
        assert_eq!(result.listing.files.len(), 2);
        assert_eq!(result.listing.files[0].code, 'M');
        assert_eq!(result.listing.files[1].code, '?');
        let mut broad_key = desk.browser.search_key.clone().unwrap();
        broad_key.query = "item".into();
        let start = Instant::now();
        let baseline = broad_key
            .search(desk.browser.paths.as_ref().unwrap(), || false)
            .unwrap();
        assert_eq!(baseline.listing.files.len(), 100_002);
        eprintln!(
            "100002-path replay: broad query computation {:?}, input frames {:?} and {:?}",
            start.elapsed(),
            first_frame,
            second_frame
        );

        // The selected file falls below the viewport when the scope widens.
        let mut paths: Vec<_> = (0..120)
            .map(|i| {
                entry(
                    &format!("{}/{i:03}/file.txt", if i < 60 { "a" } else { "z" }),
                    'M',
                )
            })
            .collect();
        paths.push(entry("docs/notes.txt", 'M'));
        desk.browser.paths = Some(Arc::new(Paths::new(&paths, &[])));
        desk.file_query.clear();
        desk.browser.options.sort = Sort::Path;
        for tree in [false, true] {
            desk.browser.options.tree = tree;
            desk.browser.set_folder("docs".into());
            find(&mut desk, "notes.txt", true);
            let root_button = find(&mut desk, "整个仓库", false);
            click(&mut desk, root_button, PointerButton::Primary);
            let started = Instant::now();
            loop {
                let drawn = frame(&mut desk, vec![]);
                if desk
                    .browser
                    .result
                    .as_ref()
                    .is_some_and(|r| r.listing.files.len() == 121)
                {
                    assert!(drawn.iter().any(|(s, _)| s == "notes.txt"));
                    assert_eq!(desk.file.as_ref().unwrap().path, "docs/notes.txt");
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(4));
            }
        }
        desk.browser.set_folder("empty".into());
        find(&mut desk, "未找到匹配的文件", true);
        assert!(desk.file_selection.paths.is_empty());
        assert!(desk.comparison.is_none());

        desk.browser.set_folder(String::new());
        desk.browser.paths = Some(Arc::new(Paths::new(
            &[
                entry("alpha/img_vs.png", 'M'),
                entry("beta/img_vs.png", 'M'),
                entry("alpha/img_vs.png.meta", 'M'),
            ],
            &[],
        )));
        desk.browser.options.fuzzy_sort = Sort::Grouped;
        desk.browser.options.regex = false;
        desk.file_query = "img_vs.png".into();
        for theme in ["cool-light", "warm-dark"] {
            themes.iter().find(|t| t.id == theme).unwrap().apply(&ctx);
            find(&mut desk, "img_vs.png.meta", true);
            let labels = frame(&mut desk, vec![]);
            let dirs: Vec<_> = labels
                .iter()
                .filter(|(name, pos)| name == "alpha" && pos.x > 180.0)
                .map(|(_, pos)| *pos)
                .collect();
            assert_eq!(dirs.len(), 2, "{labels:?}");
            let arrow = egui::pos2(198.0, dirs[0].y);
            click(&mut desk, arrow, PointerButton::Primary);
            let labels = frame(&mut desk, vec![]);
            assert_eq!(
                labels
                    .iter()
                    .filter(|(name, pos)| name == "img_vs.png" && pos.y > dirs[0].y)
                    .count(),
                1
            );
            assert!(labels.iter().any(|(name, _)| name == "img_vs.png.meta"));
            click(&mut desk, arrow, PointerButton::Primary);
            click(&mut desk, dirs[1], PointerButton::Primary);
            assert_eq!(
                desk.file_selection.paths,
                BTreeSet::from(["alpha/img_vs.png.meta".into()])
            );
        }

        for pane in Pane::ALL {
            let sibling = if pane == Pane::Files {
                Pane::Diff
            } else {
                Pane::Files
            };
            desk.settings.layout.root = crate::layout::Node::Pane(sibling);
            desk.reveal_pane(pane);
            preview_pane.set(pane);
            frame(&mut desk, vec![]);
            click(&mut desk, menu_center.get(), PointerButton::Primary);
            let hide = find(&mut desk, "隐藏此窗格", false);
            click(&mut desk, hide, PointerButton::Primary);
            assert_eq!(
                crate::settings::Settings::load()?.layout.root,
                crate::layout::Node::Pane(sibling)
            );
            desk.apply_layout_action(crate::ui_layout::LayoutAction::Toggle(pane));
            assert!(crate::settings::Settings::load()?.layout.root.has(pane));
        }
        desk.settings.layout.root = crate::layout::Node::Pane(Pane::Files);
        preview_pane.set(Pane::Files);
        frame(&mut desk, vec![]);
        click(&mut desk, menu_center.get(), PointerButton::Primary);
        let hide = find(&mut desk, "隐藏此窗格", false);
        click(&mut desk, hide, PointerButton::Primary);
        assert!(desk.settings.layout.root.has(Pane::Files));

        Ok(())
    }
}
