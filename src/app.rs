use crate::builtin_diff::{self, ActiveDiff};
use crate::git::{
    self, AfterSuccess, Area, Change, Commit, Compare, ConfirmedChange, CurrentHead, Details,
    History, HistoryScope, ImmediateChange, Operation, RecoveryState, Reference, RefreshScope,
    Status, StatusScope, Submodule, TargetedRead, TrackingState,
};
use crate::history::{HistoryCache, HistoryView, SearchDirection, SearchPage};
use crate::logging::{self, Presentation, ReadLog};
use crate::settings::{self, Settings, Tool};
use crate::tasks::{ReadKind, Scheduler};
use crate::theme::{self, Theme, ThemeAction, ThemeSelection};
use crate::timing::{FrameCapture, Timings};
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;

type Outcome<T> = std::result::Result<T, String>;
const STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(25);
const INDEX_STATUS_COALESCE: Duration = Duration::from_millis(250);

enum Work<'a> {
    Read,
    Latest(ReadKind, &'a Path, u64),
    Write,
}

enum Event {
    FileIndex(u64, Arc<crate::file_browser::Paths>),
    DirectorySearch(u64, Result<Vec<String>, String>),
    FileSearch(u64, Option<crate::file_browser::SearchResult>),
    FileCatalog(u64, Outcome<Vec<Change>>),
    PathFiles(
        u64,
        Outcome<(
            Arc<crate::file_browser::Paths>,
            bool,
            crate::file_browser::SearchResult,
        )>,
    ),
    PathDetails(u64, Outcome<(Details, Vec<String>)>),
    PathLog(u64, Outcome<(Option<String>, Vec<git::PathCommit>)>),
    Blame(u64, Outcome<git::Blame>),
    Added(Outcome<Vec<PathBuf>>, bool),
    History(PathBuf, u64, Result<Option<HistoryView>>),
    HistorySearch(u64, u64, Outcome<SearchPage>),
    Status {
        path: PathBuf,
        request: u64,
        files: Result<Status>,
        submodules: Option<Result<Vec<Submodule>>>,
        recovery: Option<Result<(git::WorktreeGitDir, Option<RecoveryState>)>>,
    },
    Details(u64, u64, Selection, Outcome<Details>),
    CopyCommitMessage(PathBuf, u64, Outcome<String>),
    TrackingOptions(PathBuf, u64, Outcome<Option<git::TrackingOptions>>),
    Operation(PathBuf, u64, Operation, Result<(String, AfterSuccess)>),
    OperationReadback(PathBuf, u64, Result<Option<ConfirmedChange>>),
    RebaseMessage(PathBuf, u64, git::RebaseMessageRequest),
    FilesOpened(PathBuf, OpenResult),
}

pub(crate) enum FileOpen {
    Default(PathBuf),
    App(&'static crate::desktop_apps::Installed, PathBuf),
    Folder(PathBuf, Vec<PathBuf>),
    Compare(Box<(Tool, Compare)>),
}

#[derive(Default)]
struct OpenResult {
    dirs: Vec<TempDir>,
    failures: usize,
    first_error: Option<String>,
    failed_stage: &'static str,
}

impl OpenResult {
    fn run(root: &Path, jobs: Vec<FileOpen>) -> Self {
        let mut result = Self::default();
        for job in jobs {
            let mut stage = "prepare";
            let (path, outcome): (&Path, Result<()>) = match &job {
                FileOpen::Default(path) => (path, crate::desktop::Action::Open.run(path)),
                FileOpen::App(app, path) => (path, app.launch(path)),
                FileOpen::Folder(folder, files) => {
                    (folder, crate::desktop::Action::Reveal(files).run(folder))
                }
                FileOpen::Compare(comparison) => {
                    let (tool, pair) = comparison.as_ref();
                    let started = (|| -> Result<()> {
                        let launch = settings::prepare_external(root, pair, tool)?;
                        stage = "launch";
                        let mut dir = Some(launch.dir);
                        for invocation in &launch.commands {
                            let mut process = settings::start_external(root, invocation)?;
                            // A detached GUI may still need its snapshots after the process exits.
                            result.dirs.extend(dir.take());
                            std::thread::spawn(move || {
                                let _ = process.wait();
                            });
                        }
                        Ok(())
                    })();
                    (Path::new(&pair.right_path), started)
                }
            };
            if let Err(error) = outcome {
                result.failures += 1;
                if result.first_error.is_none() {
                    result.failed_stage = stage;
                    result.first_error = Some(format!("无法打开 {}：{error:#}", path.display()));
                }
            }
        }
        result
    }
}

#[derive(Default)]
pub(crate) struct Repository {
    pub history: Option<HistoryView>,
    history_overlay: Option<History>,
    pub status: Option<Status>,
    git_directory: Option<git::WorktreeGitDir>,
    pub recovery: Option<RecoveryState>,
    pub recovery_verified: bool,
    pub rebase_message: Option<RebaseMessageEdit>,
    submodules: Option<Vec<Submodule>>,
    pub history_busy: bool,
    pub status_busy: bool,
    pub status_error: Option<String>,
    pub history_error: Option<String>,
    pub filter: HistoryScope,
    history_viewport: Range<usize>,
    search_viewport: Option<Vec<usize>>,
    history_pending_window: Option<Range<usize>>,
    history_failed_window: Option<Range<usize>>,
    history_cancel: Option<Arc<AtomicBool>>,
    history_request: u64,
    history_on_demand: bool,
    draft: String,
    pub amend_head: Option<String>,
    status_request: u64,
    status_read_scope: Option<StatusScope>,
    operation: OperationCompletion,
    status_checked: Option<Instant>,
    visible_history_request: Option<u64>,
    visible_status_request: Option<u64>,
    status_warning: Option<Instant>,
    submodule_warning: Option<Instant>,
    refresh_on_focus: bool,
}

#[derive(Default)]
struct OperationCompletion {
    request: u64,
    pending: RefreshScope,
    after_frame: Followup,
    feedback: Option<(String, bool)>,
}

#[derive(Default)]
enum Followup {
    #[default]
    Idle,
    Read(TargetedRead),
    Refresh(Instant),
}

impl OperationCompletion {
    fn owns(&self, request: u64) -> bool {
        self.request == request
    }

    fn begin(&mut self, request: u64, refresh: RefreshScope) -> RefreshScope {
        self.request = request;
        self.after_frame = Followup::Idle;
        self.pending.union(refresh)
    }

    fn finish(&mut self, refresh: RefreshScope, readback: Option<TargetedRead>, now: Instant) {
        self.pending = self.pending.union(refresh);
        self.after_frame = if self.pending.is_empty() {
            Followup::Idle
        } else {
            readback.map_or_else(
                || {
                    let delay = if self.pending == RefreshScope::FILES {
                        INDEX_STATUS_COALESCE
                    } else {
                        Duration::ZERO
                    };
                    Followup::Refresh(now + delay)
                },
                Followup::Read,
            )
        };
    }

    fn ready_followup(&mut self, now: Instant) -> Result<Followup, Duration> {
        if let Followup::Refresh(deadline) = self.after_frame
            && deadline > now
        {
            return Err(deadline - now);
        }
        Ok(std::mem::take(&mut self.after_frame))
    }
}

impl Repository {
    pub(crate) fn normal_writes_available(&self) -> bool {
        self.recovery_verified && self.recovery.is_none()
    }

    pub(crate) fn conflicts(&self) -> usize {
        self.status.as_ref().map_or(0, Status::conflict_count)
    }

    pub fn changes(&self) -> &[Change] {
        self.status.as_ref().map_or(&[], |status| &status.files)
    }

    pub fn history_info(&self) -> Option<&History> {
        self.history_overlay
            .as_ref()
            .or_else(|| self.history.as_ref().map(|history| &history.cache.info))
    }

    pub fn head_row(&self) -> Option<usize> {
        let history = self.history.as_ref()?;
        let head = &self.history_info()?.head;
        if head == &history.cache.info.head {
            return history.summary.head_row;
        }
        let head = head.as_ref()?;
        history
            .cached_rows()
            .find_map(|(index, row)| (head == &row.commit.id).then_some(index))
    }

    fn update_reference(&mut self, reference: Reference) {
        if let Some(history) = self.history.as_ref() {
            let overview = self
                .history_overlay
                .get_or_insert_with(|| history.cache.info.clone());
            set_reference(overview, reference);
        }
    }

    fn update_head(&mut self, head: CurrentHead, switch_branch: bool) {
        let Some(history) = self.history.as_ref() else {
            return;
        };
        let located = history
            .cached_rows()
            .any(|(_, row)| row.commit.id == head.id && row.commit.parents == head.parents);
        if !located && !switch_branch {
            return;
        }
        let overview = self
            .history_overlay
            .get_or_insert_with(|| history.cache.info.clone());
        overview.branch = head.branch().to_owned();
        if let Some(name) = head.reference {
            let mut reference = overview
                .refs
                .iter()
                .find(|reference| reference.name == name)
                .cloned()
                .unwrap_or(Reference {
                    name,
                    target: head.id.clone(),
                    upstream: None,
                    symbolic: false,
                });
            if reference.target != head.id {
                reference.target.clone_from(&head.id);
                if let Some(upstream) = &mut reference.upstream {
                    upstream.state = TrackingState::Unknown;
                }
            }
            set_reference(overview, reference);
        }
        overview.head = located.then_some(head.id);
    }

    fn invalidate_operation_reads(&mut self, request: u64, scope: RefreshScope) {
        if scope.status.is_some() {
            self.status_request = request;
            self.status_busy = true;
        }
        if scope.history {
            self.history_request = request;
            self.history_busy = true;
            self.history_pending_window = None;
            if let Some(cancel) = self.history_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    fn focus_refresh_delay(&self, now: Instant) -> Option<Duration> {
        (self.refresh_on_focus && !self.status_busy).then(|| {
            self.status_checked.map_or(Duration::ZERO, |checked| {
                STATUS_REFRESH_INTERVAL.saturating_sub(now.saturating_duration_since(checked))
            })
        })
    }

    fn cached_head_for_file_refresh(
        &self,
        scope: StatusScope,
        now: Instant,
    ) -> Option<Option<String>> {
        self.status
            .as_ref()
            .filter(|_| {
                scope == StatusScope::Files
                    && self.submodules.is_some()
                    && self.submodule_warning.is_none()
                    && self.status_checked.is_some_and(|checked| {
                        now.saturating_duration_since(checked) < STATUS_REFRESH_INTERVAL
                    })
            })
            .map(|status| status.head.clone())
    }
}

fn needs_submodule_refresh(cached_head: Option<&Option<String>>, result: &Result<Status>) -> bool {
    cached_head.is_none_or(|head| {
        result
            .as_ref()
            .is_ok_and(|status| &status.head != head || status.has_submodule_changes())
    })
}

fn set_reference(history: &mut History, reference: Reference) {
    match history
        .refs
        .binary_search_by(|entry| entry.name.cmp(&reference.name))
    {
        Ok(index) => history.refs[index] = reference,
        Err(index) => history.refs.insert(index, reference),
    }
}

fn index_destination(source: Area) -> Area {
    if source == Area::Staged {
        Area::Unstaged
    } else {
        Area::Staged
    }
}

pub(crate) struct RepositoryRow {
    pub path: PathBuf,
    pub depth: usize,
    pub submodule: Option<bool>,
}

#[derive(Clone, Debug)]
pub(crate) enum Selection {
    Worktree,
    Commit {
        right: Box<Commit>,
        left: Option<Box<Commit>>,
        right_position: Option<(u64, usize)>,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum CommitClick {
    Single,
    Compare,
    Range,
}

#[derive(Clone)]
struct CommitAnchor {
    commit: Box<Commit>,
    position: (u64, usize),
}

#[derive(Default)]
pub(crate) struct CommitRangeSelection {
    anchor: Option<CommitAnchor>,
    end: Option<usize>,
}

impl CommitRangeSelection {
    fn select(
        &mut self,
        position: (u64, usize),
        commit: &Commit,
        extend: bool,
    ) -> Option<CommitAnchor> {
        if extend
            && let Some(anchor) = &self.anchor
            && anchor.position.0 == position.0
        {
            self.end = (anchor.position.1 != position.1).then_some(position.1);
            return self.end.map(|_| anchor.clone());
        }
        self.anchor = Some(CommitAnchor {
            commit: Box::new(commit.clone()),
            position,
        });
        self.end = None;
        None
    }

    pub(crate) fn contains(&self, generation: u64, row: usize) -> bool {
        let (Some(anchor), Some(end)) = (&self.anchor, self.end) else {
            return false;
        };
        let (snapshot, start) = anchor.position;
        snapshot == generation && (start.min(end)..=start.max(end)).contains(&row)
    }
}

#[derive(Default)]
pub(crate) struct FileSelection {
    pub area: Option<Area>,
    pub paths: BTreeSet<String>,
    pub anchor: Option<String>,
    pub directories: BTreeSet<crate::ui_inspector::DirectoryKey>,
    pub index_request: Option<u64>,
}

impl FileSelection {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn select_area(&mut self, area: Area) {
        self.index_request = None;
        if self.area != Some(area) {
            self.clear();
            self.area = Some(area);
        }
    }

    pub(crate) fn select_single(&mut self, file: &Change) {
        self.clear();
        self.area = Some(file.area);
        self.anchor = Some(file.path.clone());
        self.paths.insert(file.path.clone());
    }

    fn track_index_operation(&mut self, request: u64, operation: &Operation) {
        self.index_request = None;
        if !self.directories.is_empty()
            && self.area == operation.index_source()
            && let Operation::Stage(paths) | Operation::Unstage(paths) = operation
        {
            let affected: BTreeSet<_> = paths.iter().collect();
            if self.paths.iter().all(|path| affected.contains(path)) {
                self.index_request = Some(request);
            }
        }
    }

    fn follow_index_operation(&mut self, request: u64, files: &[Change]) {
        if self.index_request != Some(request) {
            return;
        }
        self.index_request = None;
        let Some(source) = self.area else { return };
        let destination = index_destination(source);
        let moved: BTreeSet<_> = files
            .iter()
            .filter(|file| file.area == destination && self.paths.contains(&file.path))
            .map(|file| file.path.clone())
            .collect();
        if !moved.is_empty() {
            self.area = Some(destination);
            self.paths = moved;
            self.move_directories(destination);
        }
    }
}

struct HistorySearch {
    request: u64,
    generation: u64,
    query: String,
    canceled: Arc<AtomicBool>,
    rows: Vec<usize>,
    next: Option<usize>,
    focus_new: bool,
    exhausted: bool,
    result: Option<Outcome<SearchPage>>,
}

pub(crate) struct TrackingDialog {
    pub root: PathBuf,
    request: u64,
    pub from_push: bool,
    pub options: Option<Outcome<git::TrackingOptions>>,
    pub selected_upstream: Option<usize>,
    pub selected_remote: Option<usize>,
    pub publish: bool,
}

pub(crate) enum Dialog {
    OpenFiles {
        root: PathBuf,
        jobs: Vec<FileOpen>,
    },
    WorkbookMerge(Box<crate::ui_dialogs::WorkbookMergeDialog>),
    ResetCommit {
        root: PathBuf,
        commit: Box<Commit>,
        mode: git::ResetMode,
    },
    Operation {
        root: PathBuf,
        operation: Operation,
        title: &'static str,
        question: String,
    },
    Tracking(TrackingDialog),
    NewBranch {
        root: PathBuf,
        name: String,
        remote: Option<String>,
    },
    NewCommitReference {
        root: PathBuf,
        commit: Box<Commit>,
        name: String,
        tag: bool,
    },
    CherryPickMerge {
        root: PathBuf,
        commit: Box<Commit>,
        mainline: Option<usize>,
    },
    AbortRebaseMessage {
        root: PathBuf,
        editor: u64,
    },
    Forget(PathBuf),
}

pub(crate) struct RebaseMessageEdit {
    pub id: u64,
    pub commit: Option<String>,
    pub draft: String,
    pub visible: bool,
    pub focus: bool,
    original: String,
    reply: Sender<git::RebaseMessageReply>,
}

pub(crate) struct Desk {
    #[cfg(windows)]
    pub window_chrome: Option<crate::window_chrome::WindowChrome>,
    #[cfg(target_os = "macos")]
    pub(crate) native_menu: Option<crate::macos_menu::NativeMenu>,
    pub settings: Settings,
    pub(crate) arranging_layout: bool,
    pub(crate) hidden_output_layout: Option<crate::layout::Node>,
    pub themes: Vec<Theme>,
    pub(crate) theme_selection: ThemeSelection,
    active_theme: usize,
    system_theme: Option<egui::Theme>,
    pub active: Option<PathBuf>,
    pub repos: HashMap<PathBuf, Repository>,
    restore_active: Option<PathBuf>,
    pub selection: Selection,
    pub commit_range: CommitRangeSelection,
    pub details: Option<Details>,
    pub details_error: Option<String>,
    pub details_busy: bool,
    pub save_icon: egui::TextureHandle,
    pub file: Option<Change>,
    pub file_selection: FileSelection,
    pub comparison: Option<Compare>,
    pub diff: Option<Box<dyn ActiveDiff>>,
    pub editor: String,
    pub search: String,
    pub branch_query: String,
    pub file_query: String,
    pub browser: crate::file_browser::Browser,
    pub reset_file_scroll: bool,
    pub reveal_conflict: bool,
    pub search_row: Option<usize>,
    history_search: Option<HistorySearch>,
    pub scroll_to: Option<usize>,
    pub dialog: Option<Dialog>,
    pub(crate) updater: crate::updater::Updater,
    pub tools_open: bool,
    pub import_message: String,
    pub status_message: String,
    pub status_is_error: bool,
    status_from_operation: bool,
    pub operations: HashSet<PathBuf>,
    pub force_text: bool,
    pub show_full_line: Option<String>,
    pub graph_reset: u64,
    pub focused: bool,
    writes_enabled: bool,
    requests: u64,
    details_request: u64,
    copy_message_request: u64,
    external_dirs: Vec<TempDir>,
    timings: Option<Timings>,
    presentation: Option<Presentation>,
    frame_capture: Option<FrameCapture>,
    tasks: Scheduler,
    events: Sender<Event>,
    inbox: Receiver<Event>,
}

fn readable<T>(result: Result<T>) -> Outcome<T> {
    result.map_err(|error| format!("{error:#}"))
}

impl Desk {
    pub fn new(
        creation: &eframe::CreationContext<'_>,
        paths: Vec<PathBuf>,
        import_tools: bool,
        started: Instant,
    ) -> Self {
        let ctx = &creation.egui_ctx;
        let restoring = Instant::now();
        let (events, inbox) = unbounded();
        let (mut settings, mut warning, writes_enabled) = match Settings::load() {
            Ok(settings) => (settings, None, true),
            Err(error) => {
                tracing::warn!(action = "load", "settings_failed");
                (Settings::default(), Some(error.to_string()), false)
            }
        };
        normalize_repositories(&mut settings);
        for path in paths {
            let path = match git::root(&path) {
                Ok(root) => root,
                Err(error) => {
                    tracing::warn!(origin = "command_line", "repository_add_failed");
                    warning
                        .get_or_insert_with(|| format!("无法打开 {}：{error:#}", path.display()));
                    continue;
                }
            };
            if !settings
                .repositories
                .iter()
                .any(|old| same_path(old, &path))
            {
                tracing::info!(
                    worktree = logging::worktree_id(&path),
                    origin = "command_line",
                    "repository_added"
                );
                settings.repositories.push(path);
            }
        }
        let import_message = if import_tools {
            match settings::smartgit_preferences()
                .ok_or_else(|| anyhow::anyhow!("找不到 SmartGit preferences.yml"))
                .and_then(|path| settings.import_tools(&path))
            {
                Ok(count) => format!("已导入 {count} 条 SmartGit diff 规则"),
                Err(error) => error.to_string(),
            }
        } else {
            String::new()
        };
        let initial = settings
            .active
            .as_deref()
            .and_then(|active| {
                settings
                    .repositories
                    .iter()
                    .filter(|path| same_path(path, active) || is_descendant(active, path))
                    .min_by_key(|path| path.components().count())
                    .cloned()
            })
            .or_else(|| settings.repositories.first().cloned());
        let restore_active = settings.active.clone().filter(|active| {
            initial
                .as_ref()
                .is_some_and(|path| is_descendant(active, path))
        });
        tracing::debug!(
            repositories = settings.repositories.len(),
            elapsed_ms = logging::millis(restoring.elapsed()),
            "session_restored"
        );
        let themes_path = settings::themes_path();
        if let Err(error) = theme::install_examples(&themes_path) {
            warning.get_or_insert_with(|| format!("写入示例主题失败：{error}"));
        }
        let status_is_error = warning.is_some();
        let themes = Theme::load(&themes_path);
        let theme_selection = ThemeSelection::resolve(&themes, &settings);
        let system_theme = ctx.system_theme();
        let active_theme = theme_selection.active(system_theme);
        let theme = &themes[active_theme];
        theme.apply(ctx);
        let browser = crate::file_browser::Browser {
            options: settings.file_view,
            ..Default::default()
        };
        let mut desk = Self {
            #[cfg(windows)]
            window_chrome: crate::window_chrome::WindowChrome::install(creation, theme),
            #[cfg(target_os = "macos")]
            native_menu: None,
            settings,
            arranging_layout: false,
            hidden_output_layout: None,
            themes,
            theme_selection,
            active_theme,
            system_theme,
            active: None,
            repos: HashMap::new(),
            restore_active,
            selection: Selection::Worktree,
            commit_range: CommitRangeSelection::default(),
            details: None,
            details_error: None,
            details_busy: false,
            save_icon: crate::ui::load_save_icon(ctx),
            file: None,
            file_selection: FileSelection::default(),
            comparison: None,
            diff: None,
            editor: String::new(),
            search: String::new(),
            branch_query: String::new(),
            file_query: String::new(),
            browser,
            reset_file_scroll: false,
            reveal_conflict: false,
            search_row: None,
            history_search: None,
            scroll_to: None,
            dialog: None,
            updater: crate::updater::Updater::new(),
            tools_open: false,
            import_message,
            status_message: warning.unwrap_or_default(),
            status_is_error,
            status_from_operation: false,
            writes_enabled,
            operations: HashSet::new(),
            force_text: false,
            show_full_line: None,
            graph_reset: 0,
            focused: true,
            requests: 0,
            copy_message_request: 0,
            details_request: 0,
            external_dirs: Vec::new(),
            timings: Timings::open(started),
            presentation: None,
            frame_capture: FrameCapture::from_environment(),
            tasks: Scheduler::new(),
            events,
            inbox,
        };
        if let Some(path) = initial {
            desk.activate_path(ctx, path);
        }
        desk.tasks.read(Box::new(git::log_version));
        desk.updater.check(ctx, false);
        desk
    }

    fn next(&mut self) -> u64 {
        self.requests += 1;
        self.requests
    }

    fn submit(
        &self,
        ctx: &egui::Context,
        work: Work<'_>,
        task: impl FnOnce() -> Event + Send + 'static,
    ) {
        let events = self.events.clone();
        let ctx = ctx.clone();
        let task = Box::new(move || {
            let _ = events.send(task());
            ctx.request_repaint();
        });
        match work {
            Work::Read => self.tasks.read(task),
            Work::Latest(kind, path, request) => self.tasks.latest(kind, path, request, task),
            Work::Write => self.tasks.write(task),
        }
    }

    pub fn tell(&mut self, message: impl Into<String>, error: bool) {
        self.status_message = message.into();
        self.status_is_error = error;
        self.status_from_operation = false;
    }

    pub(crate) fn open_workbook_merge(
        &mut self,
        ctx: &egui::Context,
        root: PathBuf,
        path: String,
        stages: git::ConflictStages,
    ) {
        let (send, receive) = std::sync::mpsc::channel();
        self.dialog = Some(Dialog::WorkbookMerge(Box::new(
            crate::ui_dialogs::WorkbookMergeDialog::new(root.clone(), path.clone(), receive),
        )));
        let repaint = ctx.clone();
        self.tasks.read(Box::new(move || {
            let result = readable(crate::workbook_merge::Merge::open(&root, path, stages))
                .map(std::sync::Arc::new);
            let _ = send.send(result);
            repaint.request_repaint();
        }));
    }

    fn tell_operation(&mut self, path: &Path, message: impl Into<String>, error: bool) {
        let message = message.into();
        if self.active.as_deref() == Some(path) {
            self.tell(message.clone(), error);
            self.status_from_operation = true;
        }
        if let Some(state) = self.repos.get_mut(path) {
            state.operation.feedback = Some((message, error));
        }
    }

    pub(crate) fn change_theme(&mut self, ctx: &egui::Context, action: ThemeAction) {
        action.apply(&mut self.settings, &self.themes);
        self.theme_selection = ThemeSelection::resolve(&self.themes, &self.settings);
        self.save();
        ctx.request_repaint();
    }

    pub(crate) fn sync_theme(&mut self, ctx: &egui::Context) {
        let system_theme = ctx.system_theme().or(self.system_theme);
        let index = self.theme_selection.active(system_theme);
        let theme = &self.themes[index];
        if index != self.active_theme {
            theme.apply(ctx);
        }
        // winit updates the native frame on system changes even in Refdesk's manual mode.
        #[cfg(windows)]
        if (index != self.active_theme || system_theme != self.system_theme)
            && let Some(chrome) = &self.window_chrome
        {
            chrome.apply_theme(theme);
        }
        self.active_theme = index;
        self.system_theme = system_theme;
    }

    pub fn save(&mut self) {
        if self.writes_enabled
            && let Err(error) = self.settings.save()
        {
            tracing::warn!(action = "save", "settings_failed");
            self.tell(format!("保存配置失败：{error:#}"), true);
        }
    }

    pub fn state(&self) -> Option<&Repository> {
        self.active.as_ref().and_then(|path| self.repos.get(path))
    }

    pub fn repository_rows(&self) -> Vec<RepositoryRow> {
        let mut attached = HashSet::new();
        let mut visited = HashSet::new();
        let mut registered: Vec<_> = self.settings.repositories.iter().collect();
        // Visit parents first so an old standalone entry can be attached even
        // if it was saved before its parent.
        registered.sort_by_key(|path| path.components().count());
        for root in registered {
            if attached.contains(root) {
                continue;
            }
            let mut pending = vec![root];
            while let Some(path) = pending.pop() {
                if visited.insert(path) {
                    for module in self.submodules(path) {
                        attached.insert(&module.path);
                        if module.available {
                            pending.push(&module.path);
                        }
                    }
                }
            }
        }
        let mut pending: Vec<_> = self
            .settings
            .repositories
            .iter()
            .rev()
            .filter(|path| !attached.contains(path))
            .map(|path| (0, path, None))
            .collect();
        let mut rows = Vec::new();
        visited.clear();
        while let Some((depth, path, submodule)) = pending.pop() {
            if visited.insert(path) {
                rows.push(RepositoryRow {
                    path: path.clone(),
                    depth,
                    submodule,
                });
                if submodule != Some(false) {
                    pending.extend(
                        self.submodules(path)
                            .iter()
                            .rev()
                            .map(|module| (depth + 1, &module.path, Some(module.available))),
                    );
                }
            }
        }
        rows
    }

    fn submodules(&self, path: &Path) -> &[Submodule] {
        self.repos
            .get(path)
            .and_then(|state| state.submodules.as_deref())
            .unwrap_or_default()
    }

    fn restore_repository(&mut self, ctx: &egui::Context, parent: &Path) {
        let Some(target) = self.restore_active.take() else {
            return;
        };
        let module = self.submodules(parent).iter().find(|module| {
            same_path(&target, &module.path) || is_descendant(&target, &module.path)
        });
        if let Some(path) = module
            .filter(|module| module.available)
            .map(|module| module.path.clone())
        {
            if !same_path(&target, &path) {
                self.restore_active = Some(target);
            }
            self.activate_path(ctx, path);
        } else if module.is_none()
            && let Some(path) = self
                .settings
                .repositories
                .iter()
                .find(|path| same_path(path, &target))
        {
            self.activate_path(ctx, path.clone());
        } else {
            self.settings.active = self.active.clone();
            self.save();
        }
    }

    pub fn choose_repository(&self, ctx: &egui::Context) {
        self.submit(ctx, Work::Read, || {
            Event::Added(
                readable((|| {
                    let Some(path) = rfd::FileDialog::new()
                        .set_title("选择 Git 工作树")
                        .pick_folder()
                    else {
                        return Ok(Vec::new());
                    };
                    Ok(vec![git::root(&path)?])
                })()),
                true,
            )
        });
    }

    pub fn discover_worktrees(&self, ctx: &egui::Context) {
        let Some(root) = self.active.clone() else {
            return;
        };
        self.submit(ctx, Work::Read, move || {
            Event::Added(readable(git::worktrees(&root)), false)
        });
    }

    pub fn activate(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.restore_active.take().is_some() && self.active.as_ref() == Some(&path) {
            self.settings.active = Some(path);
            self.save();
            return;
        }
        self.activate_path(ctx, path);
    }

    fn activate_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.active.as_ref() == Some(&path) {
            return;
        }
        if matches!(self.dialog, Some(Dialog::Tracking(_))) {
            self.dialog = None;
        }
        if let Some(previous) = self.active.clone() {
            self.deactivate_history(&previous);
            self.tasks.cancel(&previous, Some(ReadKind::Details));
            self.tasks.cancel(&previous, Some(ReadKind::Diff));
        }
        self.tasks.set_active(Some(path.clone()));
        if let Some(previous) = self
            .active
            .as_ref()
            .and_then(|path| self.repos.get_mut(path))
        {
            previous.draft = std::mem::take(&mut self.editor);
        }
        if let Some(timings) = &mut self.timings {
            timings.activate(&path);
        }
        self.active = Some(path.clone());
        self.settings.active = Some(self.restore_active.clone().unwrap_or_else(|| path.clone()));
        self.repos
            .entry(path.clone())
            .or_insert_with(|| Repository {
                filter: self
                    .settings
                    .branch_selection
                    .get(&path)
                    .cloned()
                    .unwrap_or_default(),
                ..Repository::default()
            });
        if let Some((message, error)) = self.repos[&path].operation.feedback.clone() {
            self.tell(message, error);
            self.status_from_operation = true;
        } else if self.status_from_operation {
            self.tell("", false);
        }
        self.selection = Selection::Worktree;
        self.commit_range = CommitRangeSelection::default();
        self.details_busy = false;
        self.details = None;
        self.details_error = None;
        self.details_request = self.next();
        self.clear_diff();
        self.search.clear();
        self.branch_query.clear();
        self.file_query.clear();
        self.browser.reset();
        self.file_selection.clear();
        self.cancel_history_search();
        self.search_row = None;
        self.scroll_to = None;
        self.graph_reset += 1;
        self.editor =
            std::mem::take(&mut self.repos.get_mut(&path).expect("active repository").draft);

        let activation = self.next();
        let state = self.repos.get_mut(&path).expect("active repository");
        self.presentation = Some(Presentation::activate(
            &path,
            activation,
            state.history.is_some(),
            state.status.is_some(),
        ));
        state.search_viewport = None;
        state.history_viewport = 0..2;
        if let Some(edit) = &mut state.rebase_message {
            edit.focus = true;
        }
        if let Some(history) = &state.history {
            history.cache.set_active(true);
        } else if !state.history_busy {
            self.request_history(ctx, &path);
        }
        self.request_status(ctx, &path, true, StatusScope::Files);
        self.save();
    }

    pub fn forget(&mut self, ctx: &egui::Context, path: &Path) {
        if self.operations.contains(path) {
            return;
        }
        self.settings.repositories.retain(|entry| entry != path);
        self.tasks.cancel(path, None);
        self.deactivate_history(path);
        if let Some(state) = self.repos.remove(path)
            && let Some(cancel) = state.history_cancel
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.settings.branch_selection.remove(path);
        if self.active.as_ref().is_some_and(|active| {
            active == path || !self.repository_rows().iter().any(|row| &row.path == active)
        }) {
            self.tasks.set_active(None);
            if let Some(active) = self.active.clone() {
                self.deactivate_history(&active);
                self.tasks.cancel(&active, Some(ReadKind::Details));
                self.tasks.cancel(&active, Some(ReadKind::Diff));
            }
            self.cancel_history_search();
            self.active = None;
            self.browser.reset();
            self.presentation = None;
            self.restore_active = None;
            self.settings.active = None;
            self.selection = Selection::Worktree;
            self.commit_range = CommitRangeSelection::default();
            self.file_selection.clear();
            self.details = None;
            self.details_busy = false;
            self.details_request = self.next();
            self.clear_diff();
            if let Some(next) = self.settings.repositories.first().cloned() {
                self.activate(ctx, next);
            }
        }
        self.save();
    }

    pub fn request_history(&mut self, ctx: &egui::Context, path: &Path) {
        self.queue_history(ctx, path, "request", false, None);
    }

    fn deactivate_history(&mut self, path: &Path) {
        if self.active.as_deref() == Some(path)
            && let Some(presentation) = &mut self.presentation
        {
            presentation.deactivate();
        }
        self.tasks.cancel(path, Some(ReadKind::HistorySearch));
        if let Some(history) = self
            .repos
            .get_mut(path)
            .and_then(|state| state.history.as_mut())
        {
            history.pages.clear();
            let cache = Arc::clone(&history.cache);
            cache.set_active(false);
            self.tasks.read(Box::new(move || cache.pause_if_inactive()));
        }
    }

    fn queue_history(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        source: &'static str,
        check_superproject: bool,
        filter_log: Option<(&'static str, usize)>,
    ) {
        let active = self.active.as_deref() == Some(path);
        if active {
            self.cancel_history_search();
            self.search_row = None;
        }
        let request = self.next();
        if active && let Some(presentation) = &mut self.presentation {
            let previous =
                presentation.change_history_filter(request, filter_log, self.timings.is_some());
            if let Some(timings) = &mut self.timings {
                if let Some(previous) = previous {
                    timings.history_filter_finished("history-filter-superseded", path, previous);
                }
                if let Some((_, checked_refs)) = filter_log {
                    timings.history_filter_requested(path, request, checked_refs);
                }
            }
        }
        let state = self
            .repos
            .entry(path.to_owned())
            .or_insert_with(|| Repository {
                filter: self
                    .settings
                    .branch_selection
                    .get(path)
                    .cloned()
                    .unwrap_or_default(),
                ..Repository::default()
            });
        if state.history_viewport.is_empty() {
            state.search_viewport = None;
            state.history_viewport = 0..2;
        }
        let canceled = Arc::new(AtomicBool::new(false));
        if let Some(previous) = state.history_cancel.replace(Arc::clone(&canceled)) {
            previous.store(true, Ordering::Relaxed);
        }
        if let Some(history) = &state.history {
            let cache = Arc::clone(&history.cache);
            cache.set_active(false);
            self.tasks.read(Box::new(move || cache.pause_if_inactive()));
        }
        state.history_pending_window = None;
        state.history_failed_window = None;
        state.history_request = request;
        state.history_busy = true;
        state.history_error = None;
        let root = path.to_owned();
        let filter = state.filter.clone();
        let range = state.history_viewport.clone();
        let log = ReadLog::queue("history", path, request);
        self.submit(
            ctx,
            Work::Latest(ReadKind::History, path, request),
            move || {
                let started = Instant::now();
                let result = (|| {
                    if check_superproject && git::has_superproject(&root)? {
                        return Ok(None);
                    }
                    let cache = HistoryCache::open(&root, &filter, active)?;
                    let summary =
                        cache.load_through(range.end.saturating_sub(1).max(1), &canceled)?;
                    let pages = if active {
                        cache.window(range, summary, Default::default())?
                    } else {
                        Default::default()
                    };
                    tracing::debug!(
                        worktree = log.worktree,
                        request,
                        source,
                        active,
                        commits = summary.loaded,
                        page_size = git::PAGE,
                        pages = pages.len(),
                        has_more = summary.has_more,
                        "history_built"
                    );
                    Ok(Some(HistoryView {
                        cache,
                        summary,
                        pages,
                        generation: request,
                    }))
                })();
                let outcome = match &result {
                    Ok(Some(_)) => "ok",
                    Ok(None) => "on_demand",
                    Err(_) if canceled.load(Ordering::Relaxed) => "canceled",
                    Err(_) => "failed",
                };
                log.complete(started, outcome);
                Event::History(root, request, result)
            },
        );
    }

    fn request_status(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        force: bool,
        scope: StatusScope,
    ) {
        let request = self.next();
        let state = self.repos.entry(path.to_owned()).or_default();
        let now = Instant::now();
        if state.operation.pending.status.is_some()
            && !matches!(state.operation.after_frame, Followup::Idle)
        {
            if force && scope == StatusScope::Full {
                state.operation.pending.status = Some(StatusScope::Full);
                if let Followup::Refresh(deadline) = &mut state.operation.after_frame {
                    *deadline = now;
                    ctx.request_repaint();
                }
            }
            return;
        }
        if state.status_busy && !force {
            return;
        }
        if !force
            && state
                .status_checked
                .is_some_and(|checked| checked.elapsed() < STATUS_REFRESH_INTERVAL)
        {
            return;
        }
        state.status_request = request;
        state.status_busy = true;
        state.status_error = None;
        let cached_head = state.cached_head_for_file_refresh(scope, now);
        let cached_git_dir = state.git_directory.clone();
        state.status_read_scope = Some(if cached_head.is_some() {
            StatusScope::Files
        } else {
            StatusScope::Full
        });
        if cached_head.is_none() {
            state.refresh_on_focus = false;
        }
        let root = path.to_owned();
        let log = ReadLog::queue("status", path, request);
        self.submit(
            ctx,
            Work::Latest(ReadKind::Status, path, request),
            move || {
                let started = Instant::now();
                let result = git::status(&root);
                let submodules = needs_submodule_refresh(cached_head.as_ref(), &result)
                    .then(|| git::submodules(&root));
                let outcome = if result.is_ok() && submodules.as_ref().is_none_or(Result::is_ok) {
                    "ok"
                } else {
                    "failed"
                };
                log.complete(started, outcome);
                let recovery = result.as_ref().ok().map(|status| {
                    let dir = match cached_git_dir.filter(|dir| dir.path.is_dir()) {
                        Some(dir) => dir,
                        None => git::worktree_git_dir(&root)?,
                    };
                    let recovery = git::recovery_state(&root, &dir, status.head.as_deref())?;
                    Ok((dir, recovery))
                });
                Event::Status {
                    path: root,
                    request,
                    files: result,
                    submodules,
                    recovery,
                }
            },
        );
    }

    pub(crate) fn request_operation_followups(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let pending: Vec<_> = self
            .repos
            .iter_mut()
            .filter(|(path, _)| !self.operations.contains(*path))
            .filter_map(|(path, state)| {
                let step = match state.operation.ready_followup(now) {
                    Ok(step) => step,
                    Err(delay) => {
                        ctx.request_repaint_after(delay);
                        return None;
                    }
                };
                (!matches!(step, Followup::Idle)).then(|| {
                    (
                        path.clone(),
                        state.operation.request,
                        state.operation.pending,
                        step,
                    )
                })
            })
            .collect();
        for (path, request, scope, step) in pending {
            match step {
                Followup::Read(probe) => {
                    let root = path.clone();
                    let log = ReadLog::queue("operation_readback", &path, request);
                    self.submit(
                        ctx,
                        Work::Latest(ReadKind::OperationReadback, &path, request),
                        move || {
                            let started = Instant::now();
                            let result = probe.read(&root);
                            log.complete(started, if result.is_ok() { "ok" } else { "failed" });
                            Event::OperationReadback(root, request, result)
                        },
                    );
                }
                Followup::Refresh(_) => {
                    if scope.history {
                        self.request_history(ctx, &path);
                    }
                    if let Some(status) = scope.status {
                        self.request_status(ctx, &path, true, status);
                    }
                }
                Followup::Idle => {}
            }
        }
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.active.clone() {
            self.request_history(ctx, &path);
            self.request_status(ctx, &path, true, StatusScope::Full);
        }
    }

    pub fn filter(&mut self, ctx: &egui::Context, filter: HistoryScope) {
        let Some(path) = self.active.clone() else {
            return;
        };
        let state = self.repos.entry(path.clone()).or_default();
        if state.filter == filter {
            return;
        }
        state.filter = filter.clone();
        let filter_log = match &filter {
            HistoryScope::Head => ("head", 1),
            HistoryScope::All => ("all", 0),
            HistoryScope::Selected(refs) => ("selected", refs.len()),
        };
        self.settings.branch_selection.insert(path.clone(), filter);
        state.search_viewport = None;
        state.history_viewport = 0..2;
        self.graph_reset += 1;
        self.search_row = None;
        self.queue_history(ctx, &path, "filter", false, Some(filter_log));
        self.save();
    }

    pub fn request_history_window(
        &mut self,
        ctx: &egui::Context,
        range: Range<usize>,
        near_end: bool,
        wanted: Option<Vec<usize>>,
    ) {
        let Some(path) = self.active.clone() else {
            return;
        };
        let request = self.requests + 1;
        let state = self.repos.get_mut(&path).expect("active repository");
        state.history_viewport = range.clone();
        let Some(history) = &mut state.history else {
            return;
        };
        if state.search_viewport != wanted {
            state.history_failed_window = None;
        }
        state.search_viewport.clone_from(&wanted);
        history.pages.retain(|page, _| {
            wanted.as_ref().map_or_else(
                || range.contains(page),
                |pages| pages.binary_search(page).is_ok(),
            )
        });
        let summary = history.summary;
        let extend = near_end && summary.has_more && state.history_error.is_none();
        let missing = wanted.as_ref().map_or_else(
            || {
                (range.start..range.end.min(summary.page_count()))
                    .any(|page| !history.pages.contains_key(&page))
            },
            |pages| pages.iter().any(|page| !history.pages.contains_key(page)),
        );
        if state.history_busy
            || state.history_failed_window.as_ref() == Some(&range)
            || !(extend || missing)
        {
            return;
        }
        self.requests = request;
        state.history_request = request;
        state.history_busy = true;
        state.history_pending_window = Some(range.clone());
        let canceled = Arc::new(AtomicBool::new(false));
        state.history_cancel = Some(Arc::clone(&canceled));
        let cache = Arc::clone(&history.cache);
        let pages = history.pages.clone();
        let generation = history.generation;
        let root = path.clone();
        let log = ReadLog::queue("history", &path, request);
        self.submit(
            ctx,
            Work::Latest(ReadKind::History, &path, request),
            move || {
                let started = Instant::now();
                let source = if extend { "more" } else { "cache_window" };
                let loaded_before = summary.loaded;
                let retained_pages = pages.len();
                let page_start = range.start;
                let page_end = range.end;
                let result = (|| {
                    let summary = if extend {
                        cache.load_through(summary.page_count() + 1, &canceled)?
                    } else {
                        summary
                    };
                    let pages = match wanted {
                        Some(pages_needed) => cache.sparse_window(&pages_needed, pages)?,
                        None => cache.window(range, summary, pages)?,
                    };
                    tracing::debug!(
                        worktree = log.worktree,
                        request,
                        generation,
                        source,
                        page_start,
                        page_end,
                        commits = summary.loaded,
                        commits_added = summary.loaded.saturating_sub(loaded_before),
                        pages = pages.len(),
                        cache_pages_read = pages.len().saturating_sub(retained_pages),
                        has_more = summary.has_more,
                        "history_window_loaded"
                    );
                    Ok(Some(HistoryView {
                        cache,
                        summary,
                        pages,
                        generation,
                    }))
                })();
                let outcome = if result.is_ok() {
                    "ok"
                } else if canceled.load(Ordering::Relaxed) {
                    "canceled"
                } else {
                    tracing::debug!(
                        worktree = log.worktree,
                        request,
                        generation,
                        source,
                        page_start,
                        page_end,
                        "history_window_failed"
                    );
                    "failed"
                };
                log.complete(started, outcome);
                Event::History(root, request, result)
            },
        );
        ctx.request_repaint();
    }

    fn cancel_history_search(&mut self) {
        if let Some(search) = self.history_search.take() {
            search.canceled.store(true, Ordering::Relaxed);
        }
    }

    pub fn request_history_search(
        &mut self,
        ctx: &egui::Context,
        query: &str,
        direction: Option<SearchDirection>,
    ) {
        if query.is_empty() {
            if self.history_search.is_some() {
                let generation = self
                    .state()
                    .and_then(|s| s.history.as_ref())
                    .map(|h| h.generation);
                self.scroll_to = match &self.selection {
                    Selection::Commit {
                        right_position: Some((g, row)),
                        ..
                    } if Some(*g) == generation => Some(*row),
                    _ => self.search_row,
                };
                self.search_row = None;
            }
            self.cancel_history_search();
            return;
        }
        let Some(path) = self.active.clone() else {
            return;
        };
        let state = &self.repos[&path];
        let Some(history) = &state.history else {
            return;
        };
        if state.history_busy && state.history_pending_window.is_none() {
            return;
        }
        let generation = history.generation;
        let cache = Arc::clone(&history.cache);
        let loaded = history.summary.loaded;
        let same = self
            .history_search
            .as_mut()
            .filter(|s| s.query == query && s.generation == generation);
        let (start, rows) = if let Some(search) = same {
            let Some(direction) = direction else { return };
            let anchor = self.search_row;
            let target = match direction {
                SearchDirection::Next => search
                    .rows
                    .get(anchor.map_or(0, |row| search.rows.partition_point(|&i| i <= row)))
                    .copied(),
                SearchDirection::Previous => {
                    let idx = anchor.map_or(0, |row| search.rows.partition_point(|&i| i < row));
                    idx.checked_sub(1)
                        .and_then(|i| search.rows.get(i))
                        .or(search.rows.last())
                        .copied()
                }
                _ => None,
            };
            if let Some(row) = target {
                self.search_row = Some(row);
                self.scroll_to = Some(row);
                search.exhausted = false;
                if search.result.is_none() {
                    search.focus_new = false;
                }
                return;
            }
            if search.result.is_none() {
                if !matches!(
                    direction,
                    SearchDirection::ScrollPage | SearchDirection::Previous
                ) {
                    search.focus_new = true;
                }
                return;
            }
            let Some(start) = search.next else {
                search.exhausted = true;
                return;
            };
            (start, std::mem::take(&mut search.rows))
        } else {
            self.search_row = None;
            (0, Vec::new())
        };
        self.cancel_history_search();
        let request = self.next();
        let canceled = Arc::new(AtomicBool::new(false));
        self.history_search = Some(HistorySearch {
            request,
            generation,
            query: query.into(),
            rows,
            next: Some(start),
            focus_new: !matches!(direction, Some(SearchDirection::ScrollPage)),
            exhausted: false,
            canceled: Arc::clone(&canceled),
            result: None,
        });
        let query = query.to_owned();
        let log = ReadLog::queue("history_search", &path, request);
        self.submit(
            ctx,
            Work::Latest(ReadKind::HistorySearch, &path, request),
            move || {
                let started = Instant::now();
                let result = cache.search_page(&query, start, &canceled);
                let outcome = match &result {
                    Ok(found) => {
                        tracing::debug!(
                            worktree = log.worktree,
                            request,
                            generation,
                            commits = loaded,
                            matches = found.matches.len(),
                            has_more = found.next.is_some(),
                            "history_search_finished"
                        );
                        "ok"
                    }
                    Err(_) if canceled.load(Ordering::Relaxed) => "canceled",
                    Err(error) => {
                        let (error_kind, exit_code) = git::error_kind(error);
                        tracing::warn!(
                            kind = "history_search",
                            worktree = log.worktree,
                            request,
                            generation,
                            error_kind,
                            exit_code,
                            "read_failed"
                        );
                        "failed"
                    }
                };
                log.complete(started, outcome);
                Event::HistorySearch(log.worktree, request, readable(result))
            },
        );
    }

    pub fn graph_matches(&self) -> &[usize] {
        self.history_search
            .as_ref()
            .map_or(&[], |s| s.rows.as_slice())
    }

    pub fn has_more_search_results(&self) -> bool {
        self.history_search
            .as_ref()
            .is_some_and(|s| s.next.is_some() && matches!(s.result, Some(Ok(_))))
    }

    pub fn graph_search_exhausted(&self) -> bool {
        self.history_search.as_ref().is_some_and(|s| s.exhausted)
    }

    pub fn history_search_result(&self) -> Option<&Outcome<SearchPage>> {
        self.history_search.as_ref()?.result.as_ref()
    }

    pub fn choose_worktree(&mut self) {
        if let Some(active) = &self.active {
            self.tasks.cancel(active, Some(ReadKind::Details));
        }
        self.selection = Selection::Worktree;
        self.commit_range = CommitRangeSelection::default();
        self.file_selection.clear();
        self.details_request = self.next();
        self.details_busy = false;
        self.details_error = None;
        self.details = None;
        self.clear_diff();
    }

    pub(crate) fn choose_commit(
        &mut self,
        ctx: &egui::Context,
        row: usize,
        item: Commit,
        click: CommitClick,
    ) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let Some(history) = &self.repos[&root].history else {
            return;
        };
        let generation = history.generation;
        let anchor = self.commit_range.select(
            (generation, row),
            &item,
            matches!(click, CommitClick::Range),
        );
        let current = match (click, &self.selection) {
            (CommitClick::Range, _) => anchor.map(|anchor| (anchor.commit, Some(anchor.position))),
            (
                CommitClick::Compare,
                Selection::Commit {
                    right,
                    right_position,
                    ..
                },
            ) if right.id != item.id => Some((right.clone(), *right_position)),
            _ => None,
        };
        if current.is_none()
            && let Selection::Commit {
                right, left: None, ..
            } = &self.selection
            && right.id == item.id
            && (self.details_busy || self.details.is_some())
        {
            return;
        }
        let loaded = history.summary.loaded;
        let cache = Arc::clone(&history.cache);
        let item = Box::new(item);
        self.selection = Selection::Commit {
            right: item.clone(),
            left: current.as_ref().map(|(commit, _)| commit.clone()),
            right_position: Some((generation, row)),
        };
        self.file_selection.clear();
        self.details_request = self.next();
        let request = self.details_request;
        self.details = None;
        self.details_error = None;
        self.details_busy = true;
        self.clear_diff();
        let path = root.clone();
        let log = ReadLog::queue("details", &path, request);
        self.submit(
            ctx,
            Work::Latest(ReadKind::Details, &path, request),
            move || {
                let started = Instant::now();
                let (left, right, right_position) = if let Some((commit, position)) = current {
                    let current_row = match position {
                        Some((snapshot, index)) if snapshot == generation => Some(index),
                        _ => match cache.position(loaded, &commit.id) {
                            Ok(index) => index,
                            Err(error) => {
                                let selection = Selection::Commit {
                                    right: item,
                                    left: Some(commit),
                                    right_position: Some((generation, row)),
                                };
                                log.complete(started, "failed");
                                return Event::Details(
                                    log.worktree,
                                    request,
                                    selection,
                                    Err(format!("{error:#}")),
                                );
                            }
                        },
                    };
                    if current_row.is_some_and(|index| row < index) {
                        (Some(commit), item, Some((generation, row)))
                    } else {
                        (
                            Some(item),
                            commit,
                            current_row.map(|index| (generation, index)),
                        )
                    }
                } else {
                    (None, item, Some((generation, row)))
                };
                let result = readable(git::details(&root, &right, left.as_deref()));
                log.complete(started, if result.is_ok() { "ok" } else { "failed" });
                Event::Details(
                    log.worktree,
                    request,
                    Selection::Commit {
                        right,
                        left,
                        right_position,
                    },
                    result,
                )
            },
        );
    }

    pub(crate) fn browse_context(&self) -> (Option<&str>, u64) {
        match &self.selection {
            Selection::Worktree => (
                None,
                self.state()
                    .and_then(|s| s.visible_status_request)
                    .unwrap_or(0),
            ),
            Selection::Commit { right, .. } => (Some(&right.id), self.details_request),
        }
    }

    pub(crate) fn prepare_browser(&mut self, ctx: &egui::Context, expanded: bool) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let (revision, generation) = self.browse_context();
        let revision = revision.map(str::to_owned);
        if self.browser.source.as_ref() != Some(&(revision.clone(), generation)) {
            if self
                .browser
                .source
                .as_ref()
                .is_none_or(|(old, _)| old != &revision)
            {
                self.browser.catalog = None;
                self.browser.folded_dirs = Default::default();
            }
            self.browser.source = Some((revision.clone(), generation));
            self.browser.request = 0;
            self.browser.invalidate();
        }
        let exceptions = self.settings.search_ignore_exceptions.get(&root);
        let searching = !self.file_query.trim().is_empty();
        let scope = if revision.is_some() {
            git::IgnoredScope::None
        } else if searching && self.browser.options.respect_ignores {
            match exceptions {
                Some(paths) if !paths.is_empty() => git::IgnoredScope::Paths(paths.clone()),
                _ => git::IgnoredScope::None,
            }
        } else if searching || self.browser.options.ignored {
            git::IgnoredScope::All
        } else {
            git::IgnoredScope::None
        };
        if scope != self.browser.ignored_scope {
            self.browser.ignored_scope = scope;
            self.browser.catalog = None;
            self.browser.request = 0;
            self.browser.invalidate();
        }
        if expanded && self.browser.request == 0 {
            let ignored = self.browser.ignored_scope.clone();
            let request = self.next();
            self.browser.request = request;
            self.submit(
                ctx,
                Work::Latest(ReadKind::FileCatalog, &root.clone(), request),
                move || {
                    Event::FileCatalog(
                        request,
                        readable(git::browse_files(&root, revision.as_deref(), &ignored)),
                    )
                },
            );
        }
        if self.browser.paths.is_none()
            && self.browser.index_request == 0
            && (matches!(self.selection, Selection::Worktree) || self.details.is_some())
        {
            let changes = match &self.selection {
                Selection::Worktree => self.state().map(Repository::changes).unwrap_or_default(),
                Selection::Commit { .. } => self
                    .details
                    .as_ref()
                    .map(|d| d.files.as_slice())
                    .unwrap_or_default(),
            };
            let changes = changes.to_vec();
            let extras = self
                .browser
                .catalog
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .cloned();
            let request = self.next();
            self.browser.index_request = request;
            let root = self.active.as_ref().unwrap();
            self.submit(
                ctx,
                Work::Latest(ReadKind::FileIndex, root, request),
                move || {
                    Event::FileIndex(
                        request,
                        Arc::new(crate::file_browser::Paths::new(
                            &changes,
                            extras.as_deref().map(Vec::as_slice).unwrap_or_default(),
                        )),
                    )
                },
            );
        }
    }

    pub(crate) fn search_directories(&mut self, ctx: &egui::Context) {
        if self.browser.directory_query.trim().is_empty() || self.browser.directory_request != 0 {
            return;
        }
        let (Some(paths), Some(root)) = (self.browser.paths.clone(), self.active.clone()) else {
            return;
        };
        let request = self.next();
        self.browser.directory_request = request;
        let query = self.browser.directory_query.clone();
        let regex = self.browser.directory_regex;
        self.submit(
            ctx,
            Work::Latest(ReadKind::DirectorySearch, &root, request),
            move || Event::DirectorySearch(request, paths.search_directories(&query, regex)),
        );
    }

    pub(crate) fn file_search(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<Arc<crate::file_browser::SearchResult>> {
        let paths = self.browser.paths.clone()?;
        let grouped = matches!(self.selection, Selection::Worktree)
            && (self.browser.options.tree
                || self.browser.options.active_sort(&self.file_query)
                    == crate::file_browser::Sort::Grouped);
        let key = crate::file_browser::SearchKey {
            query: self.file_query.clone(),
            folder: self.browser.folder.clone(),
            options: self.browser.options,
            grouped,
        };
        if self.browser.search_key.as_ref() == Some(&key) {
            return self.browser.result.clone();
        }
        let request = self.next();
        self.browser.search_request = request;
        self.browser.search_key = Some(key.clone());
        self.browser.search_token = Arc::new(());
        let token = Arc::downgrade(&self.browser.search_token);
        let previous = self.browser.result.take();
        self.submit(
            ctx,
            Work::Latest(ReadKind::FileSearch, self.active.as_ref()?, request),
            move || {
                drop(previous);
                Event::FileSearch(request, key.search(&paths, || token.strong_count() == 0))
            },
        );
        None
    }

    pub(crate) fn show_path_log(&mut self, ctx: &egui::Context, path: String, directory: bool) {
        let revision = match &self.selection {
            Selection::Commit { right, .. } => Some(right.id.clone()),
            Selection::Worktree => None,
        };
        self.show_path_log_at(ctx, path, directory, revision, false);
    }

    pub(crate) fn show_history_file_log(
        &mut self,
        ctx: &egui::Context,
        path: String,
        directory: bool,
    ) {
        if let Some(id) = self
            .browser
            .log
            .as_ref()
            .and_then(|l| l.selected.map(|i| l.rows[i].commit.id.clone()))
        {
            self.show_path_log_at(ctx, path, directory, Some(id), false);
        }
    }

    pub(crate) fn start_blame(
        &mut self,
        ctx: &egui::Context,
        pair: Compare,
        old_path: Option<String>,
    ) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let (path, version) = if pair.right == git::Version::Empty {
            (pair.left_path, pair.left)
        } else {
            (pair.right_path, pair.right)
        };
        let request = self.next();
        self.browser.blame = Some(crate::blame::BlameWindow::new(request, &path, &version));
        self.submit(
            ctx,
            Work::Latest(ReadKind::Blame, &root.clone(), request),
            move || {
                Event::Blame(
                    request,
                    readable(git::blame(&root, &path, &version, old_path.as_deref())),
                )
            },
        );
    }

    pub(crate) fn show_path_log_at(
        &mut self,
        ctx: &egui::Context,
        path: String,
        directory: bool,
        revision: Option<String>,
        pin_revision: bool,
    ) {
        let mut log = crate::path_history::PathLog::new(
            path,
            directory,
            revision,
            self.settings.changes_only,
            self.browser.options,
        );
        log.pin_revision = pin_revision;
        self.browser.log = Some(log);
        self.more_path_log(ctx);
    }

    pub(crate) fn more_path_log(&mut self, ctx: &egui::Context) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let request = self.next();
        let Some(log) = &mut self.browser.log else {
            return;
        };
        let revision = log.revision.clone();
        log.request = request;
        log.busy = true;
        let path = log.path.clone();
        let directory = log.directory;
        let pin_revision = log.pin_revision;
        let skip = log.rows.len();
        self.submit(
            ctx,
            Work::Latest(ReadKind::PathLog, &root.clone(), request),
            move || {
                Event::PathLog(
                    request,
                    readable((|| {
                        let revision = match revision {
                            Some(id) => Some(id),
                            None => git::path_log_head(&root)?,
                        };
                        let rows = if pin_revision && let Some(id) = &revision {
                            git::blame_history(&root, id, &path)?
                        } else if let Some(id) = &revision {
                            git::path_log(&root, id, &path, directory, skip)?
                        } else {
                            Vec::new()
                        };
                        Ok((revision, rows))
                    })()),
                )
            },
        );
    }

    pub(crate) fn select_path_commit(&mut self, ctx: &egui::Context, index: usize) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let request = self.next();
        let Some(log) = &mut self.browser.log else {
            return;
        };
        let commit = log.rows[index].commit.clone();
        log.selected = Some(index);
        log.details_request = request;
        log.parents.clear();
        log.details = None;
        log.files.reset_commit();
        log.file = None;
        log.diff = None;
        log.pair = None;
        self.tasks.cancel(&root, Some(ReadKind::PathDiff));
        self.submit(
            ctx,
            Work::Latest(ReadKind::PathDetails, &root.clone(), request),
            move || Event::PathDetails(request, readable(git::path_details(&root, commit))),
        );
    }

    pub(crate) fn select_path_file(&mut self, ctx: &egui::Context, file: Change) {
        let request = self.next();
        let Some(root) = self.active.clone() else {
            return;
        };
        let Some(log) = &mut self.browser.log else {
            return;
        };
        let Some(Ok(details)) = &log.details else {
            return;
        };
        let pair = git::compare(&file, Some(details), None);
        let (session, job) = builtin_diff::registered(&pair).start(builtin_diff::Request {
            root: root.clone(),
            pair: pair.clone(),
            log: ReadLog::queue("path_diff", &root, request),
            ctx: ctx.clone(),
        });
        log.pair = Some(pair);
        log.diff = Some(session);
        log.file = Some(file);
        self.tasks.latest(ReadKind::PathDiff, &root, request, job);
    }

    pub(crate) fn search_path_files(&mut self, ctx: &egui::Context) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let Some(log) = &self.browser.log else { return };
        let (Some(index), Some(Ok(details))) = (log.selected, &log.details) else {
            return;
        };
        let files = &log.files;
        let key = files.key();
        if files.requested.as_ref() == Some(&key) {
            return;
        }
        let expanded = !key.query.trim().is_empty() || key.options.unchanged;
        let cached = files.paths.clone().filter(|_| !expanded || files.expanded);
        let expanded = expanded || cached.is_some() && files.expanded;
        let revision = log.rows[index].commit.id.clone();
        let details = Arc::clone(details);
        let request = self.next();
        let files = &mut self.browser.log.as_mut().unwrap().files;
        files.request = request;
        files.requested = Some(key.clone());
        files.result = None;
        files.token = Arc::new(());
        let token = Arc::downgrade(&files.token);
        self.submit(
            ctx,
            Work::Latest(ReadKind::PathFiles, &root.clone(), request),
            move || {
                let result = (|| {
                    let paths = if let Some(paths) = cached {
                        paths
                    } else {
                        let extras = if expanded {
                            git::browse_files(&root, Some(&revision), &git::IgnoredScope::None)?
                        } else {
                            Vec::new()
                        };
                        Arc::new(crate::file_browser::Paths::new(&details.files, &extras))
                    };
                    let listing = key
                        .search(&paths, || token.strong_count() == 0)
                        .ok_or_else(|| anyhow::anyhow!("请求已取消"))?;
                    Ok((paths, expanded, listing))
                })();
                Event::PathFiles(request, readable(result))
            },
        );
    }

    fn select_first_browse_file(&mut self, ctx: &egui::Context) {
        if !self.browser.select_first
            || self.details.is_none()
            || !matches!(self.selection, Selection::Commit { .. })
        {
            return;
        }
        let expanded = !self.file_query.trim().is_empty() || self.browser.options.unchanged;
        self.prepare_browser(ctx, expanded);
        if expanded && self.browser.catalog.is_none() {
            return;
        }
        let Some(result) = self.file_search(ctx) else {
            return;
        };
        self.browser.select_first = false;
        if let Some(file) = result.listing.files.first().cloned() {
            self.file_selection.select_single(&file);
            self.choose_file(ctx, file);
        }
    }

    pub fn choose_file(&mut self, ctx: &egui::Context, file: Change) {
        self.browser.select_first = false;
        self.force_text = false;
        let status = self.state().and_then(|state| state.status.as_ref());
        let pair = git::compare_status(&file, self.details.as_ref(), status);
        self.file = Some(file);
        self.comparison = Some(pair);
        self.request_diff(ctx);
    }

    fn reconcile_worktree_file(
        &mut self,
        ctx: &egui::Context,
        moved_to: Option<Area>,
        head_changed: bool,
    ) {
        if !matches!(self.selection, Selection::Worktree) {
            return;
        }
        let (Some(file), Some(state)) = (self.file.as_ref(), self.state()) else {
            return;
        };
        let preferred = moved_to.unwrap_or(file.area);
        let changes = state.changes();
        let next = changes
            .iter()
            .find(|change| change.path == file.path && change.area == preferred)
            .or_else(|| changes.iter().find(|change| change.path == file.path))
            .or_else(|| {
                changes.iter().find(|change| {
                    change.old_path.as_deref() == Some(file.path.as_str())
                        || file.old_path.as_deref() == Some(change.path.as_str())
                })
            });
        match next {
            Some(next)
                if moved_to.is_some()
                    || head_changed
                    || next != file
                    || next.code == 'U'
                        && self.comparison.as_ref()
                            != Some(&git::compare_status(
                                next,
                                self.details.as_ref(),
                                state.status.as_ref(),
                            )) =>
            {
                self.choose_file(ctx, next.clone());
            }
            None if file.browse_only() => {} // The full catalog confirms these paths after status refresh.
            None => self.clear_diff(),
            Some(_) => {}
        }
    }

    pub fn request_diff(&mut self, ctx: &egui::Context) {
        let (Some(root), Some(pair)) = (self.active.clone(), self.comparison.clone()) else {
            return;
        };
        self.diff = None;
        self.show_full_line = None;
        let request = self.next();
        let registered = builtin_diff::registered(&pair);
        let format = if self.force_text {
            builtin_diff::text()
        } else {
            registered
        };
        let log = ReadLog::queue("diff", &root, request);
        let (session, job) = format.start(builtin_diff::Request {
            root: root.clone(),
            pair,
            log,
            ctx: ctx.clone(),
        });
        self.diff = Some(session);
        self.tasks.latest(ReadKind::Diff, &root, request, job);
        ctx.request_repaint();
    }

    pub fn clear_diff(&mut self) {
        self.diff = None;
        if let Some(active) = &self.active {
            self.tasks.cancel(active, Some(ReadKind::Diff));
        }
        self.file = None;
        self.comparison = None;
        self.show_full_line = None;
    }

    pub fn copy_commit_id(&mut self, ctx: &egui::Context, id: String) {
        self.copy_message_request = self.next();
        ctx.copy_text(id);
    }

    pub fn copy_commit_message(&mut self, ctx: &egui::Context, id: String) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let request = self.next();
        self.copy_message_request = request;
        self.submit(ctx, Work::Read, move || {
            let result = readable(git::commit_message(&root, &id));
            Event::CopyCommitMessage(root, request, result)
        });
    }

    pub(crate) fn choose_tracking_branch(
        &mut self,
        ctx: &egui::Context,
        root: PathBuf,
        branch: Option<String>,
    ) {
        let request = self.next();
        self.dialog = Some(Dialog::Tracking(TrackingDialog {
            root: root.clone(),
            request,
            from_push: branch.is_none(),
            options: None,
            selected_upstream: None,
            selected_remote: None,
            publish: false,
        }));
        self.submit(ctx, Work::Read, move || {
            let result = git::tracking_options(&root, branch.as_deref())
                .map_err(|error| format!("{error:#}"));
            Event::TrackingOptions(root, request, result)
        });
    }

    fn finish_tracking_options(
        &mut self,
        path: PathBuf,
        request: u64,
        result: Outcome<Option<git::TrackingOptions>>,
    ) {
        let Some(Dialog::Tracking(dialog)) = &mut self.dialog else {
            return;
        };
        if path != dialog.root || request != dialog.request || self.active.as_ref() != Some(&path) {
            return;
        }
        match result {
            Ok(None) => {
                self.dialog = Some(Dialog::Operation {
                    root: path,
                    operation: Operation::Push,
                    title: "推送",
                    question: "按当前仓库的 Git 配置推送分支，并推送全部本地标签。".into(),
                });
            }
            Ok(Some(choices)) => {
                dialog.selected_upstream = choices.upstream.as_ref().and_then(|current| {
                    choices
                        .remote_branches
                        .iter()
                        .position(|name| name == current)
                });
                dialog.selected_remote = (choices.remotes.len() == 1).then_some(0);
                dialog.options = Some(Ok(choices));
            }
            Err(error) => dialog.options = Some(Err(error)),
        }
    }

    pub fn operate(&mut self, ctx: &egui::Context, root: PathBuf, operation: Operation) {
        let allowed = self.repos.get(&root).is_some_and(|state| match &operation {
            Operation::Recover { expected, action } => {
                self.active.as_ref() == Some(&root)
                    && state.recovery_verified
                    && !state.status_busy
                    && state.recovery.as_ref() == Some(expected.as_ref())
                    && expected.allows(*action, state.conflicts())
            }
            _ => !operation.requires_idle_worktree() || state.normal_writes_available(),
        });
        if !allowed {
            self.tell_operation(&root, "Git 操作状态待确认，请查看刷新后的工作树", true);
            self.request_status(ctx, &root, true, StatusScope::Full);
            return;
        }
        if !self.operations.insert(root.clone()) {
            return;
        }
        let request = self.next();
        if self.active.as_ref() == Some(&root) {
            self.file_selection
                .track_index_operation(request, &operation);
        }
        let state = self.repos.entry(root.clone()).or_default();
        let mut after = operation.after_success(state.status.as_ref());
        if after.refresh.status.is_some()
            && state.status_busy
            && state.status_request != state.operation.request
        {
            state.operation.pending.status =
                state.operation.pending.status.max(state.status_read_scope);
        }
        if after.refresh.history && state.history_busy && state.history_pending_window.is_none() {
            state.operation.pending.history = true;
        }
        let invalidated = state.operation.begin(request, after.refresh);
        state.invalidate_operation_reads(request, invalidated);
        self.tasks.cancel(&root, Some(ReadKind::OperationReadback));
        let worktree = logging::worktree_id(&root);
        let kind = operation.kind();
        let queued = Instant::now();
        tracing::info!(kind, worktree, request, "git_operation_requested");
        self.tell_operation(&root, "正在运行 Git…", false);
        let events = self.events.clone();
        let repaint = ctx.clone();
        self.submit(ctx, Work::Write, move || {
            let started = Instant::now();
            let queue_ms = logging::millis(started.duration_since(queued));
            tracing::debug!(kind, worktree, request, queue_ms, "git_operation_started");
            if let Some(probe) = &mut after.readback {
                probe.prepare(&root);
            }
            let result = if matches!(&operation, Operation::Recover { expected, action } if expected.kind == git::RecoveryKind::Rebase && *action != git::RecoveryAction::Abort) {
                operation.execute_with_editor(&root, Some(&mut |edit| {
                    let _ = events.send(Event::RebaseMessage(root.clone(), request, edit));
                    repaint.request_repaint();
                }))
            } else {
                operation.execute(&root)
            };
            let run_ms = logging::millis(started.elapsed());
            match &result {
                Ok(_) => tracing::info!(
                    kind,
                    worktree,
                    request,
                    queue_ms,
                    run_ms,
                    exit_code = 0,
                    "git_operation_succeeded"
                ),
                Err(error) => {
                    let (error_kind, exit_code) = git::error_kind(error);
                    tracing::warn!(
                        kind,
                        worktree,
                        request,
                        queue_ms,
                        run_ms,
                        error_kind,
                        exit_code,
                        "git_operation_failed"
                    );
                }
            }
            Event::Operation(
                root,
                request,
                operation,
                result.map(|message| (message, after)),
            )
        });
    }

    fn finish_operation(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        request: u64,
        operation: Operation,
        result: Result<(String, AfterSuccess)>,
    ) {
        let Some(state) = self
            .repos
            .get_mut(path)
            .filter(|state| state.operation.owns(request))
        else {
            return;
        };
        self.browser.invalidate();
        state.rebase_message = None;
        self.operations.remove(path);
        if matches!(&operation, Operation::SaveWorkbookConflict(_))
            && let Some(Dialog::WorkbookMerge(dialog)) = &mut self.dialog
            && dialog.root == path
        {
            dialog.saved = Some(
                result
                    .as_ref()
                    .map(|_| ())
                    .map_err(|error| format!("{error:#}")),
            );
        }
        let active = self.active.as_deref() == Some(path);
        match result {
            Ok((message, after)) => {
                if let Operation::Commit(message) | Operation::Amend { message, .. } = &operation {
                    state.amend_head = None;
                    let draft = if active {
                        &mut self.editor
                    } else {
                        &mut state.draft
                    };
                    if draft.trim() == message {
                        draft.clear();
                    }
                }
                let mut moved = None;
                match after.immediate {
                    ImmediateChange::None => {}
                    ImmediateChange::Reference(reference) => state.update_reference(reference),
                    ImmediateChange::Index {
                        source,
                        unconfirmed,
                    } => {
                        if let Some(status) = &mut state.status {
                            status.apply_index_operation(&operation, source, &unconfirmed);
                            if active && unconfirmed.is_empty() {
                                self.file_selection
                                    .follow_index_operation(request, &status.files);
                            }
                        }
                        if active
                            && self.file.as_ref().is_some_and(|file| {
                                operation.affects_index_path(&file.path)
                                    && !unconfirmed.contains(&file.path)
                            })
                        {
                            moved = Some(index_destination(source));
                        }
                    }
                }
                state
                    .operation
                    .finish(after.refresh, after.readback, Instant::now());
                state.invalidate_operation_reads(request, state.operation.pending);
                if let Some(destination) = moved {
                    self.reconcile_worktree_file(ctx, Some(destination), false);
                }
                if active
                    && matches!(self.selection, Selection::Worktree)
                    && self.file.as_ref().is_some_and(|file| match &operation {
                        Operation::ResolveConflict {
                            path,
                            choice: git::ConflictChoice::Recreate,
                            ..
                        } => file.path == *path,
                        Operation::SaveWorkbookConflict(save) => file.path == save.path(),
                        _ => false,
                    })
                {
                    self.request_diff(ctx);
                }
                let message = if message.is_empty() {
                    "Git 操作已完成".into()
                } else {
                    message
                };
                self.tell_operation(path, message, false);
            }
            Err(error) => {
                if self.file_selection.index_request == Some(request) {
                    self.file_selection.index_request = None;
                }
                if state.history_request == request {
                    state.history_busy = false;
                }
                if state.status_request == request {
                    state.status_busy = false;
                }
                state
                    .operation
                    .finish(operation.refresh_after_failure(), None, Instant::now());
                state.invalidate_operation_reads(request, state.operation.pending);
                let message = if matches!(operation, Operation::Stage(_)) {
                    format!("暂存失败 · {error:#}")
                } else {
                    format!("{error:#}")
                };
                self.tell_operation(path, message, true);
            }
        }
    }

    pub(crate) fn show_rebase_message(&mut self) {
        if let Some(edit) = self
            .active
            .as_ref()
            .and_then(|root| self.repos.get_mut(root))
            .and_then(|state| state.rebase_message.as_mut())
        {
            edit.visible = true;
            edit.focus = true;
        }
    }

    pub(crate) fn respond_to_rebase_message(&mut self, save: bool) {
        let Some(root) = self.active.clone() else {
            return;
        };
        let Some(state) = self.repos.get_mut(&root) else {
            return;
        };
        if save {
            if let Some(edit) = state.rebase_message.take() {
                if edit
                    .reply
                    .send(git::RebaseMessageReply::Save(edit.draft))
                    .is_ok()
                {
                    self.tell_operation(&root, "正在运行 Git…", false);
                } else {
                    self.tell_operation(&root, "Git 已结束这次编辑请求", true);
                }
            }
        } else if let Some(edit) = &mut state.rebase_message {
            edit.draft.clone_from(&edit.original);
            edit.visible = false;
        }
    }

    pub(crate) fn abort_rebase_message(&mut self, root: &Path, id: u64) {
        let edit = self.repos.get_mut(root).and_then(|state| {
            if state
                .rebase_message
                .as_ref()
                .is_some_and(|edit| edit.id == id)
            {
                state.rebase_message.take()
            } else {
                None
            }
        });
        if edit.is_some_and(|edit| edit.reply.send(git::RebaseMessageReply::Abort).is_ok()) {
            self.tell_operation(root, "正在中止变基…", false);
        } else {
            self.tell_operation(root, "Git 已结束这次编辑请求", true);
        }
    }

    fn finish_operation_readback(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        request: u64,
        result: Result<Option<ConfirmedChange>>,
    ) {
        let Some(state) = self
            .repos
            .get_mut(path)
            .filter(|state| state.operation.owns(request))
        else {
            tracing::debug!(
                kind = "operation_readback",
                worktree = logging::worktree_id(path),
                request,
                "read_stale"
            );
            return;
        };
        state
            .operation
            .finish(RefreshScope::default(), None, Instant::now());
        let active = self.active.as_deref() == Some(path);
        let mut reconcile_file = false;
        let mut moved = None;
        match result {
            Ok(Some(change)) => {
                match change {
                    ConfirmedChange::Head {
                        head,
                        switch_branch,
                    } if state.history_request == request => {
                        state.update_head(head, switch_branch);
                    }
                    ConfirmedChange::Index {
                        source,
                        paths,
                        status,
                    } if state.status_request == request => {
                        if let Some(cached) = &mut state.status
                            && cached.head == status.head
                        {
                            cached.replace_index_paths(&paths, status);
                            if active {
                                self.file_selection
                                    .follow_index_operation(request, &cached.files);
                            }
                            if self
                                .file
                                .as_ref()
                                .is_some_and(|file| paths.contains(&file.path))
                            {
                                moved = Some(index_destination(source));
                            }
                            reconcile_file = true;
                        }
                    }
                    ConfirmedChange::Discard { paths, status }
                        if state.status_request == request =>
                    {
                        if let Some(cached) = &mut state.status
                            && cached.head == status.head
                        {
                            cached.remove_restored_files(paths, &status);
                            reconcile_file = true;
                        }
                    }
                    _ => {}
                }
                logging::read_applied("operation_readback", path, request);
            }
            Ok(None) => {}
            Err(error) => logging::read_failed("operation_readback", path, request, &error),
        }
        if active && reconcile_file {
            self.reconcile_worktree_file(ctx, moved, false);
        }
    }

    pub fn external(&mut self, ctx: &egui::Context, tool: Tool) {
        if let Some(pair) = self.comparison.clone() {
            self.open_files(ctx, vec![FileOpen::Compare(Box::new((tool, pair)))]);
        }
    }

    pub(crate) fn open_files(&mut self, ctx: &egui::Context, jobs: Vec<FileOpen>) {
        let Some(root) = self.active.clone().filter(|_| !jobs.is_empty()) else {
            return;
        };
        if jobs.len() > 10 {
            self.dialog = Some(Dialog::OpenFiles { root, jobs });
        } else {
            self.launch_files(ctx, root, jobs);
        }
    }

    pub(crate) fn launch_files(&mut self, ctx: &egui::Context, root: PathBuf, jobs: Vec<FileOpen>) {
        let request = self.next();
        let worktree = logging::worktree_id(&root);
        let queued = Instant::now();
        let external = matches!(jobs.first(), Some(FileOpen::Compare(_)));
        if let [FileOpen::Compare(comparison)] = jobs.as_slice() {
            self.tell(format!("正在准备 {} 的两个版本…", comparison.0.name), false);
        } else if jobs.len() > 1 {
            self.tell(format!("正在打开 {} 项…", jobs.len()), false);
        }
        self.submit(ctx, Work::Read, move || {
            let started = Instant::now();
            let result = OpenResult::run(&root, jobs);
            let queue_ms = logging::millis(started.duration_since(queued));
            let run_ms = logging::millis(started.elapsed());
            if external && result.failures == 0 {
                tracing::debug!(worktree, request, queue_ms, run_ms, "external_diff_started");
            } else if external {
                tracing::warn!(
                    worktree,
                    request,
                    stage = result.failed_stage,
                    queue_ms,
                    run_ms,
                    "external_diff_failed"
                );
            }
            Event::FilesOpened(root, result)
        });
    }

    pub fn events(&mut self, ctx: &egui::Context) {
        if let Some(diff) = &mut self.diff {
            diff.poll(ctx);
        }
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                Event::FileIndex(request, paths) => {
                    if request == self.browser.index_request {
                        self.browser.paths = Some(paths);
                        self.select_first_browse_file(ctx);
                    }
                }
                Event::DirectorySearch(request, result) => {
                    if self.browser.directory_request == request {
                        self.browser.directory_result = Some(result);
                    }
                }
                Event::FileSearch(request, result) => {
                    if request == self.browser.search_request {
                        self.browser.result = result.map(Arc::new);
                        self.select_first_browse_file(ctx);
                    }
                }
                Event::FileCatalog(request, result) => {
                    if request == self.browser.request {
                        if let Some(file) = self.file.as_ref().filter(|f| f.browse_only())
                            && matches!(self.selection, Selection::Worktree)
                            && result.as_ref().is_ok_and(|rows| {
                                !rows
                                    .iter()
                                    .any(|f| f.code == file.code && f.path == file.path)
                            })
                        {
                            self.clear_diff();
                        }
                        self.browser.catalog = Some(result.map(Arc::new));
                        self.browser.invalidate();
                        self.select_first_browse_file(ctx);
                    }
                }
                Event::Blame(request, result) => {
                    if let Some(view) = &mut self.browser.blame
                        && view.request == request
                    {
                        view.result = Some(result);
                    }
                }
                Event::PathLog(request, result) => {
                    if let Some(log) = &mut self.browser.log
                        && log.request == request
                    {
                        log.finish(result);
                        if log.selected.is_none() && !log.rows.is_empty() {
                            self.select_path_commit(ctx, 0);
                        }
                    }
                }
                Event::PathFiles(request, result) => {
                    if let Some(log) = &mut self.browser.log
                        && log.files.request == request
                    {
                        log.files.result = Some(result.map(|(paths, expanded, result)| {
                            log.files.paths = Some(paths);
                            log.files.expanded = expanded;
                            result
                        }));
                        log.files.listing_changed = true;
                    }
                }
                Event::PathDetails(request, result) => {
                    if let Some(log) = &mut self.browser.log
                        && log.details_request == request
                    {
                        let result = result.map(|(details, parents)| {
                            log.parents = parents;
                            details
                        });
                        let first = result
                            .as_ref()
                            .ok()
                            .and_then(|details| log.preferred_file(details));
                        let first = first.map(|i| result.as_ref().unwrap().files[i].clone());
                        log.details = Some(result.map(Arc::new));
                        if let Some(file) = first {
                            log.files.selection.select_single(&file);
                            self.select_path_file(ctx, file);
                        }
                        self.search_path_files(ctx);
                    }
                }
                Event::Added(result, activate) => match result {
                    Ok(mut paths) => {
                        let rows = self.repository_rows();
                        for path in &mut paths {
                            if let Some(row) = rows.iter().find(|row| same_path(&row.path, path)) {
                                *path = row.path.clone();
                            }
                        }
                        let first = paths.first().cloned();
                        let mut added = 0;
                        for path in paths {
                            if !self
                                .settings
                                .repositories
                                .iter()
                                .any(|old| same_path(&path, old))
                            {
                                tracing::info!(
                                    worktree = logging::worktree_id(&path),
                                    origin = if activate { "picker" } else { "discovery" },
                                    "repository_added"
                                );
                                self.settings.repositories.push(path);
                                added += 1;
                            }
                        }
                        if activate && let Some(first) = first {
                            let first = self
                                .settings
                                .repositories
                                .iter()
                                .find(|path| same_path(path, &first))
                                .cloned()
                                .unwrap_or(first);
                            self.activate(ctx, first);
                        }
                        if added > 0 {
                            self.tell(format!("已添加 {added} 个仓库"), false);
                            self.save();
                        } else if !activate {
                            self.tell("没有新的工作树可以添加", false);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            origin = if activate { "picker" } else { "discovery" },
                            "repository_add_failed"
                        );
                        self.tell(error, true);
                    }
                },
                Event::History(path, request, result) => {
                    let Some(state) = self
                        .repos
                        .get_mut(&path)
                        .filter(|state| state.history_request == request)
                    else {
                        tracing::debug!(
                            kind = "history",
                            worktree = logging::worktree_id(&path),
                            request,
                            "read_stale"
                        );
                        continue;
                    };
                    logging::read_applied("history", &path, request);
                    state.history_busy = false;
                    state.history_cancel = None;
                    let pending = state.history_pending_window.take();
                    if pending.is_none() {
                        state.operation.pending.history = false;
                    }
                    match result {
                        Ok(Some(mut history)) => {
                            if history.generation == request {
                                state.history_overlay = None;
                            }
                            let active = self.active.as_ref() == Some(&path);
                            history.cache.set_active(active);
                            if active {
                                history.pages.retain(|page, _| {
                                    state.search_viewport.as_ref().map_or_else(
                                        || state.history_viewport.contains(page),
                                        |pages| pages.binary_search(page).is_ok(),
                                    )
                                });
                            } else {
                                history.pages.clear();
                                let cache = Arc::clone(&history.cache);
                                self.tasks.read(Box::new(move || cache.pause_if_inactive()));
                            }
                            if let Some(old) = &state.history
                                && old.generation == history.generation
                                && old.summary.loaded > history.summary.loaded
                            {
                                history.summary = old.summary;
                            }
                            state.history = Some(history);
                            state.visible_history_request = Some(request);
                        }
                        Ok(None) => {
                            state.history_on_demand = true;
                            if self.active.as_ref() == Some(&path) {
                                self.request_history(ctx, &path);
                            }
                        }
                        Err(error) => {
                            logging::read_failed("history", &path, request, &error);
                            if self.active.as_ref() == Some(&path)
                                && let Some(presentation) = &mut self.presentation
                            {
                                presentation.history_filter_failed(request);
                            }
                            state.history_error = Some(format!("{error:#}"));
                            state.history_failed_window = pending;
                        }
                    }
                }
                Event::HistorySearch(worktree, request, result) => {
                    if let Some(search) = &mut self.history_search
                        && search.request == request
                    {
                        let mut result = result;
                        if let Ok(page) = &mut result {
                            if !page.matches.is_empty()
                                && let Some(history) = self
                                    .active
                                    .as_ref()
                                    .and_then(|p| self.repos.get_mut(p))
                                    .and_then(|r| r.history.as_mut())
                                && history.generation == search.generation
                                && page.summary.loaded > history.summary.loaded
                            {
                                history.summary = page.summary;
                            }
                            if search.focus_new
                                && let Some(&row) = page.matches.first()
                            {
                                self.search_row = Some(row);
                                self.scroll_to = Some(row);
                            }
                            search.next = page.next;
                            search.rows.append(&mut page.matches);
                            search.exhausted = search.rows.is_empty();
                        }
                        search.result = Some(result);
                        tracing::debug!(kind = "history_search", worktree, request, "read_applied");
                    } else {
                        tracing::debug!(kind = "history_search", worktree, request, "read_stale");
                    }
                }
                Event::Status {
                    path,
                    request,
                    files: result,
                    submodules,
                    recovery,
                } => {
                    let Some(state) = self
                        .repos
                        .get_mut(&path)
                        .filter(|state| state.status_request == request)
                    else {
                        tracing::debug!(
                            kind = "status",
                            worktree = logging::worktree_id(&path),
                            request,
                            "read_stale"
                        );
                        continue;
                    };
                    logging::read_applied("status", &path, request);
                    state.status_busy = false;
                    state.status_read_scope = None;
                    state.operation.pending.status = None;
                    if submodules.is_some() {
                        state.status_checked = Some(Instant::now());
                        state.refresh_on_focus = false;
                    }
                    state.recovery_verified = false;
                    match recovery {
                        Some(Ok((dir, recovery))) => {
                            state.git_directory = Some(dir);
                            state.recovery = recovery;
                            state.recovery_verified = true;
                        }
                        Some(Err(error)) => {
                            state.git_directory = None;
                            state.status_error = Some(format!("无法确认 Git 操作状态：{error:#}"));
                        }
                        None => {}
                    }
                    let status_updated = result.is_ok();
                    let mut head_changed = false;
                    match result {
                        Ok(status) => {
                            if self.active.as_ref() == Some(&path)
                                && !self.operations.contains(&path)
                            {
                                self.file_selection
                                    .follow_index_operation(state.operation.request, &status.files);
                            }
                            head_changed = state
                                .status
                                .as_ref()
                                .is_some_and(|previous| previous.head != status.head);
                            state.status = Some(status);
                            state.visible_status_request = Some(request);
                            state.status_warning = None;
                        }
                        Err(error) => {
                            if logging::warn_periodic(&mut state.status_warning) {
                                logging::read_failed("status", &path, request, &error);
                            }
                            state.status_error = Some(format!("{error:#}"));
                        }
                    }
                    let refresh_history = head_changed && !state.operation.pending.history;
                    let updated = match submodules {
                        Some(Ok(mut modules)) => {
                            for module in &mut modules {
                                if let Some(path) = self
                                    .settings
                                    .repositories
                                    .iter()
                                    .find(|path| same_path(path, &module.path))
                                {
                                    module.path = path.clone();
                                }
                            }
                            state.submodules = Some(modules);
                            state.submodule_warning = None;
                            true
                        }
                        Some(Err(error)) => {
                            if logging::warn_periodic(&mut state.submodule_warning) {
                                logging::read_failed("submodules", &path, request, &error);
                            }
                            self.tell(
                                format!("无法读取 {} 的子模块：{error:#}", path.display()),
                                true,
                            );
                            false
                        }
                        None => false,
                    };
                    if refresh_history {
                        self.request_history(ctx, &path);
                    }
                    if self.active.as_ref() == Some(&path) {
                        if status_updated {
                            self.reconcile_worktree_file(ctx, None, head_changed);
                        }
                        self.restore_repository(ctx, &path);
                    } else if updated
                        && self.active.as_ref().is_some_and(|active| {
                            is_descendant(active, &path)
                                && !self
                                    .repository_rows()
                                    .iter()
                                    .any(|row| &row.path == active && row.submodule != Some(false))
                        })
                    {
                        self.activate(ctx, path);
                    }
                }
                Event::Details(worktree, request, selection, result) => {
                    if request != self.details_request {
                        tracing::debug!(kind = "details", worktree, request, "read_stale");
                        continue;
                    }
                    self.selection = selection;
                    self.details_busy = false;
                    self.browser.invalidate();
                    match result {
                        Ok(details) => {
                            self.details = Some(details);
                            self.reset_file_scroll = true;
                            self.browser.select_first = true;
                            self.select_first_browse_file(ctx);
                        }
                        Err(error) => {
                            tracing::warn!(kind = "details", worktree, request, "read_failed");
                            self.details_error = Some(error);
                        }
                    }
                }
                Event::CopyCommitMessage(root, request, result) => {
                    if self.copy_message_request == request && self.active.as_ref() == Some(&root) {
                        match result {
                            Ok(message) => ctx.copy_text(message),
                            Err(error) => self.tell(error, true),
                        }
                    }
                }
                Event::TrackingOptions(root, request, result) => {
                    self.finish_tracking_options(root, request, result);
                }
                Event::RebaseMessage(path, request, edit) => {
                    let id = self.next();
                    if let Some(state) = self
                        .repos
                        .get_mut(&path)
                        .filter(|state| state.operation.owns(request))
                        && self.operations.contains(&path)
                    {
                        state.rebase_message = Some(RebaseMessageEdit {
                            id,
                            commit: edit.commit,
                            draft: edit.message.clone(),
                            original: edit.message,
                            visible: true,
                            focus: true,
                            reply: edit.reply,
                        });
                        self.tell_operation(&path, "Git 正在等待提交说明", false);
                    }
                }
                Event::Operation(path, request, operation, result) => {
                    self.finish_operation(ctx, &path, request, operation, result);
                }
                Event::OperationReadback(path, request, result) => {
                    if self.active.as_ref() == Some(&path) {
                        self.browser.invalidate();
                    }
                    self.finish_operation_readback(ctx, &path, request, result);
                }
                Event::FilesOpened(root, result) => {
                    let external = !result.dirs.is_empty();
                    self.external_dirs.extend(result.dirs);
                    if self.active.as_ref() != Some(&root) {
                        continue;
                    }
                    if let Some(error) = result.first_error {
                        self.tell(format!("{} 项失败。{error}", result.failures), true);
                    } else if external {
                        self.tell("外部 diff 工具已启动", false);
                    } else {
                        self.tell("已发送打开请求", false);
                    }
                }
            }
        }
    }

    pub(crate) fn is_capturing(&self) -> bool {
        self.frame_capture.is_some()
    }

    pub fn position_capture(&mut self, ctx: &egui::Context) {
        if let Some(capture) = &mut self.frame_capture {
            capture.adjust_scale(ctx);
            if let Some(query) = capture.branch_query.take() {
                self.branch_query = query;
            }
        }
        let Some(target) = self
            .frame_capture
            .as_mut()
            .and_then(|capture| capture.commit.take())
        else {
            return;
        };
        let row = self
            .state()
            .and_then(|repo| repo.history.as_ref())
            .and_then(|history| {
                history
                    .cached_rows()
                    .find_map(|(index, row)| row.commit.id.starts_with(&target).then_some(index))
            });
        if let Some(row) = row {
            self.scroll_to = Some(row.saturating_sub(4));
        } else if !self.state().is_some_and(|repo| {
            repo.history
                .as_ref()
                .is_some_and(HistoryView::ready_to_draw)
        }) && let Some(capture) = &mut self.frame_capture
        {
            capture.commit = Some(target);
        }
    }

    pub fn report_frame(&mut self, ctx: &egui::Context) {
        let capture_ready = self.state().is_some_and(|repo| {
            repo.status.is_some()
                && repo
                    .history
                    .as_ref()
                    .is_some_and(HistoryView::ready_to_draw)
        });
        if capture_ready && let Some(capture) = &mut self.frame_capture {
            if capture.save(ctx) {
                self.frame_capture = None;
            } else {
                capture.queue(ctx);
            }
        }
        if let Some(path) = &self.active
            && let Some(repo) = self.repos.get(path)
        {
            let graph_ready = repo
                .history
                .as_ref()
                .is_some_and(HistoryView::ready_to_draw);
            let status_ready = repo.status.is_some() && !repo.status_busy;
            if let Some(timings) = &mut self.timings {
                timings.presented(path, graph_ready, status_ready);
            }
            if let Some(presentation) = &mut self.presentation {
                presentation.presented(
                    repo.visible_history_request.filter(|_| graph_ready),
                    repo.visible_status_request.filter(|_| status_ready),
                );
            }
        }
    }

    pub fn report_history_frame(&mut self, generation: Option<u64>, rows: usize, missing: bool) {
        if let Some(presentation) = &mut self.presentation
            && let Some(sample) = presentation.history_frame(generation, rows, missing)
            && let (Some(timings), Some(path)) = (&mut self.timings, &self.active)
        {
            timings.history_filter_finished("history-filter-ready", path, sample);
        }
    }

    pub fn prefetch(&mut self, ctx: &egui::Context) {
        if !self.settings.prefetch_history
            || !self
                .state()
                .and_then(|state| state.history.as_ref())
                .is_some_and(HistoryView::ready_to_draw)
            || self.repos.values().any(|repo| repo.history_busy)
        {
            return;
        }
        let candidate = self.settings.repositories.iter().find(|path| {
            self.active.as_ref() != Some(*path)
                && self.repos.get(*path).is_none_or(|repo| {
                    repo.history.is_none()
                        && repo.history_error.is_none()
                        && !repo.history_on_demand
                })
                && self.can_prefetch(path)
        });
        if let Some(path) = candidate.cloned() {
            let nested = self
                .settings
                .repositories
                .iter()
                .any(|parent| is_descendant(&path, parent));
            self.queue_history(ctx, &path, "prefetch", nested, None);
        }
    }

    fn can_prefetch(&self, path: &Path) -> bool {
        // A legacy entry can be a submodule of a registered parent that is
        // still loading. Wait for that scan before prefetching its descendants.
        !self.repos.iter().any(|(parent, state)| {
            (state.status_busy
                && self.active.as_ref() == Some(parent)
                && is_descendant(path, parent))
                || self
                    .submodules(parent)
                    .iter()
                    .any(|module| same_path(path, &module.path))
        })
    }

    pub fn background_status(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|input| input.viewport().focused).unwrap_or(true);
        let refocused = focused && !self.focused;
        self.focused = focused;
        if !focused {
            return;
        }
        let Some(path) = self.active.clone() else {
            return;
        };
        if let Some(state) = self.repos.get_mut(&path) {
            state.refresh_on_focus |= refocused;
            if let Some(delay) = state.focus_refresh_delay(Instant::now()) {
                if delay.is_zero() {
                    self.request_status(ctx, &path, true, StatusScope::Full);
                } else {
                    ctx.request_repaint_after(delay);
                }
            }
        }
    }
}

fn normalize_repositories(settings: &mut Settings) {
    for entry in std::mem::take(&mut settings.repositories) {
        let absolute = std::path::absolute(&entry).unwrap_or_else(|_| entry.clone());
        let was_active = settings
            .active
            .as_ref()
            .is_some_and(|path| same_path(path, &entry) || same_path(path, &absolute));
        let root = if absolute.is_dir()
            && !absolute.join(".git").exists()
            && let Ok(root) = git::root(&absolute)
            && !git::submodules(&root).is_ok_and(|modules| {
                modules
                    .iter()
                    .any(|module| same_path(&module.path, &absolute))
            }) {
            root
        } else {
            absolute
        };
        let registered = settings
            .repositories
            .iter()
            .find(|path| same_path(path, &root))
            .cloned()
            .unwrap_or_else(|| {
                settings.repositories.push(root.clone());
                root
            });
        if was_active {
            settings.active = Some(registered.clone());
        }
        if let Some(scope) = settings.branch_selection.remove(&entry) {
            settings.branch_selection.entry(registered).or_insert(scope);
        }
    }
    settings.active = settings
        .active
        .take()
        .map(|path| std::path::absolute(&path).unwrap_or(path));
}

fn is_descendant(path: &Path, parent: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .any(|ancestor| same_path(ancestor, parent))
}

fn same_path(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case(&right.to_string_lossy().replace('\\', "/"))
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_batch_keeps_independent_snapshots_after_one_file_disappears() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path().join("含 空格");
        std::fs::create_dir(&root)?;
        std::fs::write(root.join("first.txt"), "first")?;
        std::fs::write(root.join("second.txt"), "second")?;
        // Use the test harness with two non-matching filters as a harmless external tool.
        let tool = Tool {
            command: std::env::current_exe()?.to_string_lossy().into_owned(),
            arguments: "--exact ${leftFile} ${rightFile}".into(),
            ..Default::default()
        };
        let jobs = ["first.txt", "missing.txt", "second.txt"]
            .into_iter()
            .map(|path| {
                let file = Change {
                    path: path.into(),
                    code: '?',
                    area: Area::Unstaged,
                    old_path: None,
                    left_gitlink: false,
                    right_gitlink: false,
                };
                FileOpen::Compare(Box::new((
                    tool.clone(),
                    git::compare_status(&file, None, None),
                )))
            })
            .collect();
        let result = OpenResult::run(&root, jobs);
        assert_eq!(result.failures, 1);
        assert_eq!(result.failed_stage, "prepare");
        assert!(result.first_error.unwrap().contains("missing.txt"));
        assert_eq!(result.dirs.len(), 2);
        for (dir, expected) in result.dirs.iter().zip(["first", "second"]) {
            assert_eq!(std::fs::read(dir.path().join("left.txt"))?, b"");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("right.txt"))?,
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn commit_range_keeps_the_original_endpoint_until_the_snapshot_changes() {
        let commit = |id: &str| Commit {
            id: id.into(),
            parents: Vec::new(),
            short: id.into(),
            author: String::new(),
            date: String::new(),
            author_timestamp: None,
            subject: String::new(),
        };
        let mut range = CommitRangeSelection::default();
        assert!(range.select((7, 50), &commit("anchor"), false).is_none());
        let anchor = range.select((7, 110), &commit("older"), true).unwrap();
        assert_eq!(anchor.position, (7, 50));
        assert_eq!(anchor.commit.id, "anchor");
        assert!((50..=110).all(|row| range.contains(7, row)));
        assert!(!range.contains(7, 111));

        let anchor = range.select((7, 32), &commit("newer"), true).unwrap();
        assert_eq!(anchor.position, (7, 50));
        assert!((32..=50).all(|row| range.contains(7, row)));
        assert!(!range.contains(7, 51));
        assert!(!range.contains(8, 40));
        assert!(
            range
                .select((8, 40), &commit("new snapshot"), true)
                .is_none()
        );
        assert!(!range.contains(7, 40));
        assert!(!range.contains(8, 40));
        assert_eq!(
            range
                .select((8, 42), &commit("next"), true)
                .unwrap()
                .commit
                .id,
            "new snapshot"
        );

        range.select((8, 44), &commit("single"), false);
        assert!(!range.contains(8, 42));
        assert_eq!(
            range
                .select((8, 40), &commit("next"), true)
                .unwrap()
                .position,
            (8, 44)
        );
        assert!(range.select((8, 44), &commit("single"), true).is_none());
        assert!(!range.contains(8, 44));
    }

    #[test]
    fn refocus_refresh_waits_until_the_throttle_expires() {
        let now = Instant::now();
        let mut repository = Repository {
            status_checked: Some(now),
            refresh_on_focus: true,
            ..Repository::default()
        };
        assert_eq!(
            repository.focus_refresh_delay(now),
            Some(STATUS_REFRESH_INTERVAL)
        );
        let deadline = now + STATUS_REFRESH_INTERVAL;
        assert_eq!(
            repository.focus_refresh_delay(deadline),
            Some(Duration::ZERO)
        );
        repository.status_busy = true;
        assert_eq!(repository.focus_refresh_delay(deadline), None);
        repository.status_busy = false;
        repository.refresh_on_focus = false;
        assert_eq!(repository.focus_refresh_delay(deadline), None);
    }

    #[test]
    fn newer_operations_keep_unfinished_calibration_scoped_to_their_worktree() {
        let now = Instant::now();
        let mut first = Repository::default();
        let mut second = Repository::default();
        let scope = first.operation.begin(1, RefreshScope::BOTH);
        first.invalidate_operation_reads(1, scope);
        first.operation.finish(
            RefreshScope::BOTH,
            Some(TargetedRead::Head(git::HeadUpdate::SwitchBranch)),
            now,
        );
        assert!(matches!(first.operation.after_frame, Followup::Read(_)));

        let second_scope = second.operation.begin(2, RefreshScope::HISTORY);
        second.invalidate_operation_reads(2, second_scope);
        second.operation.finish(RefreshScope::HISTORY, None, now);
        let new_scope = first.operation.begin(3, RefreshScope::STATUS);
        first.invalidate_operation_reads(3, new_scope);
        assert!(!first.operation.owns(1));
        assert!(!second.operation.owns(3));
        assert_eq!((first.history_request, first.status_request), (3, 3));
        assert_eq!((second.history_request, second.status_request), (2, 0));

        first.operation.finish(RefreshScope::default(), None, now);
        assert_eq!(first.operation.pending, RefreshScope::BOTH);
        assert!(matches!(first.operation.after_frame, Followup::Refresh(_)));
        assert_eq!(second.operation.pending, RefreshScope::HISTORY);
    }

    #[test]
    fn ordinary_index_operations_coalesce_only_final_status_reads() {
        let now = Instant::now();
        let mut operation = OperationCompletion::default();
        operation.begin(1, RefreshScope::FILES);
        operation.finish(RefreshScope::FILES, None, now);
        assert!(
            matches!(operation.ready_followup(now), Err(delay) if delay == INDEX_STATUS_COALESCE)
        );

        let next = now + INDEX_STATUS_COALESCE / 2;
        operation.begin(2, RefreshScope::FILES);
        operation.finish(RefreshScope::FILES, None, next);
        assert!(
            operation
                .ready_followup(now + INDEX_STATUS_COALESCE)
                .is_err()
        );
        assert!(matches!(
            operation.ready_followup(next + INDEX_STATUS_COALESCE),
            Ok(Followup::Refresh(_))
        ));
        assert!(matches!(
            operation.ready_followup(next + INDEX_STATUS_COALESCE),
            Ok(Followup::Idle)
        ));

        operation.finish(
            RefreshScope::FILES,
            Some(TargetedRead::Index {
                source: Area::Unstaged,
                paths: ["a".into()].into(),
            }),
            now,
        );
        assert!(matches!(
            operation.ready_followup(now),
            Ok(Followup::Read(_))
        ));
        operation.finish(RefreshScope::STATUS, None, now);
        assert_eq!(operation.pending, RefreshScope::STATUS);
        assert!(matches!(
            operation.ready_followup(now),
            Ok(Followup::Refresh(_))
        ));
    }

    #[test]
    fn file_refresh_reuses_only_a_recent_submodule_read_for_the_same_head() {
        let now = Instant::now();
        let status = || Status {
            head: Some("a".repeat(40)),
            files: vec![],
            conflicts: Default::default(),
        };
        let mut repository = Repository {
            status: Some(status()),
            submodules: Some(vec![]),
            status_checked: Some(now),
            ..Repository::default()
        };
        let cached_head = repository.cached_head_for_file_refresh(StatusScope::Files, now);
        assert!(!needs_submodule_refresh(
            cached_head.as_ref(),
            &Ok(status())
        ));
        let mut changed = status();
        changed.head = Some("b".repeat(40));
        assert!(needs_submodule_refresh(cached_head.as_ref(), &Ok(changed)));
        let mut changed = status();
        changed.files.push(Change {
            path: ".gitmodules".into(),
            old_path: None,
            code: 'M',
            area: Area::Unstaged,
            left_gitlink: false,
            right_gitlink: false,
        });
        assert!(needs_submodule_refresh(cached_head.as_ref(), &Ok(changed)));
        assert!(
            repository
                .cached_head_for_file_refresh(StatusScope::Full, now)
                .is_none()
        );
        assert!(
            repository
                .cached_head_for_file_refresh(StatusScope::Files, now + STATUS_REFRESH_INTERVAL)
                .is_none()
        );
        repository.submodules = None;
        assert!(
            repository
                .cached_head_for_file_refresh(StatusScope::Files, now)
                .is_none()
        );
    }

    #[test]
    fn confirmed_head_updates_the_loaded_row_and_leaves_new_topology_to_history() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let git = |args: &[&str]| -> Result<()> {
            let output = git::fixture_command(root).args(args).output()?;
            anyhow::ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(())
        };
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk Test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["commit", "--allow-empty", "-m", "base"])?;
        git(&["branch", "previous"])?;
        git(&["commit", "--allow-empty", "-m", "main"])?;
        let cache = HistoryCache::open(root, &HistoryScope::All, true)?;
        let summary = cache.load_through(1, &AtomicBool::new(false))?;
        let pages = cache.window(0..1, summary, Default::default())?;
        let mut repo = Repository {
            history: Some(HistoryView {
                cache,
                summary,
                pages,
                generation: 1,
            }),
            ..Repository::default()
        };
        assert_eq!(repo.head_row(), Some(0));
        Operation::Switch("previous".into()).execute(root)?;
        let change = TargetedRead::Head(git::HeadUpdate::SwitchBranch).read(root)?;
        let Some(ConfirmedChange::Head {
            head,
            switch_branch,
        }) = change
        else {
            panic!("expected current HEAD");
        };
        let previous = head.id.clone();
        repo.update_head(head, switch_branch);
        assert_eq!(repo.history_info().unwrap().branch, "previous");
        assert_eq!(repo.head_row(), Some(1));
        assert_eq!(repo.history.as_ref().unwrap().cache.info.branch, "main");

        git(&["commit", "--allow-empty", "-m", "new history"])?;
        let change = TargetedRead::Head(git::HeadUpdate::LocateCommit).read(root)?;
        let Some(ConfirmedChange::Head {
            head,
            switch_branch,
        }) = change
        else {
            panic!("expected new HEAD");
        };
        assert_eq!(head.parents.as_slice(), std::slice::from_ref(&previous));
        repo.update_head(head, switch_branch);
        assert_eq!(repo.history_info().unwrap().head.as_ref(), Some(&previous));
        assert_eq!(repo.history.as_ref().unwrap().summary.loaded, 2);
        Ok(())
    }
}
