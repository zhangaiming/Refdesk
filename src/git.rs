use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

mod recovery;
pub(crate) use recovery::{
    REBASE_EDITOR_ARGUMENT, RebaseMessageReply, RebaseMessageRequest, run_rebase_editor,
};
pub(crate) use recovery::{
    RecoveryAction, RecoveryKind, RecoveryState, WorktreeGitDir, recovery_state, worktree_git_dir,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryScope {
    #[default]
    Head,
    All,
    Selected(BTreeSet<String>),
}

impl HistoryScope {
    pub fn checks(&self) -> BTreeSet<String> {
        match self {
            Self::Head => BTreeSet::from(["HEAD".into()]),
            Self::All => BTreeSet::new(),
            Self::Selected(names) => names.clone(),
        }
    }
}

pub const PAGE: usize = 100;
pub(crate) const MAX_SNAPSHOT: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct SnapshotLimit;

impl std::fmt::Display for SnapshotLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("文件超过 64 MiB")
    }
}

impl std::error::Error for SnapshotLimit {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub short: String,
    pub author: String,
    pub date: String,
    pub author_timestamp: Option<i64>,
    pub subject: String,
}

#[derive(Clone, Debug)]
pub struct Reference {
    pub name: String,
    pub target: String,
    pub upstream: Option<Upstream>,
    pub symbolic: bool,
}

impl Reference {
    pub fn label(&self) -> &str {
        short_ref(&self.name)
    }

    pub fn description(&self) -> String {
        self.upstream.as_ref().map_or_else(
            || self.name.clone(),
            |upstream| {
                format!(
                    "{}\n跟踪 {}  {}",
                    self.name,
                    upstream.label(),
                    upstream.state.caption()
                )
            },
        )
    }
}

#[derive(Clone, Debug)]
pub struct Upstream {
    pub name: String,
    pub state: TrackingState,
}

impl Upstream {
    pub fn label(&self) -> &str {
        short_ref(&self.name)
    }

    pub fn same_branch_remote(&self, local: &Reference) -> Option<&str> {
        self.name
            .strip_prefix("refs/remotes/")?
            .strip_suffix(local.label())?
            .strip_suffix('/')
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackingState {
    Counts { ahead: u64, behind: u64 },
    Gone,
    Unknown,
}

impl TrackingState {
    fn parse(value: &str) -> Self {
        if value == "gone" {
            return Self::Gone;
        }
        let mut ahead = 0;
        let mut behind = 0;
        if !value.is_empty() {
            for entry in value.split(", ") {
                let Some((direction, count)) = entry.split_once(' ') else {
                    return Self::Unknown;
                };
                let Ok(count) = count.parse() else {
                    return Self::Unknown;
                };
                match direction {
                    "ahead" => ahead = count,
                    "behind" => behind = count,
                    _ => return Self::Unknown,
                }
            }
        }
        Self::Counts { ahead, behind }
    }

    pub fn caption(self) -> String {
        match self {
            Self::Counts {
                ahead: 0,
                behind: 0,
            } => "=".into(),
            Self::Counts { ahead, behind: 0 } => format!("+{ahead}"),
            Self::Counts { ahead: 0, behind } => format!("−{behind}"),
            Self::Counts { ahead, behind } => format!("+{ahead} −{behind}"),
            Self::Gone => "失效".into(),
            Self::Unknown => "?".into(),
        }
    }
}

fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .or_else(|| name.strip_prefix("refs/tags/"))
        .unwrap_or(name)
}

#[derive(Clone, Debug, Default)]
pub struct History {
    pub branch: String,
    pub head: Option<String>,
    pub refs: Vec<Reference>,
}

pub(crate) struct TrackingOptions {
    pub branch: String,
    pub upstream: Option<String>,
    pub remote_branches: Vec<String>,
    pub remotes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Area {
    Staged,
    Unstaged,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteMode {
    Trash,
    Permanent,
}

impl DeleteMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Trash if cfg!(target_os = "macos") => "移到废纸篓",
            Self::Trash => "移到回收站",
            Self::Permanent => "永久删除",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old_path: Option<String>,
    pub code: char,
    pub area: Area,
    pub left_gitlink: bool,
    pub right_gitlink: bool,
}

impl Change {
    pub(crate) fn index_paths(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.path).chain(self.old_path.as_ref().filter(|_| self.code == 'R'))
    }

    pub fn index_operation(&self) -> Option<Operation> {
        if self.browse_only() {
            return None;
        }
        match self.area {
            Area::Staged => Some(Operation::Unstage(self.index_paths().cloned().collect())),
            Area::Unstaged => Some(Operation::Stage(self.index_paths().cloned().collect())),
            Area::Commit => None,
        }
    }

    pub(crate) fn browse_only(&self) -> bool {
        matches!(self.code, '=' | '!')
    }

    pub(crate) fn can_discard_unstaged(&self) -> bool {
        self.area == Area::Unstaged && matches!(self.code, 'M' | 'D' | 'T') && !self.is_gitlink()
    }

    pub(crate) fn can_move_to_trash(&self) -> bool {
        self.area == Area::Unstaged && self.code == '?' && !self.path.ends_with('/')
    }

    pub(crate) fn can_discard(&self) -> bool {
        self.can_discard_unstaged() || self.can_move_to_trash()
    }

    pub fn is_gitlink(&self) -> bool {
        self.left_gitlink || self.right_gitlink
    }

    fn affects_submodules(&self) -> bool {
        self.is_gitlink()
            || self.path.eq_ignore_ascii_case(".gitmodules")
            || self
                .old_path
                .as_ref()
                .is_some_and(|path| path.eq_ignore_ascii_case(".gitmodules"))
    }
}

#[derive(Debug)]
pub struct Status {
    pub head: Option<String>,
    pub files: Vec<Change>,
    pub(crate) conflicts: BTreeMap<String, ConflictStages>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    Base,
    Ours,
    Theirs,
    Recreate,
    StageDeletion,
}

impl ConflictChoice {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Base => "采用共同基础（Base）",
            Self::Ours => "采用 Ours（索引第 2 阶段）",
            Self::Theirs => "采用 Theirs（索引第 3 阶段）",
            Self::Recreate => "重建冲突标记",
            Self::StageDeletion => "暂存删除（解决冲突）",
        }
    }

    fn index(self) -> Option<usize> {
        match self {
            Self::Base => Some(0),
            Self::Ours => Some(1),
            Self::Theirs => Some(2),
            Self::Recreate | Self::StageDeletion => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StageEntry {
    mode: String,
    oid: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictStages([Option<StageEntry>; 3], bool);

impl ConflictStages {
    pub(crate) fn supports(&self, choice: ConflictChoice) -> bool {
        match choice {
            ConflictChoice::Base => self.0[0].is_some(),
            ConflictChoice::Ours | ConflictChoice::Theirs => {
                self.0[1..].iter().any(Option::is_some)
            }
            ConflictChoice::Recreate => self.workbook(),
            ConflictChoice::StageDeletion => self.worktree_missing(),
        }
    }

    pub(crate) fn deletes(&self, choice: ConflictChoice) -> bool {
        choice.index().is_some_and(|index| self.0[index].is_none())
    }

    pub(crate) fn worktree_missing(&self) -> bool {
        self.1
    }

    pub(crate) fn workbook(&self) -> bool {
        self.0[1..].iter().all(Option::is_some)
            && self
                .0
                .iter()
                .flatten()
                .all(|entry| matches!(entry.mode.as_str(), "100644" | "100755"))
    }
}

impl Status {
    pub(crate) fn conflict_count(&self) -> usize {
        self.files.iter().filter(|file| file.code == 'U').count()
    }

    pub(crate) fn has_submodule_changes(&self) -> bool {
        self.files.iter().any(Change::affects_submodules)
    }

    fn has_ordinary_index_paths(&self, paths: &[String]) -> bool {
        !paths.is_empty()
            && paths.iter().all(|path| {
                let mut matching = self
                    .files
                    .iter()
                    .filter(|file| file.path == *path || file.old_path.as_ref() == Some(path));
                !path.ends_with('/')
                    && matching
                        .next()
                        .is_some_and(|file| !file.affects_submodules())
                    && matching.all(|file| !file.affects_submodules())
            })
    }

    pub(crate) fn index_paths_to_confirm(&self, operation: &Operation) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut confirm = BTreeSet::new();
        for file in self
            .files
            .iter()
            .filter(|file| operation.affects_index_path(&file.path))
        {
            if !seen.insert(&file.path) || matches!(file.code, 'R' | 'C' | 'U') || file.is_gitlink()
            {
                confirm.insert(file.path.clone());
                confirm.extend(file.old_path.iter().cloned());
            }
        }
        confirm
    }

    pub(crate) fn apply_index_operation(
        &mut self,
        operation: &Operation,
        source: Area,
        paths_to_confirm: &BTreeSet<String>,
    ) {
        for file in self.files.iter_mut().filter(|file| {
            file.area == source
                && operation.affects_index_path(&file.path)
                && !matches_status_paths(file, paths_to_confirm)
        }) {
            if source == Area::Unstaged {
                file.area = Area::Staged;
                if file.code == '?' {
                    file.code = 'A';
                }
            } else {
                file.area = Area::Unstaged;
                if file.code == 'A' {
                    file.code = '?';
                }
            }
        }
        self.sort_files();
    }

    pub(crate) fn replace_index_paths(&mut self, paths: &BTreeSet<String>, confirmed: Status) {
        self.files.retain(|file| !matches_status_paths(file, paths));
        self.files.extend(confirmed.files);
        self.conflicts.retain(|path, _| !paths.contains(path));
        self.conflicts.extend(confirmed.conflicts);
        self.sort_files();
    }

    pub(crate) fn remove_restored_files(
        &mut self,
        mut paths: BTreeSet<String>,
        confirmed: &Status,
    ) {
        for file in confirmed
            .files
            .iter()
            .filter(|file| file.area == Area::Unstaged)
        {
            paths.remove(&file.path);
            if let Some(old_path) = &file.old_path {
                paths.remove(old_path);
            }
        }
        self.files.retain(|file| {
            !(discardable(file) || file.can_move_to_trash()) || !paths.contains(&file.path)
        });
    }

    fn sort_files(&mut self) {
        self.files.sort_by(|first, second| {
            (first.code == '?', &first.path).cmp(&(second.code == '?', &second.path))
        });
    }
}

fn matches_status_paths(file: &Change, paths: &BTreeSet<String>) -> bool {
    paths.contains(&file.path)
        || file
            .old_path
            .as_ref()
            .is_some_and(|name| paths.contains(name))
}

fn discardable(file: &Change) -> bool {
    file.area == Area::Unstaged && !matches!(file.code, '?' | 'U') && !file.is_gitlink()
}

#[derive(Debug)]
pub struct Submodule {
    pub path: PathBuf,
    pub available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Version {
    Empty,
    Index,
    Worktree,
    ConflictOurs,
    ConflictIndex { stage: u8, oid: String },
    ConflictWorktree,
    Head(String),
    Commit(String),
}

impl Version {
    pub(crate) fn context_label(&self) -> Option<String> {
        match self {
            Self::Worktree | Self::ConflictWorktree => None,
            Self::Head(id) => Some(format!("HEAD ({id})")),
            Self::Commit(id) => Some(id.clone()),
            other => Some(other.title().to_owned()),
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Empty => "∅",
            Self::Index => "暂存区",
            Self::Worktree | Self::ConflictWorktree => "工作树",
            Self::ConflictOurs => "索引第 2 阶段",
            Self::ConflictIndex { stage: 1, .. } => "索引第 1 阶段",
            Self::ConflictIndex { stage: 2, .. } => "索引第 2 阶段",
            Self::ConflictIndex { .. } => "索引第 3 阶段",
            Self::Head(_) => "HEAD",
            Self::Commit(id) => id.get(..8).unwrap_or(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compare {
    pub left: Version,
    pub right: Version,
    pub base: Version,
    pub left_path: String,
    pub right_path: String,
    pub left_gitlink: bool,
    pub right_gitlink: bool,
}

#[derive(Clone, Debug)]
pub struct Details {
    pub title: String,
    pub message: String,
    pub author: String,
    pub date: String,
    pub files: Vec<Change>,
    pub from: Version,
    pub to: Version,
    pub base: Version,
}

fn command(root: Option<&Path>, read_only: bool) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(test)]
    isolate_test_environment(&mut cmd);

    if let Some(root) = root {
        cmd.arg("-C").arg(root);
    }
    cmd.args([
        "--no-pager",
        "--literal-pathspecs",
        "-c",
        "core.quotePath=false",
    ])
    .env("GIT_TERMINAL_PROMPT", "0")
    .stdin(Stdio::null());
    if read_only {
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

#[cfg(test)]
fn isolate_test_environment(cmd: &mut Command) {
    const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
    // Inherited Git variables can redirect a fixture command to a different repository.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(name);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TEMPLATE_DIR", "")
        .env("LC_ALL", "C")
        .args([
            "-c",
            &format!("core.attributesFile={NULL_DEVICE}"),
            "-c",
            &format!("core.excludesFile={NULL_DEVICE}"),
        ]);
}

#[cfg(test)]
pub(crate) fn fixture_command(root: &Path) -> Command {
    command(Some(root), false)
}

fn output(root: &Path, args: &[&str], read_only: bool) -> Result<Output> {
    let mut record = crate::command_history::Record::start(root, args, read_only);
    let result = command(Some(root), read_only).args(args).output();
    record.observe(&result);
    result.with_context(|| format!("无法执行 Git（{}）", root.display()))
}

#[derive(Debug)]
struct GitExit {
    code: Option<i32>,
    message: String,
}

impl std::fmt::Display for GitExit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GitExit {}

pub(crate) fn error_kind(error: &anyhow::Error) -> (&'static str, Option<i32>) {
    if let Some(exit) = error.downcast_ref::<GitExit>() {
        ("git_exit", exit.code)
    } else if error.downcast_ref::<std::io::Error>().is_some() {
        ("io", None)
    } else {
        ("validation_or_parse", None)
    }
}

pub(crate) fn log_version() {
    if !tracing::enabled!(tracing::Level::INFO) {
        return;
    }
    let version = command(None, true)
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            let output = std::str::from_utf8(&output.stdout).ok()?;
            let version = output
                .strip_prefix("git version ")?
                .split_whitespace()
                .next()?;
            let digits = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit());
            let (numeric, windows_build) = version
                .split_once(".windows.")
                .map_or((version, None), |(numeric, build)| (numeric, Some(build)));
            if version.len() <= 32
                && numeric.split('.').count() >= 2
                && numeric.split('.').all(digits)
                && windows_build.is_none_or(digits)
            {
                Some(version.to_owned())
            } else {
                None
            }
        });
    if let Some(version) = version {
        tracing::info!(version, "git_version");
    } else {
        tracing::warn!("git_version_unavailable");
    }
}

fn checked(result: Output) -> Result<Vec<u8>> {
    if !result.status.success() {
        let message = String::from_utf8_lossy(&result.stderr);
        let stdout = String::from_utf8_lossy(&result.stdout);
        let message = if message.trim().is_empty() {
            stdout.trim()
        } else {
            message.trim()
        };
        return Err(GitExit {
            code: result.status.code(),
            message: message.to_owned(),
        }
        .into());
    }
    Ok(result.stdout)
}

fn run(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked(output(root, args, true)?)
}

fn string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
fn trim(bytes: &[u8]) -> String {
    string(bytes).trim_end_matches(['\r', '\n']).to_owned()
}

pub fn root(path: &Path) -> Result<PathBuf> {
    let root = trim(&run(path, &["rev-parse", "--show-toplevel"])?);
    ensure!(!root.is_empty(), "此路径没有 Git 工作树");
    Ok(PathBuf::from(root))
}

pub fn has_superproject(root: &Path) -> Result<bool> {
    let output = run(root, &["rev-parse", "--show-superproject-working-tree"])?;
    Ok(!trim(&output).is_empty())
}

pub fn worktrees(root: &Path) -> Result<Vec<PathBuf>> {
    let bytes = run(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut result = Vec::new();
    for field in bytes.split(|ch| *ch == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            let path = PathBuf::from(string(path));
            if path.is_dir() {
                result.push(path);
            }
        }
    }
    Ok(result)
}

pub fn submodules(root: &Path) -> Result<Vec<Submodule>> {
    let index = run(root, &["ls-files", "--stage", "-z"])?;
    // The staged diff also exposes HEAD-only gitlinks (for example, a staged removal).
    let staged = run(
        root,
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ],
    )?;
    let mut paths = BTreeSet::new();
    for entry in index.split(|byte| *byte == 0) {
        if entry.starts_with(b"160000 ")
            && let Some(tab) = entry.iter().position(|byte| *byte == b'\t')
        {
            paths.insert(&entry[tab + 1..]);
        }
    }
    let mut entries = staged.split(|byte| *byte == 0);
    while let (Some(header), Some(path)) = (entries.next(), entries.next()) {
        if header.starts_with(b":160000 ") {
            paths.insert(path);
        }
    }
    Ok(paths
        .into_iter()
        .filter_map(|entry| {
            let name = std::str::from_utf8(entry).ok()?;
            let path = root.join(safe_relative(name).ok()?);
            let available = path.join(".git").exists()
                && run(&path, &["rev-parse", "--show-prefix"])
                    .is_ok_and(|prefix| trim(&prefix).is_empty());
            Some(Submodule { path, available })
        })
        .collect())
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|ch| ch.is_ascii_hexdigit())
}

fn symbolic_head(root: &Path) -> Result<Option<String>> {
    let result = output(root, &["symbolic-ref", "--quiet", "HEAD"], true)?;
    if result.status.code() == Some(1) {
        return Ok(None);
    }
    Ok(Some(trim(&checked(result)?)))
}

fn branch_upstream(root: &Path, reference: &str) -> Result<Option<String>> {
    let refs = run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)",
            "--",
            reference,
        ],
    )?;
    let refs = trim(&refs);
    let upstream = refs
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .find_map(|(name, upstream)| (name == reference).then_some(upstream))
        .with_context(|| format!("本地分支 {} 不存在或尚无提交", short_ref(reference)))?;
    Ok((!upstream.is_empty()).then(|| upstream.to_owned()))
}

pub(crate) fn tracking_options(
    root: &Path,
    selected: Option<&str>,
) -> Result<Option<TrackingOptions>> {
    let reference = if let Some(reference) = selected {
        reference.to_owned()
    } else if let Some(reference) = symbolic_head(root)? {
        reference
    } else {
        return Ok(None);
    };
    let branch = reference
        .strip_prefix("refs/heads/")
        .context("无法识别本地分支")?;
    let upstream = branch_upstream(root, &reference)?;
    if selected.is_none() && upstream.is_some() {
        return Ok(None);
    }

    let refs = run(
        root,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(symref)",
            "refs/remotes",
        ],
    )?;
    let remote_branches = trim(&refs)
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .filter(|(_, symref)| symref.is_empty())
        .map(|(name, _)| name.to_owned())
        .collect();
    let remotes = if selected.is_none() {
        trim(&run(root, &["remote"])?)
            .lines()
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    Ok(Some(TrackingOptions {
        branch: branch.to_owned(),
        upstream,
        remote_branches,
        remotes,
    }))
}

pub fn history_snapshot(root: &Path, scope: &HistoryScope) -> Result<(History, HistoryStart)> {
    let head_result = output(root, &["rev-parse", "--verify", "--quiet", "HEAD"], true)?;
    let head = head_result
        .status
        .success()
        .then(|| trim(&head_result.stdout));
    let branch_result = output(root, &["symbolic-ref", "--quiet", "HEAD"], true)?;
    let head_ref = branch_result
        .status
        .success()
        .then(|| trim(&branch_result.stdout));
    let branch = head_ref
        .as_deref()
        .map_or("Detached HEAD", short_ref)
        .to_owned();
    let args = [
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(upstream)%00%(upstream:track,nobracket)%00%(symref)",
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ];
    let mut record = crate::command_history::Record::start(root, &args, true);
    let refs_result = command(Some(root), true)
        .env("LC_ALL", "C")
        .args(args)
        .output();
    record.observe(&refs_result);
    let ref_bytes =
        checked(refs_result.with_context(|| format!("无法读取 Git 引用（{}）", root.display()))?)?;
    let refs = ref_bytes
        .split(|ch| *ch == b'\n')
        .filter_map(parse_reference)
        .collect::<Vec<_>>();
    let targets = match scope {
        HistoryScope::All => refs
            .iter()
            .map(|reference| reference.target.clone())
            .chain(head.iter().cloned())
            .collect(),
        HistoryScope::Head | HistoryScope::Selected(_) => {
            let selects_ref =
                |name: &str| matches!(scope, HistoryScope::Selected(names) if names.contains(name));
            let selects_head = matches!(scope, HistoryScope::Head) || selects_ref("HEAD");
            let mut targets = BTreeSet::new();
            if selects_head {
                targets.extend(head.iter().cloned());
            }
            let mut upstreams = BTreeSet::new();
            for reference in &refs {
                let selected = selects_ref(&reference.name);
                if selected {
                    targets.insert(reference.target.clone());
                }
                let selected_head = selects_head
                    && head.is_some()
                    && head_ref.as_deref() == Some(reference.name.as_str());
                if (selected || selected_head)
                    && reference.name.starts_with("refs/heads/")
                    && let Some(upstream) = &reference.upstream
                    && upstream.name.starts_with("refs/remotes/")
                {
                    upstreams.insert(upstream.name.as_str());
                }
            }
            targets.extend(
                refs.iter()
                    .filter(|reference| upstreams.contains(reference.name.as_str()))
                    .map(|reference| reference.target.clone()),
            );
            targets.into_iter().collect()
        }
    };
    Ok((
        History { branch, head, refs },
        HistoryStart {
            root: root.to_owned(),
            targets,
        },
    ))
}

pub struct HistoryStart {
    root: PathBuf,
    targets: Vec<String>,
}

impl HistoryStart {
    pub fn open(&self, skip: usize) -> Result<Option<LogReader>> {
        if self.targets.is_empty() {
            return Ok(None);
        }
        let stderr = tempfile::tempfile()?;
        let skip = format!("--skip={skip}");
        let args = [
            "log",
            "--date-order",
            "--date=short",
            "-z",
            "--format=%H%x00%P%x00%h%x00%an%x00%ad%x00%at%x00%s",
            &skip,
            "--stdin",
            "--",
        ];
        let mut record = crate::command_history::Record::start(&self.root, &args, true);
        let mut child = command(Some(&self.root), true)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr.try_clone()?)
            .spawn()
            .inspect_err(|e| record.finish(true, e.to_string()))
            .context("无法启动 Git 历史读取")?;
        let input = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let reader = LogReader {
            record,
            child,
            stdout,
            stderr,
        };
        {
            let mut input = std::io::BufWriter::new(input);
            for target in &self.targets {
                writeln!(input, "{target}")?;
            }
            input.flush()?;
        }
        Ok(Some(reader))
    }
}

pub struct LogReader {
    record: crate::command_history::Record,
    child: Child,
    stdout: BufReader<ChildStdout>,
    stderr: std::fs::File,
}

impl LogReader {
    pub fn next_commit(&mut self) -> Result<Option<Commit>> {
        let mut bytes = Vec::new();
        for field in 0..7 {
            if self.stdout.read_until(0, &mut bytes)? == 0 || bytes.last() != Some(&0) {
                let status = self.child.wait()?;
                if !status.success() {
                    self.stderr.rewind()?;
                    let mut message = Vec::new();
                    (&mut self.stderr)
                        .take(16 * 1024)
                        .read_to_end(&mut message)?;
                    self.record
                        .finish(true, format!("{status} {}", string(&message)));
                    bail!("无法读取 Git 历史：{}", string(&message).trim());
                }
                self.record.finish(false, status.to_string());
                ensure!(field == 0 && bytes.is_empty(), "Git 历史记录不完整");
                return Ok(None);
            }
        }
        let mut fields = bytes.split(|byte| *byte == 0).map(string);
        let id = fields.next().expect("commit id");
        ensure!(oid(&id), "无法识别 Git 历史提交：{id}");
        Ok(Some(Commit {
            id,
            parents: fields
                .next()
                .expect("commit parents")
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            short: fields.next().expect("short id"),
            author: fields.next().expect("author"),
            date: fields.next().expect("date"),
            author_timestamp: fields.next().expect("author timestamp").parse().ok(),
            subject: fields.next().expect("subject"),
        }))
    }
}

impl Drop for LogReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_reference(line: &[u8]) -> Option<Reference> {
    let mut fields = line.split(|ch| *ch == 0);
    let name = string(fields.next()?);
    let direct = fields.next()?;
    let peeled = fields.next()?;
    let target = string(if peeled.is_empty() { direct } else { peeled });
    if name.is_empty() || !oid(&target) {
        return None;
    }

    let upstream = string(fields.next()?);
    let tracking = string(fields.next()?);
    let symbolic = !fields.next()?.is_empty();
    let upstream = (!upstream.is_empty()).then(|| Upstream {
        name: upstream,
        state: TrackingState::parse(&tracking),
    });
    Some(Reference {
        name,
        target,
        upstream,
        symbolic,
    })
}

#[cfg(test)]
struct HistorySample {
    info: History,
    commits: Vec<Commit>,
}

#[cfg(test)]
fn history(root: &Path, scope: &HistoryScope, limit: usize) -> Result<HistorySample> {
    let (info, source) = history_snapshot(root, scope)?;
    let mut commits = Vec::new();
    if let Some(mut reader) = source.open(0)? {
        for _ in 0..limit {
            let Some(commit) = reader.next_commit()? else {
                break;
            };
            commits.push(commit);
        }
    }
    Ok(HistorySample { info, commits })
}

pub fn status(root: &Path) -> Result<Status> {
    status_for_paths(root, &BTreeSet::new())
}

pub(crate) fn status_for_paths(root: &Path, paths: &BTreeSet<String>) -> Result<Status> {
    let mut args = vec![
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
    ];
    if !paths.is_empty() {
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
    }
    let bytes = run(root, &args)?;
    let mut fields = bytes.split(|&byte| byte == 0);
    let mut head = None;
    let mut files = Vec::new();
    let mut conflicts = BTreeMap::new();
    while let Some(record) = fields.next() {
        if let Some(value) = record.strip_prefix(b"# branch.oid ") {
            let value = string(value);
            ensure!(value == "(initial)" || oid(&value), "无法识别工作树的 HEAD");
            head = Some((value != "(initial)").then_some(value));
        } else if let Some(path) = record.strip_prefix(b"? ") {
            files.push(Change {
                path: string(path),
                old_path: None,
                code: '?',
                area: Area::Unstaged,
                left_gitlink: false,
                right_gitlink: false,
            });
        } else if record.starts_with(b"u ") {
            let parts: Vec<_> = record.splitn(11, |&byte| byte == b' ').collect();
            ensure!(parts.len() == 11, "无法读取冲突文件状态");
            let path = string(parts[10]);
            let stages = std::array::from_fn(|index| {
                (parts[3 + index] != b"000000").then(|| StageEntry {
                    mode: string(parts[3 + index]),
                    oid: string(parts[7 + index]),
                })
            });
            conflicts.insert(path.clone(), ConflictStages(stages, parts[6] == b"000000"));
            files.push(Change {
                path,
                old_path: None,
                code: 'U',
                area: Area::Unstaged,
                left_gitlink: parts[3] == b"160000" || parts[4] == b"160000",
                right_gitlink: parts[5] == b"160000" || parts[6] == b"160000",
            });
        } else if record.starts_with(b"1 ") || record.starts_with(b"2 ") {
            let renamed = record[0] == b'2';
            let field_count = if renamed { 10 } else { 9 };
            let parts: Vec<_> = record.splitn(field_count, |&byte| byte == b' ').collect();
            ensure!(
                parts.len() == field_count && parts[1].len() == 2,
                "无法读取文件状态"
            );
            let path = string(parts[field_count - 1]);
            let old = if renamed {
                Some(string(fields.next().context("重命名记录缺少原路径")?))
            } else {
                None
            };
            for (index, area) in [Area::Staged, Area::Unstaged].into_iter().enumerate() {
                let code = parts[1][index] as char;
                if code != '.' {
                    files.push(Change {
                        path: path.clone(),
                        old_path: old.clone().filter(|_| matches!(code, 'R' | 'C')),
                        code,
                        area,
                        left_gitlink: parts[3 + index] == b"160000",
                        right_gitlink: parts[4 + index] == b"160000",
                    });
                }
            }
        }
    }
    Ok(Status {
        head: head.context("工作树状态缺少 HEAD")?,
        files,
        conflicts,
    })
}

fn raw_changes(bytes: &[u8]) -> Result<Vec<Change>> {
    let mut fields = bytes.split(|ch| *ch == 0);
    let mut files = Vec::new();
    while let Some(header) = fields.next().filter(|header| !header.is_empty()) {
        let header = header.strip_prefix(b":").context("无效的文件差异记录")?;
        let parts: Vec<_> = header.split(|&byte| byte == b' ').collect();
        ensure!(parts.len() == 5, "无效的文件差异记录");
        let code = *parts[4].first().context("文件差异缺少状态")? as char;
        let first = string(fields.next().context("文件差异缺少路径")?);
        let (old_path, path) = if matches!(code, 'R' | 'C') {
            (
                Some(first),
                string(fields.next().context("重命名记录缺少目标路径")?),
            )
        } else {
            (None, first)
        };
        files.push(Change {
            path,
            old_path,
            code,
            area: Area::Commit,
            left_gitlink: parts[0] == b"160000",
            right_gitlink: parts[1] == b"160000",
        });
    }
    Ok(files)
}

pub fn commit_message(root: &Path, id: &str) -> Result<String> {
    ensure!(oid(id), "无效的提交标识");
    Ok(trim(&run(root, &["show", "-s", "--format=%B", id, "--"])?))
}

pub fn details(root: &Path, item: &Commit, previous: Option<&Commit>) -> Result<Details> {
    ensure!(oid(&item.id), "无效的提交标识");
    let from_id = previous.map(|commit| &commit.id).or(item.parents.first());
    let to = Version::Commit(item.id.clone());
    let (from, files) = if let Some(from_id) = from_id {
        ensure!(oid(from_id), "无效的父提交标识");
        (
            Version::Commit(from_id.clone()),
            run(
                root,
                &[
                    "diff",
                    "--raw",
                    "--ignore-submodules=none",
                    "--find-renames",
                    "-z",
                    from_id,
                    &item.id,
                    "--",
                ],
            )?,
        )
    } else {
        (
            Version::Empty,
            run(
                root,
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "--raw",
                    "--ignore-submodules=none",
                    "--find-renames",
                    "-r",
                    "-z",
                    &item.id,
                    "--",
                ],
            )?,
        )
    };
    let base = if let Some(previous) = previous {
        let result = output(root, &["merge-base", &previous.id, &item.id], true)?;
        if result.status.success() {
            Version::Commit(trim(&result.stdout))
        } else {
            Version::Empty
        }
    } else {
        from.clone()
    };
    let message = commit_message(root, &item.id)?;
    let title = if let Some(previous) = previous {
        format!("{} → {}", previous.short, item.short)
    } else {
        item.subject.clone()
    };
    Ok(Details {
        title,
        message,
        author: item.author.clone(),
        date: item.date.clone(),
        files: raw_changes(&files)?,
        from,
        to,
        base,
    })
}

pub fn compare(file: &Change, details: Option<&Details>, head: Option<&str>) -> Compare {
    let (mut left, mut right, base) = match file.area {
        Area::Commit => {
            let details = details.expect("commit changes require commit details");
            (
                details.from.clone(),
                details.to.clone(),
                details.base.clone(),
            )
        }
        Area::Staged => {
            let from = head.map_or(Version::Empty, |id| Version::Head(id.to_owned()));
            (from.clone(), Version::Index, from)
        }
        Area::Unstaged if file.code == 'U' => (
            Version::ConflictOurs,
            Version::ConflictWorktree,
            Version::ConflictOurs,
        ),
        Area::Unstaged => (Version::Index, Version::Worktree, Version::Index),
    };
    if matches!(file.code, 'A' | '?' | '!') {
        left = Version::Empty;
    }
    if file.code == 'D' {
        right = Version::Empty;
    }
    Compare {
        left,
        right,
        base,
        left_path: file.old_path.clone().unwrap_or_else(|| file.path.clone()),
        right_path: file.path.clone(),
        left_gitlink: file.left_gitlink,
        right_gitlink: file.right_gitlink,
    }
}

pub(crate) fn compare_status(
    file: &Change,
    details: Option<&Details>,
    status: Option<&Status>,
) -> Compare {
    let mut pair = compare(
        file,
        details,
        status.and_then(|status| status.head.as_deref()),
    );
    if file.code == 'U'
        && let Some(stages) = status.and_then(|status| status.conflicts.get(&file.path))
    {
        let version = |index: usize| {
            stages.0[index]
                .as_ref()
                .map(|entry| Version::ConflictIndex {
                    stage: (index + 1) as u8,
                    oid: entry.oid.clone(),
                })
        };
        let from = [1, 2, 0]
            .into_iter()
            .find(|index| stages.0[*index].is_some());
        pair.left = from.and_then(version).unwrap_or(Version::Empty);
        pair.left_gitlink = from
            .and_then(|index| stages.0[index].as_ref())
            .is_some_and(|entry| entry.mode == "160000");
        pair.base = version(0).unwrap_or_else(|| pair.left.clone());
        if stages.worktree_missing() {
            pair.right = Version::Empty;
            pair.right_gitlink = false;
        }
    }
    pair
}

/// Extra rows for browsing; these never enter the worktree status used for writes.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum IgnoredScope {
    #[default]
    None,
    All,
    Paths(Vec<String>),
}

pub(crate) fn exception_paths<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for line in lines.map(str::trim).filter(|line| !line.is_empty()) {
        let normalized = line.replace('\\', "/");
        let path = normalized.trim_end_matches('/');
        ensure!(
            !path.is_empty()
                && !path.contains('\0')
                && !path.as_bytes().get(1).is_some_and(|&c| c == b':')
                && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
            "请输入仓库相对路径：{line}"
        );
        paths.push(path.to_owned());
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub(crate) fn browse_files(
    root: &Path,
    revision: Option<&str>,
    ignored: &IgnoredScope,
) -> Result<Vec<Change>> {
    let mut files = Vec::new();
    let mut append = |bytes: Vec<u8>, code, area, with_mode| -> Result<()> {
        for record in bytes
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let (path, gitlink) = if with_mode {
                let tab = record
                    .iter()
                    .position(|b| *b == b'\t')
                    .context("无法读取 Git 路径")?;
                if record.starts_with(b"S ") {
                    continue;
                }
                (
                    &record[tab + 1..],
                    record[..tab].starts_with(b"160000") || record[..tab].starts_with(b"H 160000"),
                )
            } else {
                (record, false)
            };
            files.push(Change {
                path: string(path),
                old_path: None,
                code,
                area,
                left_gitlink: gitlink,
                right_gitlink: gitlink,
            });
        }
        Ok(())
    };
    if let Some(id) = revision {
        ensure!(oid(id), "无效的提交标识");
        append(run(root, &["ls-tree", "-rz", id])?, '=', Area::Commit, true)?;
    } else {
        append(
            run(root, &["ls-files", "-t", "--stage", "-z"])?,
            '=',
            Area::Unstaged,
            true,
        )?;
        let paths = match ignored {
            IgnoredScope::None => return Ok(files),
            IgnoredScope::All => Vec::new(),
            IgnoredScope::Paths(paths) => {
                let paths = exception_paths(paths.iter().map(String::as_str))?;
                if paths.is_empty() {
                    return Ok(files);
                }
                paths
            }
        };
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        append(run(root, &args)?, '!', Area::Unstaged, false)?;
    }
    Ok(files)
}

pub(crate) const PATH_LOG_PAGE: usize = 100;

mod blame;
mod path_history;
pub(crate) use blame::{Blame, blame, blame_history};
pub(crate) use path_history::{PathCommit, path_details, path_log};

pub(crate) fn path_log_head(root: &Path) -> Result<Option<String>> {
    let out = output(
        root,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        true,
    )?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let id = trim(&checked(out)?);
    ensure!(oid(&id), "无法读取当前提交");
    Ok(Some(id))
}

pub fn safe_relative(path: &str) -> Result<&Path> {
    let path = Path::new(path);
    ensure!(
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_))),
        "路径不在工作树中"
    );
    Ok(path)
}

pub fn snapshot(root: &Path, version: &Version, path: &str, missing_ok: bool) -> Result<Vec<u8>> {
    snapshot_with(root, version, path, missing_ok, &|root, args| {
        output(root, args, true)
    })
}

fn snapshot_with(
    root: &Path,
    version: &Version,
    path: &str,
    missing_ok: bool,
    read: &impl Fn(&Path, &[&str]) -> Result<Output>,
) -> Result<Vec<u8>> {
    let relative = safe_relative(path)?;
    match version {
        Version::Empty => Ok(Vec::new()),
        Version::Worktree | Version::ConflictWorktree => {
            let file = root.join(relative);
            let metadata = match std::fs::symlink_metadata(&file) {
                Err(error)
                    if (missing_ok || matches!(version, Version::ConflictWorktree))
                        && error.kind() == std::io::ErrorKind::NotFound =>
                {
                    return Ok(Vec::new());
                }
                result => result?,
            };
            if metadata.file_type().is_symlink() {
                return Ok(std::fs::read_link(&file)?
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec());
            }
            ensure!(metadata.is_file(), "此条目不是普通文件");
            ensure!(
                file.canonicalize()?.starts_with(root.canonicalize()?),
                "文件位于工作树之外"
            );
            ensure!(metadata.len() <= MAX_SNAPSHOT, SnapshotLimit);
            let mut bytes = Vec::new();
            std::fs::File::open(file)?
                .take(MAX_SNAPSHOT + 1)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= MAX_SNAPSHOT, SnapshotLimit);
            Ok(bytes)
        }
        Version::Index
        | Version::ConflictOurs
        | Version::ConflictIndex { .. }
        | Version::Head(_)
        | Version::Commit(_) => {
            let spec = match version {
                Version::Head(id) | Version::Commit(id) => {
                    ensure!(oid(id), "无效的提交标识");
                    format!("{id}:{path}")
                }
                Version::ConflictOurs => format!(":2:{path}"),
                Version::ConflictIndex { oid: id, .. } => {
                    ensure!(oid(id), "无效的冲突对象标识");
                    id.clone()
                }
                _ => format!(":{path}"),
            };
            let size = read(root, &["cat-file", "-s", &spec])?;
            if (missing_ok || matches!(version, Version::ConflictOurs)) && !size.status.success() {
                return Ok(Vec::new());
            }
            let size: u64 = trim(&checked(size)?).parse().context("无法读取文件大小")?;
            ensure!(size <= MAX_SNAPSHOT, SnapshotLimit);
            checked(read(root, &["cat-file", "blob", &spec])?).context("无法读取文件版本")
        }
    }
}

pub fn diff_snapshot(
    worktree: &Path,
    version: &Version,
    path: &str,
    gitlink: bool,
) -> Result<Vec<u8>> {
    diff_snapshot_with(worktree, version, path, gitlink, &|root, args| {
        output(root, args, true)
    })
}

pub(crate) fn diff_snapshot_cancellable(
    root: &Path,
    version: &Version,
    path: &str,
    gitlink: bool,
    cancel: &crate::builtin_diff::Cancellation,
) -> Result<Vec<u8>> {
    ensure!(!cancel.requested(), "读取已取消");
    diff_snapshot_with(root, version, path, gitlink, &|root, args| {
        ensure!(!cancel.requested(), "读取已取消");
        #[cfg(windows)]
        {
            let mut record = crate::command_history::Record::start(root, args, true);
            let result: Result<Output> = (|| {
                let mut child = command(Some(root), true)
                    .args(args)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                match crate::window_job::assign(&child, Default::default()) {
                    Ok(job) => crate::window_job::cancel_with(job, cancel.signal(), || {
                        Ok(child.wait_with_output()?)
                    }),
                    Err(error) => {
                        if child.try_wait()?.is_some() {
                            return Ok(child.wait_with_output()?);
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        Err(error.into())
                    }
                }
            })();
            record.observe(&result);
            result
        }
        #[cfg(not(windows))]
        output(root, args, true)
    })
}

fn diff_snapshot_with(
    worktree: &Path,
    version: &Version,
    path: &str,
    gitlink: bool,
    read: &impl Fn(&Path, &[&str]) -> Result<Output>,
) -> Result<Vec<u8>> {
    if !gitlink {
        return snapshot_with(worktree, version, path, false, read);
    }
    let run = |root: &Path, args: &[&str]| checked(read(root, args)?);
    let relative = safe_relative(path)?;
    let id = match version {
        Version::Index | Version::ConflictOurs => {
            let key = if matches!(version, Version::ConflictOurs) {
                format!(":2:{path}")
            } else {
                format!(":{path}")
            };
            trim(&run(worktree, &["rev-parse", "--verify", &key])?)
        }
        Version::Head(id) | Version::Commit(id) => {
            ensure!(oid(id), "无效的提交标识");
            trim(&run(
                worktree,
                &["rev-parse", "--verify", &format!("{id}:{path}")],
            )?)
        }
        Version::ConflictIndex { oid, .. } => oid.clone(),
        Version::Worktree | Version::ConflictWorktree => {
            let module = worktree.join(relative);
            ensure!(module.join(".git").exists(), "子模块未检出");
            let top = run(&module, &["rev-parse", "--show-toplevel"])?;
            ensure!(
                PathBuf::from(trim(&top)).canonicalize()? == module.canonicalize()?,
                "子模块未检出"
            );
            trim(&run(&module, &["rev-parse", "--verify", "HEAD"])?)
        }
        Version::Empty => return Ok(Vec::new()),
    };
    ensure!(oid(&id), "无效的子模块提交标识");
    Ok(format!("Subproject commit {id}\n").into_bytes())
}

pub(crate) struct LfsPointer<'a> {
    oid: &'a str,
    size: u64,
}

impl<'a> LfsPointer<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Option<Self>> {
        const VERSION: &str = "version https://git-lfs.github.com/spec/v1";
        if !bytes.starts_with(VERSION.as_bytes()) {
            return Ok(None);
        }
        ensure!(bytes.len() <= 1024, "无效的 Git LFS 指针");
        let mut lines = std::str::from_utf8(bytes)
            .context("无效的 Git LFS 指针")?
            .lines();
        ensure!(lines.next() == Some(VERSION), "无效的 Git LFS 指针");
        let oid_line = lines.find(|line| !line.starts_with("ext-"));
        let oid = oid_line
            .and_then(|line| line.strip_prefix("oid sha256:"))
            .filter(|oid| {
                oid.len() == 64
                    && oid
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .context("无效的 Git LFS 对象标识")?;
        let size = lines
            .next()
            .and_then(|line| line.strip_prefix("size "))
            .and_then(|size| size.parse().ok())
            .context("无效的 Git LFS 对象大小")?;
        ensure!(lines.next().is_none(), "无效的 Git LFS 指针");
        Ok(Some(Self { oid, size }))
    }

    pub fn read(&self, dir: &Path) -> Result<Option<Vec<u8>>> {
        ensure!(self.size <= MAX_SNAPSHOT, SnapshotLimit);
        let oid = self.oid;
        let path = dir.join(&oid[..2]).join(&oid[2..4]).join(oid);
        let metadata = match std::fs::metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            result => result.context("无法读取 Git LFS 对象信息")?,
        };
        ensure!(
            metadata.is_file() && metadata.len() == self.size,
            "本地 Git LFS 对象大小不符"
        );
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(self.size + 1).read_to_end(&mut bytes))
            .context("无法读取 Git LFS 对象")?;
        ensure!(bytes.len() as u64 == self.size, "本地 Git LFS 对象大小不符");
        Ok(Some(bytes))
    }
}

pub(crate) fn lfs_object_dir(root: &Path) -> Result<PathBuf> {
    let common_dir = run(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let config = output(root, &["config", "--null", "--get", "lfs.storage"], true)?;
    let storage = if config.status.code() == Some(1) {
        String::new()
    } else {
        string(&checked(config)?).trim_end_matches('\0').to_owned()
    };
    let storage = if storage.is_empty() { "lfs" } else { &storage };
    Ok(PathBuf::from(trim(&common_dir))
        .join(storage)
        .join("objects"))
}

pub(crate) fn download_lfs_object(
    root: &Path,
    path: &str,
    pointer: &[u8],
    canceled: impl Fn() -> bool,
) -> Result<()> {
    const TIMEOUT: Duration = Duration::from_secs(15);
    const CANCELED: &str = "Git LFS 下载已取消";
    const FAILED: &str = "无法下载 Git LFS 对象";
    ensure!(!canceled(), CANCELED);
    // Git LFS smudge also attempts to install hooks. Keep those inside the temporary directory.
    let hooks = tempfile::tempdir().context(FAILED)?;
    let mut hooks_config = OsString::from("core.hooksPath=");
    hooks_config.push(hooks.path());
    let mut record =
        crate::command_history::Record::start(root, &["lfs", "smudge", "--", path], true);
    let mut child = command(Some(root), true)
        .arg("-c")
        .arg(hooks_config)
        .args(["lfs", "smudge", "--", path])
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("GIT_LFS_PROGRESS")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .inspect_err(|e| record.finish(true, e.to_string()))
        .context(FAILED)?;
    let started = Instant::now();
    let result = (|| {
        #[cfg(windows)]
        let _job = crate::window_job::assign(&child, Default::default()).context(FAILED)?;
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(pointer)
            .context(FAILED)?;
        loop {
            ensure!(!canceled(), CANCELED);
            if let Some(status) = child.try_wait().context(FAILED)? {
                ensure!(status.success(), FAILED);
                return Ok(());
            }
            ensure!(started.elapsed() < TIMEOUT, "Git LFS 下载超时");
            std::thread::sleep(Duration::from_millis(25));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    match &result {
        Ok(()) => record.finish(false, "退出码 0".into()),
        Err(e) => record.finish(true, e.to_string()),
    }
    result
}

pub fn base_snapshot(root: &Path, pair: &Compare) -> Result<Vec<u8>> {
    let version = &pair.base;
    let path = &pair.left_path;
    let gitlink = match version {
        Version::Head(id) | Version::Commit(id) if pair.left_gitlink || pair.right_gitlink => {
            run(root, &["ls-tree", "-z", id, "--", path])?.starts_with(b"160000 ")
        }
        Version::Index | Version::ConflictOurs | Version::ConflictIndex { .. } => pair.left_gitlink,
        _ => false,
    };
    if gitlink {
        diff_snapshot(root, version, path, true)
    } else {
        snapshot(root, version, path, true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Operation {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    StageAll,
    DeleteFiles {
        paths: Vec<String>,
        mode: DeleteMode,
    },
    ResolveConflict {
        path: String,
        stages: ConflictStages,
        choice: ConflictChoice,
    },
    SaveWorkbookConflict(std::sync::Arc<crate::workbook_merge::Save>),
    DiscardUnstaged,
    DiscardFiles {
        tracked: Vec<String>,
        untracked: Vec<String>,
    },
    Commit(String),
    Amend {
        head: String,
        message: String,
    },
    Switch(String),
    CheckoutRemote {
        branch: String,
        remote: String,
    },
    Branch(String),
    CheckoutCommit(String),
    ResetCommit {
        commit: String,
        mode: ResetMode,
    },
    MergeCommit(String),
    CherryPick {
        commit: String,
        mainline: Option<usize>,
    },
    BranchAt {
        name: String,
        commit: String,
    },
    TagAt {
        name: String,
        commit: String,
    },
    Fetch,
    Pull {
        autostash: bool,
    },
    Push,
    SetUpstream {
        branch: String,
        upstream: String,
    },
    PushNewUpstream {
        branch: String,
        remote: String,
    },
    Recover {
        expected: Box<RecoveryState>,
        action: RecoveryAction,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RefreshScope {
    pub history: bool,
    pub status: Option<StatusScope>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StatusScope {
    Files,
    Full,
}

impl RefreshScope {
    pub const FILES: Self = Self {
        history: false,
        status: Some(StatusScope::Files),
    };
    pub const STATUS: Self = Self {
        history: false,
        status: Some(StatusScope::Full),
    };
    pub const HISTORY: Self = Self {
        history: true,
        status: None,
    };
    pub const BOTH: Self = Self {
        history: true,
        status: Some(StatusScope::Full),
    };

    pub fn union(self, other: Self) -> Self {
        Self {
            history: self.history || other.history,
            status: self.status.max(other.status),
        }
    }

    pub fn is_empty(self) -> bool {
        !self.history && self.status.is_none()
    }
}

pub(crate) struct AfterSuccess {
    pub immediate: ImmediateChange,
    pub readback: Option<TargetedRead>,
    pub refresh: RefreshScope,
}

pub(crate) enum ImmediateChange {
    None,
    Index {
        source: Area,
        unconfirmed: BTreeSet<String>,
    },
    Reference(Reference),
}

pub(crate) enum HeadUpdate {
    LocateCommit,
    SwitchBranch,
    IfMoved(Option<String>),
}

pub(crate) enum TargetedRead {
    Index {
        source: Area,
        paths: BTreeSet<String>,
    },
    Discard(BTreeSet<String>),
    Head(HeadUpdate),
}

pub(crate) enum ConfirmedChange {
    Index {
        source: Area,
        paths: BTreeSet<String>,
        status: Status,
    },
    Discard {
        paths: BTreeSet<String>,
        status: Status,
    },
    Head {
        head: CurrentHead,
        switch_branch: bool,
    },
}

pub(crate) struct CurrentHead {
    pub id: String,
    pub parents: Vec<String>,
    pub reference: Option<String>,
}

impl CurrentHead {
    pub fn branch(&self) -> &str {
        self.reference.as_deref().map_or("Detached HEAD", short_ref)
    }
}

impl TargetedRead {
    pub fn prepare(&mut self, root: &Path) {
        if let Self::Head(HeadUpdate::IfMoved(before)) = self {
            *before = run(root, &["rev-parse", "--verify", "HEAD"])
                .ok()
                .map(|bytes| trim(&bytes))
                .filter(|id| oid(id));
        }
    }

    pub fn read(self, root: &Path) -> Result<Option<ConfirmedChange>> {
        let change = match self {
            Self::Index { source, paths } => {
                let status = status_for_paths(root, &paths)?;
                ConfirmedChange::Index {
                    source,
                    paths,
                    status,
                }
            }
            Self::Discard(paths) => {
                let status = status_for_paths(root, &paths)?;
                ConfirmedChange::Discard { paths, status }
            }
            Self::Head(mode) => {
                let head = current_head(root)?;
                if let HeadUpdate::IfMoved(before) = &mode
                    && before.as_ref().is_none_or(|id| id == &head.id)
                {
                    return Ok(None);
                }
                ConfirmedChange::Head {
                    head,
                    switch_branch: matches!(mode, HeadUpdate::SwitchBranch),
                }
            }
        };
        Ok(Some(change))
    }
}

fn current_head(root: &Path) -> Result<CurrentHead> {
    let reference = symbolic_head(root)?;
    let revision = trim(&run(root, &["show", "-s", "--format=%H %P", "HEAD", "--"])?);
    let mut ids = revision.split_ascii_whitespace();
    let id = ids
        .next()
        .filter(|id| oid(id))
        .context("无法识别当前 HEAD")?;
    let parents = ids.map(str::to_owned).collect::<Vec<_>>();
    ensure!(
        parents.iter().all(|parent| oid(parent)),
        "无法识别 HEAD 的父提交"
    );
    Ok(CurrentHead {
        id: id.to_owned(),
        parents,
        reference,
    })
}

impl Operation {
    pub(crate) fn requires_idle_worktree(&self) -> bool {
        matches!(
            self,
            Self::Commit(_)
                | Self::Amend { .. }
                | Self::Switch(_)
                | Self::CheckoutRemote { .. }
                | Self::Branch(_)
                | Self::ResetCommit { .. }
                | Self::CheckoutCommit(_)
                | Self::MergeCommit(_)
                | Self::CherryPick { .. }
                | Self::Pull { .. }
                | Self::Push
                | Self::SetUpstream { .. }
                | Self::PushNewUpstream { .. }
        )
    }

    pub(crate) fn after_success(&self, cached_status: Option<&Status>) -> AfterSuccess {
        const MAX_TARGETED_PATHS: usize = 32;
        if let Some(source) = self.index_source() {
            let refresh = match self {
                Self::Stage(paths) | Self::Unstage(paths)
                    if cached_status
                        .is_some_and(|status| status.has_ordinary_index_paths(paths)) =>
                {
                    RefreshScope::FILES
                }
                _ => RefreshScope::STATUS,
            };
            let mut unconfirmed = cached_status
                .map(|status| status.index_paths_to_confirm(self))
                .unwrap_or_default();
            if let Self::Unstage(paths) = self {
                // A path-limited reset can succeed even when the path no longer matches.
                unconfirmed.extend(paths.iter().cloned());
            }
            let readback = (!unconfirmed.is_empty() && unconfirmed.len() <= MAX_TARGETED_PATHS)
                .then(|| TargetedRead::Index {
                    source,
                    paths: unconfirmed.clone(),
                });
            return AfterSuccess {
                immediate: ImmediateChange::Index {
                    source,
                    unconfirmed,
                },
                readback,
                refresh,
            };
        }
        let (immediate, readback, refresh) = match self {
            Self::DeleteFiles { .. }
            | Self::ResolveConflict { .. }
            | Self::SaveWorkbookConflict(_) => (ImmediateChange::None, None, RefreshScope::STATUS),
            Self::DiscardUnstaged | Self::DiscardFiles { .. } => {
                let paths = match self {
                    Self::DiscardFiles { tracked, untracked }
                        if tracked.len() + untracked.len() <= MAX_TARGETED_PATHS =>
                    {
                        tracked.iter().chain(untracked).cloned().collect()
                    }
                    Self::DiscardFiles { .. } => BTreeSet::new(),
                    _ => cached_status
                        .into_iter()
                        .flat_map(|status| &status.files)
                        .filter(|file| discardable(file))
                        .take(MAX_TARGETED_PATHS + 1)
                        .map(|file| file.path.clone())
                        .collect(),
                };
                let readback = (!paths.is_empty() && paths.len() <= MAX_TARGETED_PATHS)
                    .then_some(TargetedRead::Discard(paths));
                (ImmediateChange::None, readback, RefreshScope::STATUS)
            }
            Self::BranchAt { name, commit } | Self::TagAt { name, commit } => {
                let namespace = if matches!(self, Self::TagAt { .. }) {
                    "tags"
                } else {
                    "heads"
                };
                let reference = Reference {
                    name: format!("refs/{namespace}/{name}"),
                    target: commit.clone(),
                    upstream: None,
                    symbolic: false,
                };
                (
                    ImmediateChange::Reference(reference),
                    None,
                    RefreshScope::HISTORY,
                )
            }
            Self::Fetch | Self::Push | Self::SetUpstream { .. } | Self::PushNewUpstream { .. } => {
                (ImmediateChange::None, None, RefreshScope::HISTORY)
            }
            Self::Commit(_)
            | Self::Amend { .. }
            | Self::ResetCommit { .. }
            | Self::CherryPick { .. } => (
                ImmediateChange::None,
                Some(TargetedRead::Head(HeadUpdate::LocateCommit)),
                RefreshScope::BOTH,
            ),
            Self::CheckoutRemote { .. }
            | Self::Switch(_)
            | Self::Branch(_)
            | Self::CheckoutCommit(_)
            | Self::Recover { .. } => (
                ImmediateChange::None,
                Some(TargetedRead::Head(HeadUpdate::SwitchBranch)),
                RefreshScope::BOTH,
            ),
            Self::MergeCommit(_) | Self::Pull { .. } => (
                ImmediateChange::None,
                Some(TargetedRead::Head(HeadUpdate::IfMoved(None))),
                RefreshScope::BOTH,
            ),
            Self::Stage(_) | Self::Unstage(_) | Self::StageAll => unreachable!("index plan"),
        };
        AfterSuccess {
            immediate,
            readback,
            refresh,
        }
    }

    pub(crate) fn refresh_after_failure(&self) -> RefreshScope {
        if matches!(
            self,
            Self::Recover { .. } | Self::Pull { .. } | Self::ResetCommit { .. }
        ) {
            RefreshScope::BOTH
        } else if matches!(self, Self::Push | Self::PushNewUpstream { .. }) {
            RefreshScope::HISTORY
        } else if self.requires_idle_worktree()
            || matches!(
                self,
                Self::DiscardFiles { .. }
                    | Self::DeleteFiles { .. }
                    | Self::ResolveConflict { .. }
                    | Self::SaveWorkbookConflict(_)
            )
        {
            RefreshScope::STATUS
        } else {
            RefreshScope::default()
        }
    }

    pub(crate) fn index_source(&self) -> Option<Area> {
        match self {
            Self::Stage(_) | Self::StageAll => Some(Area::Unstaged),
            Self::Unstage(_) => Some(Area::Staged),
            _ => None,
        }
    }

    pub(crate) fn affects_index_path(&self, path: &str) -> bool {
        match self {
            Self::Stage(paths) | Self::Unstage(paths) => paths.iter().any(|entry| entry == path),
            Self::StageAll => true,
            _ => false,
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Stage(_) => "stage",
            Self::Unstage(_) => "unstage",
            Self::StageAll => "stage_all",
            Self::DeleteFiles { .. } => "delete_files",
            Self::ResolveConflict { .. } => "resolve_conflict",
            Self::SaveWorkbookConflict(_) => "save_workbook_conflict",
            Self::DiscardUnstaged | Self::DiscardFiles { .. } => "discard_unstaged",
            Self::Commit(_) => "commit",
            Self::Amend { .. } => "commit_amend",
            Self::Switch(_) => "switch",
            Self::CheckoutRemote { .. } => "checkout_remote",
            Self::Branch(_) | Self::BranchAt { .. } => "branch_create",
            Self::ResetCommit { .. } => "reset_commit",
            Self::CheckoutCommit(_) => "checkout_commit",
            Self::MergeCommit(_) => "merge_commit",
            Self::CherryPick { .. } => "cherry_pick",
            Self::TagAt { .. } => "tag_create",
            Self::Fetch => "fetch",
            Self::Pull { .. } => "pull",
            Self::Push | Self::PushNewUpstream { .. } => "push",
            Self::SetUpstream { .. } => "set_upstream",
            Self::Recover {
                action: RecoveryAction::Continue,
                ..
            } => "operation_continue",
            Self::Recover {
                action: RecoveryAction::Skip,
                ..
            } => "operation_skip",
            Self::Recover {
                action: RecoveryAction::Abort,
                ..
            } => "operation_abort",
        }
    }

    pub fn execute(&self, worktree: &Path) -> Result<String> {
        self.execute_with_editor(worktree, None)
    }

    pub(crate) fn execute_with_editor(
        &self,
        worktree: &Path,
        editor: Option<&mut (dyn FnMut(RebaseMessageRequest) + Send)>,
    ) -> Result<String> {
        ensure!(
            root(worktree)?.canonicalize()? == worktree.canonicalize()?,
            "Git 操作需要工作树根目录"
        );
        let root = worktree;
        if self.requires_idle_worktree() {
            let dir = worktree_git_dir(root)?;
            ensure!(
                recovery_state(root, &dir, None)?.is_none(),
                "请先处理进行中的 Git 操作"
            );
        }
        let parent_number;
        let upstream_option;
        let push_refspec;
        let mut pathspec_input = None;
        let args = match self {
            Self::Stage(paths) | Self::Unstage(paths) => {
                let mut args = if matches!(self, Self::Stage(_)) {
                    vec!["add"]
                } else if output(root, &["rev-parse", "--verify", "--quiet", "HEAD"], true)?
                    .status
                    .success()
                {
                    vec!["reset", "--quiet", "--no-refresh", "HEAD"]
                } else {
                    vec!["rm", "-f", "--cached", "--ignore-unmatch"]
                };
                pathspec_input = append_literal_paths(&mut args, paths)?;
                args
            }
            Self::StageAll => vec!["add", "--all", "--", "."],
            Self::ResolveConflict {
                path,
                stages,
                choice,
            } => {
                return resolve_conflict(root, path, stages, *choice);
            }
            Self::SaveWorkbookConflict(save) => return save.execute(root),
            Self::DeleteFiles { paths, mode } => {
                let targets = deletion_targets(root, paths)?;
                match mode {
                    DeleteMode::Trash => {
                        crate::desktop::move_to_trash(&targets).with_context(|| {
                            format!("无法将文件移到系统{}", crate::desktop::TRASH_NAME)
                        })?
                    }
                    DeleteMode::Permanent => {
                        for (path, target) in paths.iter().zip(&targets) {
                            std::fs::remove_file(target)
                                .with_context(|| format!("无法永久删除「{path}」"))?;
                        }
                    }
                }
                for (path, target) in paths.iter().zip(&targets) {
                    match std::fs::symlink_metadata(target) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => {
                            return Err(error).with_context(|| format!("无法核对「{path}」"));
                        }
                        Ok(_) => bail!("「{path}」仍在工作树中"),
                    }
                }
                return Ok(format!(
                    "已处理 {} 个工作树文件（{}）",
                    targets.len(),
                    mode.label()
                ));
            }
            Self::DiscardUnstaged => {
                validate_worktree_restore(root)?;
                vec![
                    "restore",
                    "--worktree",
                    "--no-recurse-submodules",
                    "--",
                    ".",
                ]
            }
            Self::DiscardFiles { tracked, untracked } => {
                return discard_files(root, tracked, untracked, crate::desktop::move_to_trash);
            }
            Self::Amend { head, message } => {
                ensure!(
                    trim(&run(root, &["rev-parse", "--verify", "HEAD"])?) == *head,
                    "上一提交已变化，请刷新并重新选择修订目标"
                );
                if message.is_empty() {
                    vec!["commit", "--amend", "--no-edit"]
                } else {
                    vec!["commit", "--amend", "-m", message]
                }
            }
            Self::Commit(message) => {
                ensure!(!message.trim().is_empty(), "请输入提交说明");
                vec!["commit", "-m", message]
            }
            Self::Switch(branch) => {
                validate_branch(root, branch)?;
                vec!["switch", "--", branch]
            }
            Self::CheckoutRemote { branch, remote } => {
                ensure!(remote.starts_with("refs/remotes/"), "请选择远程分支");
                validate_branch(root, branch)?;
                vec!["switch", "--track", "-c", branch, "--", remote]
            }
            Self::Branch(branch) => {
                validate_branch(root, branch)?;
                vec!["switch", "-c", branch]
            }
            Self::ResetCommit { commit, mode } => {
                ensure!(oid(commit), "无效的提交标识");
                vec!["reset", mode.flag(), commit, "--"]
            }
            Self::CheckoutCommit(commit) => {
                ensure!(oid(commit), "无效的提交标识");
                vec!["switch", "--detach", "--", commit]
            }
            Self::MergeCommit(commit) => {
                ensure!(oid(commit), "无效的提交标识");
                vec!["merge", "--no-edit", "--", commit]
            }
            Self::CherryPick { commit, mainline } => {
                ensure!(oid(commit), "无效的提交标识");
                if let Some(parent) = mainline {
                    parent_number = parent.to_string();
                    vec!["cherry-pick", "--mainline", &parent_number, "--", commit]
                } else {
                    vec!["cherry-pick", "--", commit]
                }
            }
            Self::BranchAt { name, commit } => {
                ensure!(oid(commit), "无效的提交标识");
                validate_branch(root, name)?;
                vec!["branch", "--", name, commit]
            }
            Self::TagAt { name, commit } => {
                ensure!(oid(commit), "无效的提交标识");
                run(root, &["check-ref-format", &format!("refs/tags/{name}")])?;
                vec!["tag", "--no-sign", "--", name, commit]
            }
            Self::Fetch => vec!["fetch", "--all"],
            Self::Pull { autostash: true } => vec!["pull", "--rebase", "--autostash"],
            Self::Pull { autostash: false } => vec!["pull"],
            Self::Push => vec!["push"],
            Self::SetUpstream { branch, upstream } => {
                ensure!(upstream.starts_with("refs/remotes/"), "请选择远端分支");
                upstream_option = format!("--set-upstream-to={upstream}");
                vec!["branch", &upstream_option, "--", branch]
            }
            Self::PushNewUpstream { branch, remote } => {
                let reference = format!("refs/heads/{branch}");
                ensure!(
                    symbolic_head(root)?.as_deref() == Some(reference.as_str())
                        && branch_upstream(root, &reference)?.is_none(),
                    "当前分支或跟踪关系已变化，请重新确认推送"
                );
                run(root, &["remote", "get-url", "--push", "--", remote])?;
                push_refspec = format!("{reference}:{reference}");
                vec!["push", "--set-upstream", "--", remote, &push_refspec]
            }
            Self::Recover { expected, action } => {
                return recovery::recover(root, expected, *action, editor);
            }
        };
        let out = write_with_pathspec(root, &args, pathspec_input)?;
        let stderr = trim(&out.stderr);
        let stdout = trim(&checked(out)?);
        if matches!(self, Self::Pull { .. }) {
            // Git can exit successfully even if restoring the autostash leaves conflicts.
            ensure!(
                run(root, &["ls-files", "--unmerged", "-z"])?.is_empty(),
                "拉取后仍有文件冲突。请检查工作树和 stash 列表。\n{stderr}\n{stdout}"
            );
        }
        let mut message = if stdout.is_empty() { stderr } else { stdout };
        let tag_args: &[&str] = match self {
            Self::Push => &["push", "--tags"],
            Self::PushNewUpstream { remote, .. } => &["push", "--tags", "--", remote],
            _ => return Ok(message),
        };
        // A push with only --tags skips Git's default branch refspec selection.
        let tags = output(root, tag_args, false)
            .and_then(|out| {
                let stderr = trim(&out.stderr);
                let stdout = trim(&checked(out)?);
                Ok(if stdout.is_empty() { stderr } else { stdout })
            })
            .context("分支推送已完成，标签推送失败")?;
        if !tags.is_empty() {
            if !message.is_empty() {
                message.push('\n');
            }
            message.push_str(&tags);
        }
        Ok(message)
    }
}

fn append_literal_paths<'a>(
    args: &mut Vec<&'a str>,
    paths: &'a [String],
) -> Result<Option<std::fs::File>> {
    ensure!(!paths.is_empty(), "没有选中的文件");
    for path in paths {
        safe_relative(path)?;
        ensure!(!path.contains('\0'), "文件路径包含无效字符");
    }
    if paths.len() == 1 {
        args.extend(["--", paths[0].as_str()]);
        return Ok(None);
    }
    let mut input = tempfile::tempfile().context("无法创建 Git 操作的路径列表")?;
    for path in paths {
        input.write_all(path.as_bytes())?;
        input.write_all(b"\0")?;
    }
    input.rewind()?;
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    Ok(Some(input))
}

fn write_with_pathspec(root: &Path, args: &[&str], input: Option<std::fs::File>) -> Result<Output> {
    if let Some(input) = input {
        command(Some(root), false)
            .args(args)
            .stdin(input)
            .output()
            .with_context(|| format!("无法执行 Git（{}）", root.display()))
    } else {
        output(root, args, false)
    }
}

fn discard_files(
    root: &Path,
    tracked: &[String],
    untracked: &[String],
    move_to_trash: impl FnOnce(&[PathBuf]) -> Result<()>,
) -> Result<String> {
    let count = tracked.len() + untracked.len();
    ensure!(count > 0, "没有选中的文件");
    let mut trash_paths = confirm_discard_files(root, tracked, untracked)?;
    if !tracked.is_empty() {
        let mut args = vec!["restore", "--worktree", "--no-recurse-submodules"];
        let input = append_literal_paths(&mut args, tracked)?;
        checked(write_with_pathspec(root, &args, input)?)?;
        if !untracked.is_empty() {
            // A restore may take time or change the ignore rules.
            trash_paths = confirm_discard_files(root, &[], untracked)?;
        }
    }
    if !trash_paths.is_empty() {
        move_to_trash(&trash_paths).context("无法将未跟踪文件移到系统回收站")?;
    }
    Ok(format!("已丢弃 {count} 个文件"))
}

fn confirm_discard_files(
    root: &Path,
    tracked: &[String],
    untracked: &[String],
) -> Result<Vec<PathBuf>> {
    let changes = status(root)?.files;
    let candidates: BTreeMap<_, _> = changes
        .iter()
        .filter(|file| file.can_discard())
        .map(|file| (file.path.as_str(), file))
        .collect();
    let lookup = |path: &str, untracked| {
        candidates
            .get(path)
            .filter(|file| file.can_move_to_trash() == untracked)
            .with_context(|| format!("{path} 的文件状态已变化，请刷新文件列表后重试"))
    };
    for path in tracked {
        let file = lookup(path, false)?;
        if file.code != 'M' {
            check_discard_path(root, path, false)?;
        }
    }
    untracked
        .iter()
        .map(|path| {
            lookup(path, true)?;
            check_discard_path(root, path, true)
        })
        .collect()
}

fn validate_worktree_restore(root: &Path) -> Result<()> {
    let changes = status(root)?.files;
    ensure!(
        changes.iter().all(|file| file.code != 'U'),
        "请先解决工作树中的冲突"
    );
    for file in changes
        .iter()
        .filter(|file| file.can_discard_unstaged() && file.code != 'M')
    {
        check_discard_path(root, &file.path, false)?;
    }
    Ok(())
}

fn deletion_targets(root: &Path, paths: &[String]) -> Result<Vec<PathBuf>> {
    ensure!(!paths.is_empty(), "没有选中的文件");
    paths
        .iter()
        .map(|path| {
            let relative = safe_relative(path)?;
            ensure!(
                !relative.components().any(|part| part
                    .as_os_str()
                    .eq_ignore_ascii_case(std::ffi::OsStr::new(".git"))),
                "不能删除 Git 元数据"
            );
            check_discard_path(root, path, true)
        })
        .collect()
}

pub(crate) fn verify_conflict(root: &Path, path: &str, stages: &ConflictStages) -> Result<PathBuf> {
    let file = check_discard_path(root, path, false)?;
    let status = status_for_paths(root, &BTreeSet::from([path.to_owned()]))?;
    ensure!(
        status
            .conflicts
            .get(path)
            .is_some_and(|current| current.0 == stages.0),
        "索引中的冲突版本已变化，请重新打开"
    );
    ensure!(
        stages
            .0
            .iter()
            .flatten()
            .all(|entry| entry.mode != "160000"),
        "请在子模块中处理冲突"
    );
    Ok(file)
}

pub(crate) const MAX_MERGE_WORKBOOK_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn conflict_blobs(root: &Path, stages: &ConflictStages) -> Result<[Option<Vec<u8>>; 3]> {
    let mut blobs = [None, None, None];
    for (blob, entry) in blobs.iter_mut().zip(&stages.0) {
        if let Some(entry) = entry {
            let size: u64 = trim(&run(root, &["cat-file", "-s", &entry.oid])?).parse()?;
            ensure!(size <= MAX_MERGE_WORKBOOK_BYTES, "工作簿超过合并大小上限");
            *blob = Some(run(root, &["cat-file", "blob", &entry.oid])?);
        }
    }
    Ok(blobs)
}

fn resolve_conflict(
    root: &Path,
    path: &str,
    stages: &ConflictStages,
    choice: ConflictChoice,
) -> Result<String> {
    let file = verify_conflict(root, path, stages)?;
    ensure!(stages.supports(choice), "该冲突缺少所需版本");
    if choice == ConflictChoice::StageDeletion {
        match std::fs::symlink_metadata(file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("无法核对工作树文件"),
            Ok(_) => bail!("工作树文件已重新出现，请刷新后重新选择"),
        }
        checked(output(
            root,
            &["update-index", "--force-remove", "--", path],
            false,
        )?)?;
        return Ok("已暂存删除并解决冲突".into());
    }
    if let Some(index) = choice.index() {
        if let Some(entry) = &stages.0[index] {
            let stage = format!("--stage={}", index + 1);
            checked(output(
                root,
                &["checkout-index", "--force", &stage, "--", path],
                false,
            )?)?;
            let cache = format!("{},{},{}", entry.mode, entry.oid, path);
            checked(output(
                root,
                &["update-index", "--cacheinfo", &cache],
                false,
            )?)?;
        } else {
            checked(output(root, &["rm", "-f", "--", path], false)?)?;
        }
        return Ok("已暂存冲突解决结果".into());
    }

    ensure!(
        conflict_blobs(root, stages)?
            .iter()
            .flatten()
            .all(|blob| !blob.contains(&0)),
        "二进制文件无法重建文本冲突标记"
    );
    checked(output(
        root,
        &["checkout", "--conflict=merge", "--", path],
        false,
    )?)?;
    Ok("已重建冲突标记".into())
}

fn check_discard_path(root: &Path, path: &str, untracked: bool) -> Result<PathBuf> {
    let relative = safe_relative(path)?;
    let mut current = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        let kind = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata.file_type(),
            Err(error) if !untracked && error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error).with_context(|| format!("无法检查 {path}")),
        };
        let matches_path = if parts.peek().is_some() {
            kind.is_dir()
        } else if untracked {
            kind.is_file() || kind.is_symlink()
        } else {
            !kind.is_dir()
        };
        ensure!(matches_path, "{path} 已被其他文件或目录占用");
    }
    Ok(root.join(relative))
}

fn validate_branch(root: &Path, branch: &str) -> Result<()> {
    ensure!(
        !branch.starts_with('-') && !branch.starts_with('@'),
        "请输入有效的分支名称"
    );
    run(root, &["check-ref-format", "--branch", branch])?;
    Ok(())
}

pub fn git_dir() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).find(|path| {
        path.join(if cfg!(windows) {
            OsStr::new("git.exe")
        } else {
            OsStr::new("git")
        })
        .is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_operations_reuse_submodules_only_for_known_ordinary_paths() {
        let file = |path: &str| Change {
            path: path.into(),
            old_path: None,
            code: 'M',
            area: Area::Unstaged,
            left_gitlink: false,
            right_gitlink: false,
        };
        let status = Status {
            head: None,
            conflicts: BTreeMap::new(),
            files: vec![
                file("普通.txt"),
                file("nested/"),
                Change {
                    old_path: Some(".gitmodules".into()),
                    ..file("renamed")
                },
                Change {
                    left_gitlink: true,
                    ..file("module")
                },
            ],
        };
        for path in ["missing", "nested/", ".gitmodules", "renamed", "module"] {
            for operation in [
                Operation::Stage(vec![path.into()]),
                Operation::Unstage(vec![path.into()]),
            ] {
                assert_eq!(
                    operation.after_success(Some(&status)).refresh,
                    RefreshScope::STATUS
                );
            }
        }
        for operation in [
            Operation::Stage(vec!["普通.txt".into()]),
            Operation::Unstage(vec!["普通.txt".into()]),
        ] {
            assert_eq!(
                operation.after_success(Some(&status)).refresh,
                RefreshScope::FILES
            );
        }
        assert_eq!(
            Operation::StageAll.after_success(Some(&status)).refresh,
            RefreshScope::STATUS
        );
    }

    #[test]
    fn operation_plans_cover_each_write_and_limit_expensive_readbacks() {
        let commit = "a".repeat(40);
        let cases = [
            (Operation::Stage(vec!["file".into()]), RefreshScope::STATUS),
            (
                Operation::Unstage(vec!["file".into()]),
                RefreshScope::STATUS,
            ),
            (Operation::StageAll, RefreshScope::STATUS),
            (Operation::DiscardUnstaged, RefreshScope::STATUS),
            (Operation::Commit("message".into()), RefreshScope::BOTH),
            (Operation::Switch("topic".into()), RefreshScope::BOTH),
            (Operation::Branch("topic".into()), RefreshScope::BOTH),
            (
                Operation::CheckoutCommit(commit.clone()),
                RefreshScope::BOTH,
            ),
            (Operation::MergeCommit(commit.clone()), RefreshScope::BOTH),
            (
                Operation::CherryPick {
                    commit: commit.clone(),
                    mainline: None,
                },
                RefreshScope::BOTH,
            ),
            (
                Operation::BranchAt {
                    name: "topic".into(),
                    commit: commit.clone(),
                },
                RefreshScope::HISTORY,
            ),
            (
                Operation::TagAt {
                    name: "v1".into(),
                    commit: commit.clone(),
                },
                RefreshScope::HISTORY,
            ),
            (Operation::Fetch, RefreshScope::HISTORY),
            (Operation::Pull { autostash: false }, RefreshScope::BOTH),
            (Operation::Push, RefreshScope::HISTORY),
            (
                Operation::SetUpstream {
                    branch: "topic".into(),
                    upstream: "refs/remotes/origin/topic".into(),
                },
                RefreshScope::HISTORY,
            ),
            (
                Operation::PushNewUpstream {
                    branch: "topic".into(),
                    remote: "origin".into(),
                },
                RefreshScope::HISTORY,
            ),
        ];
        for (operation, refresh) in cases {
            let plan = operation.after_success(None);
            assert_eq!(plan.refresh, refresh, "{operation:?}");
            assert_eq!(
                matches!(plan.readback, Some(TargetedRead::Head(_))),
                refresh == RefreshScope::BOTH
            );
            if matches!(
                operation,
                Operation::BranchAt { .. } | Operation::TagAt { .. }
            ) {
                assert!(
                    matches!(plan.immediate, ImmediateChange::Reference(reference) if reference.target == commit)
                );
            }
        }
        let mut cached = Status {
            head: Some(commit),
            conflicts: BTreeMap::new(),
            files: (0..40)
                .map(|index| Change {
                    path: format!("file-{index}"),
                    old_path: None,
                    code: 'M',
                    area: Area::Unstaged,
                    left_gitlink: false,
                    right_gitlink: false,
                })
                .collect(),
        };
        assert!(
            Operation::DiscardUnstaged
                .after_success(Some(&cached))
                .readback
                .is_none()
        );
        cached.files.truncate(1);
        assert!(matches!(
            Operation::DiscardUnstaged.after_success(Some(&cached)).readback,
            Some(TargetedRead::Discard(paths)) if paths == BTreeSet::from(["file-0".into()])
        ));
        assert!(
            TargetedRead::Discard(BTreeSet::from(["file".into()]))
                .read(Path::new("absent-worktree-for-test"))
                .is_err()
        );
    }

    #[test]
    fn index_preview_handles_rapid_reversal_and_leaves_complex_paths_for_confirmation() {
        let row = |path: &str, area, code| Change {
            path: path.into(),
            old_path: None,
            code,
            area,
            left_gitlink: false,
            right_gitlink: false,
        };
        let mut rename = row("renamed.txt", Area::Staged, 'R');
        rename.old_path = Some("before.txt".into());
        let mut state = Status {
            head: None,
            conflicts: BTreeMap::new(),
            files: vec![
                row("edited.txt", Area::Unstaged, 'M'),
                row("added.txt", Area::Staged, 'A'),
                row("added.txt", Area::Unstaged, 'M'),
                row("new.txt", Area::Unstaged, '?'),
                rename.clone(),
                row("renamed.txt", Area::Unstaged, 'M'),
            ],
        };
        let stage = Operation::Stage(vec!["edited.txt".into()]);
        state.apply_index_operation(&stage, Area::Unstaged, &BTreeSet::new());
        assert!(state.files.contains(&row("edited.txt", Area::Staged, 'M')));
        assert!(
            !state
                .files
                .contains(&row("edited.txt", Area::Unstaged, 'M'))
        );

        let unstage = Operation::Unstage(vec!["edited.txt".into()]);
        state.apply_index_operation(&unstage, Area::Staged, &BTreeSet::new());
        assert!(
            state
                .files
                .contains(&row("edited.txt", Area::Unstaged, 'M'))
        );
        assert!(!state.files.contains(&row("edited.txt", Area::Staged, 'M')));

        let paths = state.index_paths_to_confirm(&Operation::StageAll);
        assert_eq!(
            paths,
            BTreeSet::from([
                "added.txt".into(),
                "before.txt".into(),
                "renamed.txt".into()
            ])
        );
        state.apply_index_operation(&Operation::StageAll, Area::Unstaged, &paths);
        assert!(state.files.contains(&rename));
        assert!(state.files.contains(&row("added.txt", Area::Unstaged, 'M')));
        assert!(state.files.contains(&row("new.txt", Area::Staged, 'A')));

        let unstage = Operation::Unstage(vec!["new.txt".into()]);
        state.apply_index_operation(&unstage, Area::Staged, &BTreeSet::new());
        assert!(state.files.contains(&row("new.txt", Area::Unstaged, '?')));
    }

    #[test]
    fn graph_reset_modes_move_the_branch_and_apply_only_the_requested_changes() -> Result<()> {
        for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
            let repo = tempfile::tempdir()?;
            let root = repo.path();
            log_fixture(root)?;
            let file = root.join("value");
            let stage = Operation::Stage(vec!["value".into()]);
            for value in ["target", "tip"] {
                std::fs::write(&file, value)?;
                stage.execute(root)?;
                Operation::Commit(value.into()).execute(root)?;
            }
            let target = trim(&run(root, &["rev-parse", "HEAD^"])?);
            let branch = symbolic_head(root)?;
            std::fs::write(&file, "index")?;
            stage.execute(root)?;
            std::fs::write(&file, "working")?;
            Operation::ResetCommit {
                commit: target.clone(),
                mode,
            }
            .execute(root)?;
            assert_eq!(trim(&run(root, &["rev-parse", "HEAD"])?), target);
            assert_eq!(symbolic_head(root)?, branch);
            assert_eq!(
                trim(&run(root, &["show", ":value"])?),
                if mode == ResetMode::Soft {
                    "index"
                } else {
                    "target"
                }
            );
            assert_eq!(
                std::fs::read_to_string(file)?,
                if mode == ResetMode::Hard {
                    "target"
                } else {
                    "working"
                }
            );
        }
        Ok(())
    }

    #[test]
    fn amend_can_keep_or_replace_the_message_and_checks_the_target() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        log_fixture(root)?;
        let commit = || -> Result<String> { Ok(trim(&run(root, &["rev-parse", "HEAD"])?)) };
        let file = root.join("value");
        let stage = Operation::Stage(vec!["value".into()]);
        std::fs::write(&file, "first")?;
        stage.execute(root)?;
        Operation::Commit("first".into()).execute(root)?;
        let parent = commit()?;
        std::fs::write(&file, "second")?;
        stage.execute(root)?;
        Operation::Commit("second\n\nbody".into()).execute(root)?;
        let previous = commit()?;
        std::fs::write(&file, "extra")?;
        stage.execute(root)?;
        let amend = Operation::Amend {
            head: previous.clone(),
            message: String::new(),
        };
        amend.execute(root)?;
        assert_ne!(previous, commit()?);
        assert!(amend.execute(root).is_err());
        assert_eq!(
            trim(&run(root, &["log", "-1", "--format=%B"])?),
            "second\n\nbody"
        );
        assert_eq!(trim(&run(root, &["show", "HEAD:value"])?), "extra");
        Operation::Amend {
            head: commit()?,
            message: "corrected".into(),
        }
        .execute(root)?;
        assert_eq!(
            trim(&run(root, &["log", "-1", "--format=%B"])?),
            "corrected"
        );
        assert_eq!(trim(&run(root, &["rev-parse", "HEAD^"])?), parent);
        Ok(())
    }

    #[test]
    fn index_preview_confirms_when_staging_cancels_a_partially_staged_change() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let name = "target with spaces.txt";
        let file = root.join(name);
        let stage = Operation::Stage(vec![name.into()]);
        std::fs::write(&file, "baseline\n")?;
        stage.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(&file, "staged change\n")?;
        stage.execute(root)?;
        std::fs::write(&file, "baseline\n")?;
        std::fs::write(root.join("unrelated.txt"), "untracked\n")?;

        let mut preview = status(root)?;
        let paths = preview.index_paths_to_confirm(&stage);
        assert_eq!(paths, BTreeSet::from([name.into()]));
        stage.execute(root)?;
        let confirmed = status_for_paths(root, &paths)?;
        assert!(confirmed.files.is_empty());
        preview.apply_index_operation(&stage, Area::Unstaged, &paths);
        preview.replace_index_paths(&paths, confirmed);
        assert_eq!(preview.files, status(root)?.files);
        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].path, "unrelated.txt");
        Ok(())
    }

    fn log_fixture(root: &Path) -> Result<()> {
        let git = |args: &[&str]| checked(output(root, args, false)?);
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "core.autocrlf", "false"])?;
        Ok(())
    }

    #[test]
    fn blame_distinguishes_index_worktree_and_history_across_renames() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        log_fixture(root)?;
        let git = |args: &[&str]| checked(output(root, args, false)?);
        let old = "旧 [1].txt";
        let path = "new file.txt";
        std::fs::write(root.join(old), "first\nsecond\nthird\n")?;
        assert!(
            blame(root, old, &Version::Worktree, None)?
                .commits
                .is_empty()
        );
        git(&["add", old])?;
        git(&["commit", "-m", "original"])?;
        let first = path_log_head(root)?.unwrap();
        git(&["mv", old, path])?;
        git(&["commit", "-m", "rename"])?;
        std::fs::write(root.join(path), "first\nchanged\nthird\n")?;
        git(&["commit", "-am", "change middle"])?;
        let second = path_log_head(root)?.unwrap();
        git(&["commit", "--allow-empty", "-m", "omitted from file history"])?;
        let omitted = path_log_head(root)?.unwrap();
        assert_eq!(blame_history(root, &omitted, path)?[0].commit.id, omitted);
        std::fs::write(root.join(path), "first\nstaged\nthird\n")?;
        git(&["add", path])?;
        std::fs::write(root.join(path), "first\nchanged\nlocal")?;
        let history = blame(root, path, &Version::Commit(second.clone()), None)?;
        let original = &history.commits[history.owners[0].unwrap()];
        assert_eq!(original.id, first);
        assert_eq!(original.path, old);
        let rows = blame_history(root, &original.id, &original.path)?;
        assert_eq!(rows[0].commit.id, first);
        assert_eq!(history.owners[0], history.owners[2]);
        assert_eq!(history.commits[history.owners[1].unwrap()].id, second);
        let staged = blame(root, path, &Version::Index, None)?;
        assert_eq!(staged.lines[1], "staged");
        assert_eq!(staged.owners[1], None);
        let disk = blame(root, path, &Version::Worktree, None)?;
        assert_eq!(disk.lines[2], "local");
        assert_eq!(disk.owners[2], None);
        assert_eq!(disk.commits[disk.owners[1].unwrap()].id, second);
        std::fs::write(root.join(path), b"a\0b")?;
        assert!(blame(root, path, &Version::Worktree, None).is_err());
        Ok(())
    }

    #[test]
    fn log_commit_actions_use_the_target_and_cherry_pick_selected_merge_parent() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().join("提交 菜单");
        std::fs::create_dir(&root)?;
        log_fixture(&root)?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let rev = |reference: &str| -> Result<String> {
            Ok(trim(&run(&root, &["rev-parse", reference])?))
        };
        git(&["commit", "--allow-empty", "-m", "base"])?;
        let base = rev("HEAD")?;
        git(&["switch", "-c", "topic"])?;
        std::fs::write(root.join("topic.txt"), "topic\n")?;
        Operation::StageAll.execute(&root)?;
        Operation::Commit("topic summary\n\ntopic body".into()).execute(&root)?;
        let topic = rev("HEAD")?;
        assert_eq!(
            commit_message(&root, &topic)?,
            "topic summary\n\ntopic body"
        );

        Operation::Switch("main".into()).execute(&root)?;
        std::fs::write(root.join("main.txt"), "main\n")?;
        Operation::StageAll.execute(&root)?;
        Operation::Commit("main change".into()).execute(&root)?;
        let main = rev("HEAD")?;
        Operation::BranchAt {
            name: "from-log".into(),
            commit: topic.clone(),
        }
        .execute(&root)?;
        git(&["config", "tag.gpgSign", "true"])?;
        Operation::TagAt {
            name: "from-log-tag".into(),
            commit: topic.clone(),
        }
        .execute(&root)?;
        assert_eq!(rev("refs/heads/from-log")?, topic);
        assert_eq!(rev("refs/tags/from-log-tag")?, topic);
        assert_eq!(rev("HEAD")?, main);

        Operation::CheckoutCommit(topic.clone()).execute(&root)?;
        assert_eq!(rev("HEAD")?, topic);
        assert!(run(&root, &["symbolic-ref", "--quiet", "HEAD"]).is_err());
        assert!(current_head(&root)?.reference.is_none());
        Operation::Switch("main".into()).execute(&root)?;
        let merge_operation = Operation::MergeCommit(topic.clone());
        let mut moved = TargetedRead::Head(HeadUpdate::IfMoved(None));
        moved.prepare(&root);
        merge_operation.execute(&root)?;
        let merge = rev("HEAD")?;
        assert_eq!(rev("HEAD^1")?, main);
        assert_eq!(rev("HEAD^2")?, topic);
        assert!(matches!(
            moved.read(&root)?,
            Some(ConfirmedChange::Head { head, .. }) if head.id == merge && head.parents == [main, topic.clone()]
        ));
        let mut unchanged = TargetedRead::Head(HeadUpdate::IfMoved(None));
        unchanged.prepare(&root);
        merge_operation.execute(&root)?;
        assert!(unchanged.read(&root)?.is_none());

        git(&["switch", "-c", "review-topic", &base])?;
        git(&["commit", "--allow-empty", "-m", "review anchor"])?;
        let review = rev("HEAD")?;
        Operation::CherryPick {
            commit: topic.clone(),
            mainline: None,
        }
        .execute(&root)?;
        assert_ne!(rev("HEAD")?, topic);
        assert_eq!(rev("HEAD^")?, review);
        assert_eq!(std::fs::read_to_string(root.join("topic.txt"))?, "topic\n");

        git(&["switch", "-c", "review-merge", &base])?;
        Operation::CherryPick {
            commit: merge,
            mainline: Some(2),
        }
        .execute(&root)?;
        assert_eq!(std::fs::read_to_string(root.join("main.txt"))?, "main\n");
        assert!(!root.join("topic.txt").exists());
        Ok(())
    }

    #[test]
    fn log_cherry_pick_retains_conflicts_for_git_recovery() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let git = |args: &[&str]| checked(output(root, args, false)?);
        let path = root.join("tracked.txt");
        for (content, message) in [("base", "base"), ("topic", "topic")] {
            std::fs::write(&path, format!("{content}\n"))?;
            Operation::StageAll.execute(root)?;
            Operation::Commit(message.into()).execute(root)?;
        }
        let topic = trim(&run(root, &["rev-parse", "HEAD"])?);
        git(&["switch", "-c", "review", "HEAD^"])?;
        std::fs::write(&path, "review\n")?;
        Operation::StageAll.execute(root)?;
        Operation::Commit("review".into()).execute(root)?;
        let review = trim(&run(root, &["rev-parse", "HEAD"])?);

        let error = Operation::CherryPick {
            commit: topic.clone(),
            mainline: None,
        }
        .execute(root)
        .unwrap_err();
        assert_eq!(error_kind(&error).0, "git_exit");
        let state = status(root)?;
        assert_eq!(state.head.as_deref(), Some(review.as_str()));
        assert!(state.files.iter().any(|file| file.code == 'U'));
        assert_eq!(trim(&run(root, &["rev-parse", "CHERRY_PICK_HEAD"])?), topic);
        let conflict = std::fs::read(&path)?;
        assert!(Operation::DiscardUnstaged.execute(root).is_err());
        assert!(
            Operation::DiscardFiles {
                tracked: vec!["tracked.txt".into()],
                untracked: vec![]
            }
            .execute(root)
            .is_err()
        );
        assert_eq!(std::fs::read(&path)?, conflict);
        git(&["cherry-pick", "--abort"])?;
        assert_eq!(std::fs::read_to_string(&path)?, "review\n");
        Ok(())
    }

    #[test]
    fn log_worktree_discard_restores_the_index_and_preserves_new_files() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let tracked = root.join("tracked file.txt");
        let new_file = root.join("新文件.txt");
        std::fs::write(&tracked, "baseline\n")?;
        Operation::StageAll.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(&tracked, "staged\n")?;
        Operation::StageAll.execute(root)?;
        std::fs::write(&tracked, "unstaged\n")?;
        std::fs::write(&new_file, "untracked\n")?;

        let mut cached = status(root)?;
        let readback = Operation::DiscardUnstaged
            .after_success(Some(&cached))
            .readback
            .unwrap();
        Operation::DiscardUnstaged.execute(root)?;
        let Some(ConfirmedChange::Discard {
            paths,
            status: confirmed,
        }) = readback.read(root)?
        else {
            panic!("expected confirmed restore paths");
        };
        cached.remove_restored_files(paths, &confirmed);
        assert_eq!(cached.files, status(root)?.files);
        assert_eq!(std::fs::read_to_string(&tracked)?, "staged\n");
        assert_eq!(std::fs::read_to_string(&new_file)?, "untracked\n");
        assert_eq!(run(root, &["show", ":tracked file.txt"])?, b"staged\n");
        assert_eq!(
            run(root, &["show", "HEAD:tracked file.txt"])?,
            b"baseline\n"
        );
        Operation::StageAll.execute(root)?;
        let state = status(root)?;
        assert_eq!(state.files.len(), 2);
        assert!(state.files.iter().all(|file| file.area == Area::Staged));

        std::fs::remove_file(&tracked)?;
        std::fs::create_dir(&tracked)?;
        let replacement = tracked.join("untracked.txt");
        std::fs::write(&replacement, "keep me\n")?;
        assert!(Operation::DiscardUnstaged.execute(root).is_err());
        assert_eq!(std::fs::read_to_string(&replacement)?, "keep me\n");
        Ok(())
    }

    #[test]
    fn discard_selected_files_restores_only_literal_paths_from_index() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let tracked = "选中 [1].txt";
        let deleted = "-deleted.txt";
        let other = "选中 1.txt";
        for name in [tracked, deleted, other] {
            std::fs::write(root.join(name), "baseline\n")?;
        }
        Operation::StageAll.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(root.join(tracked), "staged\n")?;
        Operation::Stage(vec![tracked.into()]).execute(root)?;
        for name in [tracked, other, "new.txt"] {
            std::fs::write(root.join(name), "leave or restore\n")?;
        }
        std::fs::remove_file(root.join(deleted))?;

        let mut cached = status(root)?;
        let operation = Operation::DiscardFiles {
            tracked: vec![tracked.into(), deleted.into()],
            untracked: vec![],
        };
        operation.execute(root)?;
        let readback = operation.after_success(Some(&cached)).readback.unwrap();
        let Some(ConfirmedChange::Discard {
            paths,
            status: confirmed,
        }) = readback.read(root)?
        else {
            panic!("expected confirmed restore paths");
        };
        assert_eq!(paths, BTreeSet::from([tracked.into(), deleted.into()]));
        cached.remove_restored_files(paths, &confirmed);
        assert_eq!(cached.files, status(root)?.files);
        assert_eq!(std::fs::read(root.join(tracked))?, b"staged\n");
        assert_eq!(std::fs::read(root.join(deleted))?, b"baseline\n");
        assert_eq!(std::fs::read(root.join(other))?, b"leave or restore\n");
        assert_eq!(std::fs::read(root.join("new.txt"))?, b"leave or restore\n");
        assert_eq!(run(root, &["show", &format!(":{tracked}")])?, b"staged\n");
        Ok(())
    }

    #[test]
    fn discard_selected_files_rejects_the_batch_before_writing_if_a_target_is_unsafe() -> Result<()>
    {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        for name in ["edited.txt", "occupied.txt", "clean.txt"] {
            std::fs::write(root.join(name), "baseline\n")?;
        }
        Operation::StageAll.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(root.join("edited.txt"), "keep this edit\n")?;
        std::fs::write(root.join("new.txt"), "keep this new file\n")?;
        std::fs::remove_file(root.join("occupied.txt"))?;
        std::fs::create_dir(root.join("occupied.txt"))?;
        let replacement = root.join("occupied.txt/nested.txt");
        std::fs::write(&replacement, "keep this folder\n")?;

        for rejected in ["clean.txt", "new.txt", "occupied.txt", "missing.txt"] {
            let operation = Operation::DiscardFiles {
                tracked: vec!["edited.txt".into(), rejected.into()],
                untracked: vec![],
            };
            assert!(operation.execute(root).is_err(), "accepted {rejected}");
            assert_eq!(std::fs::read(root.join("edited.txt"))?, b"keep this edit\n");
        }
        assert_eq!(std::fs::read(replacement)?, b"keep this folder\n");
        assert_eq!(
            std::fs::read(root.join("new.txt"))?,
            b"keep this new file\n"
        );
        Ok(())
    }

    #[test]
    fn discard_mixed_selection_moves_only_untracked_targets_and_removes_confirmed_rows()
    -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        let trash = tempfile::tempdir()?;
        log_fixture(root)?;
        std::fs::write(root.join("tracked.txt"), "baseline\n")?;
        Operation::StageAll.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(root.join("tracked.txt"), "edit\n")?;
        let selected = "新文件 [1].txt";
        let other = "新文件 1.txt";
        for name in [selected, other] {
            std::fs::write(root.join(name), "new file\n")?;
        }
        let mut cached = status(root)?;
        let tracked = vec!["tracked.txt".into()];
        let untracked = vec![selected.into()];
        discard_files(root, &tracked, &untracked, |paths| {
            assert_eq!(paths, [root.join(selected)]);
            std::fs::rename(&paths[0], trash.path().join(selected))?;
            Ok(())
        })?;
        let readback = Operation::DiscardFiles { tracked, untracked }
            .after_success(Some(&cached))
            .readback
            .unwrap();
        let Some(ConfirmedChange::Discard {
            paths,
            status: confirmed,
        }) = readback.read(root)?
        else {
            panic!("expected confirmed discard paths");
        };
        cached.remove_restored_files(paths, &confirmed);
        assert_eq!(cached.files, status(root)?.files);
        assert_eq!(std::fs::read(root.join("tracked.txt"))?, b"baseline\n");
        assert_eq!(std::fs::read(trash.path().join(selected))?, b"new file\n");
        assert_eq!(std::fs::read(root.join(other))?, b"new file\n");
        Ok(())
    }

    #[test]
    fn discard_never_moves_untracked_targets_that_were_staged_or_became_ignored() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        std::fs::write(root.join(".gitignore"), "new.txt\n")?;
        Operation::StageAll.execute(root)?;
        Operation::Commit("baseline".into()).execute(root)?;
        std::fs::write(root.join(".gitignore"), "")?;
        std::fs::write(root.join("new.txt"), "keep this new file\n")?;
        std::fs::write(root.join("staged.txt"), "keep this staged file\n")?;
        Operation::Stage(vec!["staged.txt".into()]).execute(root)?;

        let tracked = [".gitignore".into()];
        assert!(
            discard_files(root, &tracked, &["staged.txt".into()], |_| {
                panic!("must not trash staged files");
            })
            .is_err()
        );
        assert_eq!(std::fs::read(root.join(".gitignore"))?, b"");
        assert!(
            discard_files(root, &tracked, &["new.txt".into()], |_| {
                panic!("must not trash paths that became ignored during restore");
            })
            .is_err()
        );
        assert_eq!(
            std::fs::read(root.join("new.txt"))?,
            b"keep this new file\n"
        );
        assert_eq!(std::fs::read(root.join(".gitignore"))?, b"new.txt\n");
        Ok(())
    }

    #[test]
    fn discard_one_untracked_file_works_before_the_first_commit() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        let trash = tempfile::tempdir()?;
        log_fixture(root)?;
        std::fs::write(root.join("new.txt"), "move this\n")?;
        std::fs::write(root.join("keep.txt"), "keep this\n")?;
        discard_files(root, &[], &["new.txt".into()], |paths| {
            assert_eq!(paths, [root.join("new.txt")]);
            std::fs::rename(&paths[0], trash.path().join("new.txt"))?;
            Ok(())
        })?;
        assert_eq!(std::fs::read(trash.path().join("new.txt"))?, b"move this\n");
        assert_eq!(std::fs::read(root.join("keep.txt"))?, b"keep this\n");
        Ok(())
    }

    #[test]
    fn parses_nul_rename_paths_without_splitting_spaces() {
        let files = raw_changes(
            b":100644 100644 0123 0123 R100\0before name.xlsx\0after name.xlsx\0:100644 100644 0123 4567 M\0other.txt\0",
        )
        .unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].old_path.as_deref(), Some("before name.xlsx"));
        assert_eq!(files[0].path, "after name.xlsx");
    }

    #[test]
    fn deletion_preflights_every_path_and_excludes_directories_and_git_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir(root.join(".git"))?;
        std::fs::write(root.join(".git/config"), "test")?;
        std::fs::write(root.join("文件 one"), "keep")?;
        let selected = "文件 one".to_owned();
        assert_eq!(
            deletion_targets(root, std::slice::from_ref(&selected))?,
            [root.join(&selected)]
        );
        for invalid in [".git/config", ".git", "../escape", "missing"] {
            assert!(deletion_targets(root, &[selected.clone(), invalid.into()]).is_err());
            assert!(root.join(&selected).is_file());
        }
        Ok(())
    }

    #[test]
    fn permanent_deletion_removes_worktree_files_and_preserves_index() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let path = "子目录/staged file.txt";
        let untracked = "untracked.txt";
        std::fs::create_dir(root.join("子目录"))?;
        std::fs::write(root.join(path), "index contents\n")?;
        Operation::Stage(vec![path.into()]).execute(root)?;
        std::fs::write(root.join(path), "unstaged contents\n")?;
        std::fs::write(root.join(untracked), "untracked\n")?;
        Operation::DeleteFiles {
            paths: vec![path.into(), untracked.into()],
            mode: DeleteMode::Permanent,
        }
        .execute(root)?;
        assert!(!root.join(path).exists());
        assert!(!root.join(untracked).exists());
        assert_eq!(
            snapshot(root, &Version::Index, path, false)?,
            b"index contents\n"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the Windows Recycle Bin"]
    fn windows_recycle_removes_nested_files_from_worktree() -> Result<()> {
        let sandbox = tempfile::Builder::new()
            .prefix("refdesk-recycle-")
            .tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let path = "子目录/refdesk recycle probe.txt";
        std::fs::create_dir(root.join("子目录"))?;
        std::fs::write(root.join(path), "Refdesk recycle test")?;
        Operation::DeleteFiles {
            paths: vec![path.into()],
            mode: DeleteMode::Trash,
        }
        .execute(root)?;
        assert!(!root.join(path).exists());
        Ok(())
    }

    #[test]
    fn resolve_uses_git_stages_recovers_markers_and_accepts_a_deleted_side() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let git = |args: &[&str]| checked(output(root, args, false)?);
        let paths = [" ours.txt", "theirs, é.txt", "base.txt", "deleted.txt"];
        let write = |content: &str| -> Result<()> {
            for path in paths {
                std::fs::write(root.join(path), content)?;
            }
            Ok(())
        };
        write("base\n")?;
        git(&["add", "."])?;
        git(&["commit", "-m", "base"])?;
        git(&["switch", "-c", "topic"])?;
        write("theirs\n")?;
        std::fs::remove_file(root.join(paths[3]))?;
        git(&["commit", "-am", "topic"])?;
        git(&["switch", "-c", "review", "HEAD^"])?;
        write("ours\n")?;
        git(&["commit", "-am", "review"])?;
        assert!(git(&["merge", "topic"]).is_err());
        let stages = status(root)?.conflicts;
        let resolve = |path: &str, choice| {
            Operation::ResolveConflict {
                path: path.into(),
                stages: stages[path].clone(),
                choice,
            }
            .execute(root)
        };
        std::fs::write(root.join(paths[0]), "edited\n")?;
        resolve(paths[0], ConflictChoice::Recreate)?;
        assert!(std::fs::read_to_string(root.join(paths[0]))?.starts_with("<<<<<<< "));
        assert_eq!(status(root)?.conflicts, stages);
        for (path, choice, expected) in [
            (paths[0], ConflictChoice::Ours, b"ours\n".as_slice()),
            (paths[1], ConflictChoice::Theirs, b"theirs\n".as_slice()),
            (paths[2], ConflictChoice::Base, b"base\n".as_slice()),
        ] {
            resolve(path, choice)?;
            assert_eq!(std::fs::read(root.join(path))?, expected);
            assert_eq!(snapshot(root, &Version::Index, path, false)?, expected);
            assert!(resolve(path, choice).is_err());
        }
        resolve(paths[3], ConflictChoice::Theirs)?;
        assert!(!root.join(paths[3]).exists());
        assert!(status(root)?.conflicts.is_empty());
        assert!(snapshot(root, &Version::Index, paths[3], false).is_err());
        Ok(())
    }

    #[test]
    fn removed_modify_delete_conflict_compares_existing_stage_and_stages_only_the_deletion()
    -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        log_fixture(root)?;
        let git = |args: &[&str]| checked(output(root, args, false)?);
        let path = "tools/wg_200005.json";
        let file = root.join(path);
        std::fs::create_dir(root.join("tools"))?;
        std::fs::write(&file, "{}\n")?;
        git(&["add", "."])?;
        git(&["commit", "-m", "base"])?;
        git(&["switch", "-c", "topic"])?;
        std::fs::write(&file, "{\"edited\":true}\n")?;
        git(&["commit", "-am", "edit"])?;
        git(&["switch", "main"])?;
        git(&["rm", "--", path])?;
        git(&["commit", "-m", "delete"])?;
        assert!(git(&["merge", "topic"]).is_err());
        assert!(file.is_file());
        Operation::DeleteFiles {
            paths: vec![path.into()],
            mode: DeleteMode::Permanent,
        }
        .execute(root)?;
        let state = status(root)?;
        let stages = &state.conflicts[path];
        assert!(stages.worktree_missing());
        assert!(stages.deletes(ConflictChoice::Ours));
        let change = state.files.iter().find(|file| file.path == path).unwrap();
        let pair = compare_status(change, None, Some(&state));
        assert!(matches!(pair.left, Version::ConflictIndex { stage: 3, .. }));
        assert!(matches!(pair.base, Version::ConflictIndex { stage: 1, .. }));
        assert_eq!(pair.right, Version::Empty);
        assert_eq!(
            diff_snapshot(root, &pair.left, path, false)?,
            b"{\"edited\":true}\n"
        );
        let operation = Operation::ResolveConflict {
            path: path.into(),
            stages: stages.clone(),
            choice: ConflictChoice::StageDeletion,
        };
        std::fs::write(&file, "restored")?;
        assert!(operation.execute(root).is_err());
        assert_eq!(std::fs::read(&file)?, b"restored");
        assert_eq!(status(root)?.conflict_count(), 1);
        std::fs::remove_file(&file)?;
        operation.execute(root)?;
        assert!(run(root, &["ls-files", "--stage", "--", path])?.is_empty());
        assert!(!file.exists());
        assert_eq!(status(root)?.conflict_count(), 0);
        Ok(())
    }

    #[test]
    fn rejects_paths_outside_the_worktree() {
        assert!(safe_relative("../outside").is_err());
        assert!(safe_relative("Assets/config.xlsx").is_ok());
    }

    #[test]
    fn batch_index_operations_preserve_literal_long_path_lists() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let worktree = sandbox.path();
        checked(output(worktree, &["init", "--initial-branch=main"], false)?)?;
        let first = "中文 [1].txt";
        let sibling = "中文 1.txt";
        for path in [first, sibling] {
            std::fs::write(worktree.join(path), b"content\n")?;
        }
        let missing = Operation::Stage(vec![first.into(), "已消失.txt".into()]);
        let error = missing.execute(worktree).unwrap_err();
        assert_eq!(error_kind(&error), ("git_exit", Some(128)));
        assert!(run(worktree, &["ls-files", "-z"])?.is_empty());

        let mut paths = vec![first.to_owned()];
        let dir = "sub".repeat(10);
        std::fs::create_dir(worktree.join(&dir))?;
        for row in 0..235 {
            let path = format!("{dir}/{row:03} {}.txt", "a".repeat(112));
            std::fs::write(worktree.join(&path), b"content\n")?;
            paths.push(path);
        }
        assert!(paths.iter().map(|path| path.len() + 1).sum::<usize>() > 32_767);
        Operation::Stage(paths.clone()).execute(worktree)?;
        let files = run(worktree, &["ls-files", "-z"])?;
        let staged: BTreeSet<_> = std::str::from_utf8(&files)?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect();
        assert_eq!(staged, paths.iter().cloned().collect());
        assert!(!staged.contains(sibling));

        Operation::Stage(vec![sibling.into()]).execute(worktree)?;
        let unstage = Operation::Unstage(paths.clone());
        unstage.execute(worktree)?;
        assert_eq!(
            run(worktree, &["ls-files", "-z"])?,
            format!("{sibling}\0").as_bytes()
        );
        assert_eq!(std::fs::read(worktree.join(first))?, b"content\n");

        checked(output(
            worktree,
            &["config", "user.name", "Refdesk test"],
            false,
        )?)?;
        checked(output(
            worktree,
            &["config", "user.email", "test@example.invalid"],
            false,
        )?)?;
        Operation::Commit("baseline".into()).execute(worktree)?;
        let head = run(worktree, &["rev-parse", "HEAD"])?;
        std::fs::write(worktree.join(sibling), b"still staged\n")?;
        let all_paths = paths.into_iter().chain([sibling.into()]).collect();
        Operation::Stage(all_paths).execute(worktree)?;
        unstage.execute(worktree)?;
        assert_eq!(
            run(worktree, &["ls-files", "-z"])?,
            format!("{sibling}\0").as_bytes()
        );
        assert_eq!(
            run(worktree, &["diff", "--cached", "--name-only", "-z"])?,
            format!("{sibling}\0").as_bytes()
        );
        assert_eq!(run(worktree, &["rev-parse", "HEAD"])?, head);
        assert_eq!(std::fs::read(worktree.join(first))?, b"content\n");
        Ok(())
    }

    #[test]
    fn unstage_confirms_missing_paths_and_keeps_index_hooks() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let worktree = sandbox.path();
        let git = |args: &[&str]| checked(output(worktree, args, false)?);
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        let path = "file [1].txt";
        let sibling = "file 1.txt";
        for file in [path, sibling] {
            std::fs::write(worktree.join(file), b"base\n")?;
        }
        git(&["add", "--", path, sibling])?;
        git(&["commit", "-m", "baseline"])?;
        let head = run(worktree, &["rev-parse", "HEAD"])?;
        for file in [path, sibling] {
            std::fs::write(worktree.join(file), b"edited\n")?;
        }
        git(&["add", "--", path, sibling])?;
        let hooks = worktree.join(".git").join("hooks");
        std::fs::create_dir_all(&hooks)?;
        std::fs::write(hooks.join("post-checkout"), b"#!/bin/sh\nexit 7\n")?;
        std::fs::write(
            hooks.join("post-index-change"),
            b"#!/bin/sh\necho index >> .git/refdesk-index-hook\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for hook in ["post-checkout", "post-index-change"] {
                std::fs::set_permissions(hooks.join(hook), std::fs::Permissions::from_mode(0o755))?;
            }
        }
        let operation = Operation::Unstage(vec![path.into()]);
        let previous = run(worktree, &["diff", "--cached", "--name-only", "-z"])?;
        let lock = worktree.join(".git/index.lock");
        std::fs::write(&lock, b"occupied")?;
        assert!(operation.execute(worktree).is_err());
        std::fs::remove_file(lock)?;
        assert_eq!(
            run(worktree, &["diff", "--cached", "--name-only", "-z"])?,
            previous
        );
        operation.execute(worktree)?;
        assert!(worktree.join(".git/refdesk-index-hook").is_file());
        assert_eq!(run(worktree, &["rev-parse", "HEAD"])?, head);
        assert_eq!(std::fs::read(worktree.join(path))?, b"edited\n");
        assert_eq!(
            run(worktree, &["diff", "--cached", "--name-only"])?,
            b"file 1.txt\n"
        );

        let missing = "missing.txt";
        let operation = Operation::Unstage(vec![missing.into()]);
        let plan = operation.after_success(Some(&status(worktree)?));
        let Some(readback) = plan.readback else {
            anyhow::bail!("unstage must confirm a missing path");
        };
        assert!(matches!(
            plan.immediate,
            ImmediateChange::Index { unconfirmed, .. } if unconfirmed.contains(missing)
        ));
        operation.execute(worktree)?;
        assert!(matches!(
            readback.read(worktree)?,
            Some(ConfirmedChange::Index { paths, status, .. })
                if paths.contains(missing) && status.files.is_empty()
        ));
        assert!(Operation::Unstage(vec![]).execute(worktree).is_err());
        Ok(())
    }

    #[test]
    fn index_operations_use_the_worktree_root_and_both_rename_paths() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let worktree = sandbox.path().join("中文 worktree");
        let nested = worktree.join("nested");
        std::fs::create_dir_all(&nested)?;
        let git = |args: &[&str]| checked(output(&worktree, args, false)?);
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "commit.gpgSign", "false"])?;
        git(&["config", "core.hooksPath", "disabled-hooks"])?;
        git(&["config", "core.autocrlf", "false"])?;
        git(&["config", "status.renames", "true"])?;

        let name = "同名 文件.txt";
        let stage = Operation::Stage(vec![name.into()]);
        std::fs::write(worktree.join(name), "original\n")?;
        stage.execute(&worktree)?;
        std::fs::write(worktree.join(name), "edited after staging\n")?;
        let initial = status(&worktree)?;
        assert!(initial.head.is_none());
        initial.files[0]
            .index_operation()
            .unwrap()
            .execute(&worktree)?;
        assert_eq!(status(&worktree)?.files[0].code, '?');
        assert_eq!(
            std::fs::read(worktree.join(name))?,
            b"edited after staging\n"
        );

        std::fs::write(nested.join(name), "different original\n")?;
        git(&["add", "--", "."])?;
        Operation::Commit("baseline".into()).execute(&worktree)?;
        std::fs::write(worktree.join(name), "root edit\n")?;
        std::fs::write(nested.join(name), "nested edit\n")?;
        assert!(stage.execute(&nested).is_err());
        assert!(run(&worktree, &["diff", "--cached", "--name-only"])?.is_empty());
        assert_eq!(root(&nested)?.canonicalize()?, worktree.canonicalize()?);
        stage.execute(&root(&nested)?)?;
        let state = status(&worktree)?;
        let staged = state
            .files
            .iter()
            .find(|file| file.area == Area::Staged)
            .unwrap();
        assert_eq!(staged.path, name);
        let pair = compare(staged, None, state.head.as_deref());
        assert_eq!(
            snapshot(&worktree, &pair.left, name, false)?,
            b"edited after staging\n"
        );
        assert_eq!(
            snapshot(&worktree, &pair.right, name, false)?,
            b"root edit\n"
        );
        Operation::Commit("changed head".into()).execute(&worktree)?;
        assert_eq!(
            snapshot(&worktree, &pair.left, name, false)?,
            b"edited after staging\n"
        );

        let renamed = "新 文件.txt";
        git(&["mv", "--", name, renamed])?;
        let state = status(&worktree)?;
        let change = state.files.iter().find(|file| file.code == 'R').unwrap();
        assert_eq!(change.old_path.as_deref(), Some(name));
        assert_eq!(change.path, renamed);
        change.index_operation().unwrap().execute(&worktree)?;
        assert!(run(&worktree, &["diff", "--cached", "--name-only"])?.is_empty());
        assert_eq!(std::fs::read(worktree.join(renamed))?, b"root edit\n");
        assert!(!worktree.join(name).exists());
        Ok(())
    }

    #[test]
    fn discovers_gitlinks_and_checks_for_a_local_submodule_worktree() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let parent = sandbox.path().join("parent");
        let source = sandbox.path().join("source");
        let git = |root: &Path, args: &[&str]| checked(output(root, args, false)?);
        for repo in [&parent, &source] {
            std::fs::create_dir(repo)?;
            git(repo, &["init", "--initial-branch=main"])?;
            git(repo, &["config", "user.name", "Refdesk test"])?;
            git(repo, &["config", "user.email", "test@example.invalid"])?;
            git(repo, &["config", "commit.gpgSign", "false"])?;
            git(repo, &["config", "core.hooksPath", "disabled-hooks"])?;
        }
        let local = "deps/共用 库";
        git(&source, &["commit", "--allow-empty", "-m", "child"])?;
        let oid = trim(&run(&source, &["rev-parse", "HEAD"])?);
        git(
            &parent,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "--",
                source.to_str().unwrap(),
                local,
            ],
        )?;
        git(
            &parent,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                "160000",
                &oid,
                "unpopulated",
            ],
        )?;
        git(
            &parent,
            &[
                "config",
                "--file",
                ".gitmodules",
                "submodule.fake.path",
                "fake",
            ],
        )?;
        std::fs::create_dir(parent.join("fake"))?;
        git(&parent.join("fake"), &["init"])?;
        assert_eq!(
            submodules(&parent)?
                .into_iter()
                .map(|module| (module.path, module.available))
                .collect::<Vec<_>>(),
            vec![
                (parent.join(local), true),
                (parent.join("unpopulated"), false)
            ],
        );

        let state = status(&parent)?;
        let added = state.files.iter().find(|file| file.path == local).unwrap();
        let pair = compare(added, None, state.head.as_deref());
        assert!(matches!(pair.left, Version::Empty));
        assert_eq!(
            diff_snapshot(&parent, &pair.right, local, pair.right_gitlink)?,
            format!("Subproject commit {oid}\n").as_bytes()
        );
        git(&parent, &["commit", "-m", "parent"])?;
        let parent_history = history(&parent, &HistoryScope::Head, PAGE)?;
        let commit_details = details(&parent, &parent_history.commits[0], None)?;
        let added = commit_details
            .files
            .iter()
            .find(|file| file.path == local)
            .unwrap();
        let pair = compare(added, Some(&commit_details), None);
        assert_eq!(
            diff_snapshot(&parent, &pair.right, local, pair.right_gitlink)?,
            format!("Subproject commit {oid}\n").as_bytes()
        );

        let child = parent.join(local);
        git(
            &child,
            &[
                "-c",
                "user.name=Refdesk test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=disabled-hooks",
                "commit",
                "--allow-empty",
                "-m",
                "new child tip",
            ],
        )?;
        let tip = trim(&run(&child, &["rev-parse", "HEAD"])?);
        let state = status(&parent)?;
        let moved = state.files.iter().find(|file| file.path == local).unwrap();
        assert_eq!(moved.area, Area::Unstaged);
        assert!(
            Operation::DiscardFiles {
                tracked: vec![local.into()],
                untracked: vec![]
            }
            .execute(&parent)
            .is_err()
        );
        let pair = compare(moved, None, state.head.as_deref());
        assert_eq!(
            diff_snapshot(&parent, &pair.left, local, pair.left_gitlink)?,
            format!("Subproject commit {oid}\n").as_bytes()
        );
        assert_eq!(
            diff_snapshot(&parent, &pair.right, local, pair.right_gitlink)?,
            format!("Subproject commit {tip}\n").as_bytes()
        );

        let ignore_key = format!("submodule.{local}.ignore");
        git(
            &parent,
            &["config", "--file", ".gitmodules", &ignore_key, "all"],
        )?;
        let state = status(&parent)?;
        assert!(state.files.iter().all(|file| file.path != local));
        assert!(state.files.iter().any(|file| file.path == ".gitmodules"));

        git(&parent, &["config", "--local", &ignore_key, "dirty"])?;
        let state = status(&parent)?;
        assert!(state.files.iter().any(|file| {
            file.path == local && file.area == Area::Unstaged && file.is_gitlink()
        }));
        git(&parent, &["config", "--local", "--unset", &ignore_key])?;

        git(&parent, &["add", "--force", "--", local])?;
        let state = status(&parent)?;
        let staged: Vec<_> = state
            .files
            .iter()
            .filter(|file| file.path == local)
            .collect();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].area, Area::Staged);
        assert!(staged[0].is_gitlink());

        git(&parent, &["update-index", "--force-remove", "--", local])?;
        let state = status(&parent)?;
        let removed = state
            .files
            .iter()
            .find(|file| file.path == local && file.area == Area::Staged)
            .unwrap();
        let pair = compare(removed, None, state.head.as_deref());
        assert_eq!(
            diff_snapshot(&parent, &pair.left, local, pair.left_gitlink)?,
            format!("Subproject commit {oid}\n").as_bytes()
        );
        assert!(matches!(pair.right, Version::Empty));
        assert_eq!(submodules(&parent)?.len(), 2);
        git(&parent, &["commit", "-m", "remove link"])?;
        let modules = submodules(&parent)?;
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].path, parent.join("unpopulated"));
        assert!(!modules[0].available);
        Ok(())
    }

    #[test]
    fn git_uses_configured_upstreams_for_counts_and_history() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        let git = |args: &[&str]| checked(output(root, args, false)?);
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "commit.gpgSign", "false"])?;
        git(&["config", "core.hooksPath", "disabled-hooks"])?;
        git(&["commit", "--allow-empty", "-m", "base"])?;
        git(&["branch", "behind"])?;
        git(&["branch", "review"])?;
        git(&["branch", "gone"])?;
        git(&["commit", "--allow-empty", "-m", "second"])?;
        git(&["commit", "--allow-empty", "-m", "third"])?;
        let main = trim(&git(&["rev-parse", "main"])?);
        git(&["branch", "synced"])?;
        git(&["switch", "review"])?;
        git(&["commit", "--allow-empty", "-m", "side"])?;
        git(&["remote", "add", "origin", "local-test-remote"])?;
        git(&["update-ref", "refs/remotes/origin/main", &main])?;
        git(&["update-ref", "refs/remotes/origin/behind", &main])?;
        git(&["update-ref", "refs/remotes/origin/synced", &main])?;
        git(&["update-ref", "refs/remotes/origin/old", &main])?;
        git(&["update-ref", "refs/remotes/origin/baseline", "main~2"])?;
        for (local, upstream) in [
            ("main", "origin/baseline"),
            ("behind", "origin/behind"),
            ("review", "origin/main"),
            ("synced", "origin/synced"),
            ("gone", "origin/old"),
        ] {
            git(&["branch", "--set-upstream-to", upstream, local])?;
        }
        git(&["update-ref", "-d", "refs/remotes/origin/old"])?;
        let snapshot = history(root, &HistoryScope::Head, PAGE)?;
        for (name, upstream, state) in [
            (
                "main",
                "origin/baseline",
                TrackingState::Counts {
                    ahead: 2,
                    behind: 0,
                },
            ),
            (
                "behind",
                "origin/behind",
                TrackingState::Counts {
                    ahead: 0,
                    behind: 2,
                },
            ),
            (
                "review",
                "origin/main",
                TrackingState::Counts {
                    ahead: 1,
                    behind: 2,
                },
            ),
            (
                "synced",
                "origin/synced",
                TrackingState::Counts {
                    ahead: 0,
                    behind: 0,
                },
            ),
            ("gone", "origin/old", TrackingState::Gone),
        ] {
            let reference = snapshot
                .info
                .refs
                .iter()
                .find(|reference| reference.name == format!("refs/heads/{name}"))
                .unwrap();
            let tracking = reference.upstream.as_ref().unwrap();
            assert_eq!(tracking.label(), upstream);
            assert_eq!(tracking.state, state);
        }

        let select = |names: &[&str]| {
            HistoryScope::Selected(names.iter().map(|name| (*name).to_owned()).collect())
        };
        let assert_history = |scope: HistoryScope, expected: &[&str]| -> Result<()> {
            let log = history(root, &scope, PAGE)?;
            let subjects: BTreeSet<_> = log
                .commits
                .iter()
                .map(|commit| commit.subject.as_str())
                .collect();
            assert_eq!(subjects, expected.iter().copied().collect(), "{scope:?}");
            assert_eq!(log.commits.len(), expected.len(), "{scope:?}");
            Ok(())
        };
        let diverged = ["base", "second", "third", "side"];
        assert_history(select(&["refs/heads/review"]), &diverged)?;
        assert_history(
            select(&["refs/heads/review", "refs/remotes/origin/main"]),
            &diverged,
        )?;
        assert_history(HistoryScope::Head, &diverged)?;
        assert_history(select(&["HEAD"]), &diverged)?;
        for name in [
            "refs/heads/behind",
            "refs/heads/synced",
            "refs/remotes/origin/main",
        ] {
            assert_history(select(&[name]), &["base", "second", "third"])?;
        }
        assert_history(select(&["refs/heads/gone"]), &["base"])?;
        git(&["switch", "--detach", "review"])?;
        assert_history(HistoryScope::Head, &["base", "side"])?;
        Ok(())
    }

    fn tracking_fixture(sandbox: &Path) -> Result<std::path::PathBuf> {
        let root = sandbox.join("本地 workspace");
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        std::fs::create_dir(&root)?;
        checked(output(
            sandbox,
            &["init", "--bare", "--initial-branch=main", "bare remote.git"],
            false,
        )?)?;
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["remote", "add", "origin", "../bare remote.git"])?;
        git(&["commit", "--allow-empty", "-m", "base"])?;
        git(&["push", "origin", "main"])?;
        Ok(root)
    }

    #[test]
    fn checkout_remote_creates_nested_tracking_branch_without_overwriting() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        git(&["push", "origin", "main:refs/heads/topic/远程"])?;
        git(&["commit", "--allow-empty", "-m", "local change"])?;
        let remote = "refs/remotes/origin/topic/远程";
        let checkout = |name: &str| {
            Operation::CheckoutRemote {
                branch: name.into(),
                remote: remote.into(),
            }
            .execute(&root)
        };
        assert!(checkout("main").is_err());
        assert_eq!(git(&["symbolic-ref", "HEAD"])?, b"refs/heads/main\n");
        checkout("topic/远程")?;
        assert_eq!(git(&["rev-parse", "HEAD"])?, git(&["rev-parse", remote])?);
        assert_eq!(
            symbolic_head(&root)?.as_deref(),
            Some("refs/heads/topic/远程")
        );
        assert_eq!(
            branch_upstream(&root, "refs/heads/topic/远程")?.as_deref(),
            Some(remote)
        );
        Ok(())
    }

    #[test]
    fn tracking_sets_and_changes_the_selected_local_branch() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let local = "refs/heads/feature/本地";
        let main = "refs/remotes/origin/main";
        let review = "refs/remotes/origin/review";
        git(&["branch", "feature/本地"])?;
        git(&["push", "origin", "main:refs/heads/review"])?;
        git(&["symbolic-ref", "refs/remotes/origin/HEAD", main])?;
        let options = tracking_options(&root, Some(local))?.unwrap();
        assert_eq!(options.branch, "feature/本地");
        assert_eq!(options.remote_branches, [main, review]);
        assert_eq!(options.upstream, None);

        let set = |upstream: &str| {
            Operation::SetUpstream {
                branch: options.branch.clone(),
                upstream: upstream.into(),
            }
            .execute(&root)
        };
        set(main)?;
        assert_eq!(branch_upstream(&root, local)?.as_deref(), Some(main));
        set(review)?;
        assert!(set("refs/remotes/origin/missing").is_err());
        assert_eq!(branch_upstream(&root, local)?.as_deref(), Some(review));
        assert_eq!(git(&["symbolic-ref", "HEAD"])?, b"refs/heads/main\n");
        assert_eq!(branch_upstream(&root, "refs/heads/main")?, None);

        git(&["update-ref", "-d", review])?;
        git(&["switch", "feature/本地"])?;
        assert!(tracking_options(&root, None)?.is_none());
        git(&["switch", "main"])?;
        git(&["remote", "remove", "origin"])?;
        let options = tracking_options(&root, None)?.unwrap();
        assert!(options.remote_branches.is_empty());
        assert!(options.remotes.is_empty());
        Ok(())
    }

    #[test]
    fn tracking_push_publishes_the_confirmed_branch_and_tags_to_the_chosen_remote() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let branch = "feature/新分支";
        let reference = format!("refs/heads/{branch}");
        git(&["branch", branch])?;
        git(&["tag", "lightweight"])?;
        git(&["commit", "--allow-empty", "-m", "advance main"])?;
        git(&["push", "origin", &format!("refs/heads/main:{reference}")])?;
        let original = sandbox.path().join("bare remote.git");
        let remote_head = |remote: &Path| run(remote, &["rev-parse", "--verify", &reference]);
        let before = remote_head(&original)?;
        let chosen = sandbox.path().join("chosen remote.git");
        std::fs::create_dir(&chosen)?;
        checked(output(&chosen, &["init", "--bare"], false)?)?;
        git(&["remote", "add", "chosen", "../chosen remote.git"])?;
        git(&["config", "push.autoSetupRemote", "true"])?;
        let push = |remote: &str| {
            Operation::PushNewUpstream {
                branch: branch.into(),
                remote: remote.into(),
            }
            .execute(&root)
        };

        assert!(push("chosen").is_err());
        assert!(remote_head(&chosen).is_err());
        git(&["switch", branch])?;
        let options = tracking_options(&root, None)?.unwrap();
        assert_eq!(options.branch, branch);
        assert_eq!(options.remotes, ["chosen", "origin"]);
        assert!(push("../chosen remote.git").is_err());
        assert!(remote_head(&chosen).is_err());
        assert!(push("origin").is_err());
        assert_eq!(branch_upstream(&root, &reference)?, None);
        assert_eq!(remote_head(&original)?, before);
        let tag = "refs/tags/lightweight";
        assert!(run(&original, &["rev-parse", "--verify", tag]).is_err());
        assert!(run(&chosen, &["rev-parse", "--verify", tag]).is_err());

        push("chosen")?;
        let upstream = format!("refs/remotes/chosen/{branch}");
        assert_eq!(
            branch_upstream(&root, &reference)?.as_deref(),
            Some(upstream.as_str())
        );
        assert_eq!(remote_head(&chosen)?, git(&["rev-parse", "HEAD"])?);
        assert_eq!(
            run(&chosen, &["rev-parse", "--verify", tag])?,
            git(&["rev-parse", tag])?
        );
        assert!(run(&chosen, &["rev-parse", "--verify", "refs/heads/main"]).is_err());
        assert_eq!(remote_head(&original)?, before);
        assert!(run(&original, &["rev-parse", "--verify", tag]).is_err());
        assert!(tracking_options(&root, None)?.is_none());
        assert!(push("origin").is_err());
        Ok(())
    }

    #[test]
    fn ordinary_push_preserves_the_configured_destination_and_publishes_all_tags() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let origin = sandbox.path().join("bare remote.git");
        let release = sandbox.path().join("release remote.git");
        checked(output(
            sandbox.path(),
            &["init", "--bare", "release remote.git"],
            false,
        )?)?;
        git(&["branch", "--set-upstream-to=origin/main"])?;
        git(&["remote", "add", "release", "../release remote.git"])?;
        git(&["config", "branch.main.pushRemote", "release"])?;
        git(&[
            "config",
            "remote.release.push",
            "refs/heads/main:refs/heads/published",
        ])?;
        git(&["switch", "-c", "tagged-only"])?;
        git(&["commit", "--allow-empty", "-m", "tagged-only"])?;
        git(&["tag", "lightweight"])?;
        git(&["tag", "-a", "annotated", "-m", "release tag"])?;
        git(&["switch", "main"])?;
        git(&["commit", "--allow-empty", "-m", "published"])?;

        Operation::Push.execute(&root)?;

        for (destination, source) in [
            ("refs/heads/published", "HEAD"),
            ("refs/tags/lightweight", "refs/tags/lightweight"),
            ("refs/tags/annotated", "refs/tags/annotated"),
        ] {
            assert_eq!(
                run(&release, &["rev-parse", "--verify", destination])?,
                git(&["rev-parse", source])?,
                "{destination}"
            );
            assert!(run(&origin, &["rev-parse", "--verify", destination]).is_err());
        }
        assert!(run(&release, &["rev-parse", "--verify", "refs/heads/main"]).is_err());
        Ok(())
    }

    #[test]
    fn push_reports_tag_rejection_after_updating_the_branch() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let remote = sandbox.path().join("bare remote.git");
        let tag = "refs/tags/release";
        git(&["branch", "--set-upstream-to=origin/main"])?;
        git(&["tag", "release"])?;
        git(&["push", "origin", tag])?;
        let remote_tag = run(&remote, &["rev-parse", tag])?;
        git(&["commit", "--allow-empty", "-m", "next release"])?;
        git(&["tag", "-f", "release"])?;

        let error = Operation::Push.execute(&root).unwrap_err();

        assert!(format!("{error:#}").contains("分支推送已完成，标签推送失败"));
        assert_eq!(
            run(&remote, &["rev-parse", "refs/heads/main"])?,
            git(&["rev-parse", "HEAD"])?
        );
        assert_eq!(run(&remote, &["rev-parse", tag])?, remote_tag);
        assert_eq!(
            Operation::Push.refresh_after_failure(),
            RefreshScope::HISTORY
        );
        Ok(())
    }

    #[test]
    fn catalog_and_log_use_literal_paths_and_the_selected_revision() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = tracking_fixture(sandbox.path())?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        let dir = "文件 [1]";
        std::fs::create_dir(root.join(dir))?;
        let path = format!("{dir}/notes.txt");
        std::fs::write(root.join(&path), "old")?;
        std::fs::write(root.join(".gitignore"), "cache/\n")?;
        git(&["add", "--", "."])?;
        git(&["commit", "-m", "add notes"])?;
        let base = trim(&git(&["rev-parse", "HEAD"])?);
        git(&["commit", "--allow-empty", "-m", "between path changes"])?;
        let true_parent = trim(&git(&["rev-parse", "HEAD"])?);
        let renamed = format!("{dir}/renamed.txt");
        git(&["mv", "--", &path, &renamed])?;
        git(&["commit", "-m", "rename notes"])?;
        git(&["commit", "--allow-empty", "-m", "unrelated"])?;
        let head = trim(&git(&["rev-parse", "HEAD"])?);
        std::fs::create_dir(root.join("cache"))?;
        std::fs::write(root.join("cache/ignored.tmp"), "ignored")?;
        std::fs::write(root.join("new.txt"), "new")?;
        std::fs::create_dir_all(root.join("cache/keep [1]"))?;
        std::fs::write(root.join("cache/keep [1]/child.tmp"), "keep")?;
        std::fs::write(root.join(dir).join(".gitignore"), "*.tmp\n!public.tmp\n")?;
        std::fs::write(root.join(dir).join("secret.tmp"), "nested")?;
        std::fs::write(root.join(dir).join("public.tmp"), "visible")?;
        let allow = IgnoredScope::Paths(exception_paths(
            ["cache/keep [1]/", "文件 [1]/secret.tmp"].into_iter(),
        )?);
        let scoped = browse_files(&root, None, &allow)?;
        let allowed: std::collections::BTreeSet<_> = scoped
            .iter()
            .filter(|f| f.code == '!')
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(
            allowed,
            ["cache/keep [1]/child.tmp", "文件 [1]/secret.tmp"].into()
        );
        assert!(
            browse_files(&root, None, &IgnoredScope::None)?
                .iter()
                .all(|f| f.code != '!')
        );
        assert!(exception_paths(["../cache"].into_iter()).is_err());
        let catalog = browse_files(&root, None, &IgnoredScope::All)?;
        assert!(catalog.iter().any(|f| f.path == "cache/ignored.tmp"
            && f.code == '!'
            && f.index_operation().is_none()));
        assert!(
            catalog
                .iter()
                .any(|f| f.path == renamed && f.code == '=' && f.index_operation().is_none())
        );
        assert!(
            status(&root)?
                .files
                .iter()
                .any(|f| f.path == "new.txt" && f.code == '?')
        );
        let old = browse_files(&root, Some(&base), &IgnoredScope::None)?;
        assert!(old.iter().any(|f| f.path == path && f.area == Area::Commit));
        assert!(!old.iter().any(|f| f.path == renamed || f.code == '!'));
        for (target, directory) in [(&renamed[..], false), (dir, true)] {
            let rows = path_log(&root, &head, target, directory, 0)?;
            assert_eq!(
                rows[0].commit.parents.as_slice(),
                std::slice::from_ref(&base)
            );
            if !directory {
                assert_eq!(rows[0].file_path.as_deref(), Some(renamed.as_str()));
                assert_eq!(rows[1].file_path.as_deref(), Some(path.as_str()));
            }
            let (details, parents) = path_details(&root, rows[0].commit.clone())?;
            assert_eq!(parents.as_slice(), std::slice::from_ref(&true_parent));
            assert!(matches!(details.from, Version::Commit(ref id) if id == &true_parent));
            assert_eq!(details.files[0].old_path.as_deref(), Some(path.as_str()));
        }
        let subjects = |rows: Vec<PathCommit>| {
            rows.into_iter()
                .map(|row| row.commit.subject)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            subjects(path_log(&root, &head, &renamed, false, 0)?),
            ["rename notes", "add notes"]
        );
        assert_eq!(
            subjects(path_log(&root, &head, dir, true, 1)?),
            ["add notes"]
        );
        assert_eq!(
            subjects(path_log(&root, &base, dir, true, 0)?),
            ["add notes"]
        );
        assert!(path_log(&root, &head, "new.txt", false, 0)?.is_empty());
        Ok(())
    }

    #[test]
    fn pull_respects_fast_forward_and_divergence_policies() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path();
        let sender = root.join("sender");
        let receiver = root.join("receiver with spaces");
        let git = |worktree: &Path, args: &[&str]| checked(output(worktree, args, false)?);

        git(
            root,
            &["init", "--bare", "--initial-branch=main", "origin.git"],
        )?;
        git(root, &["clone", "--", "origin.git", "sender"])?;
        git(&sender, &["config", "user.name", "Refdesk test"])?;
        git(&sender, &["config", "user.email", "test@example.invalid"])?;
        git(&sender, &["commit", "--allow-empty", "-m", "base"])?;
        git(&sender, &["push", "origin", "main"])?;
        git(root, &["clone", "--", "origin.git", "receiver with spaces"])?;
        git(&receiver, &["config", "user.name", "Refdesk test"])?;
        git(&receiver, &["config", "user.email", "test@example.invalid"])?;
        git(&receiver, &["config", "pull.rebase", "false"])?;

        git(&sender, &["commit", "--allow-empty", "-m", "remote update"])?;
        Operation::Push.execute(&sender)?;
        Operation::Fetch.execute(&receiver)?;
        let mut moved = TargetedRead::Head(HeadUpdate::IfMoved(None));
        moved.prepare(&receiver);
        Operation::Pull { autostash: false }.execute(&receiver)?;
        let head = |worktree: &Path| run(worktree, &["rev-parse", "HEAD"]);
        assert_eq!(head(&receiver)?, head(&sender)?);
        assert!(matches!(
            moved.read(&receiver)?,
            Some(ConfirmedChange::Head { head, .. }) if head.branch() == "main"
        ));

        git(
            &receiver,
            &["commit", "--allow-empty", "-m", "local branch tip"],
        )?;
        let local_head = head(&receiver)?;
        git(
            &sender,
            &["commit", "--allow-empty", "-m", "remote branch tip"],
        )?;
        git(&sender, &["push", "origin", "main"])?;

        git(&receiver, &["config", "pull.ff", "only"])?;
        let error = Operation::Pull { autostash: false }
            .execute(&receiver)
            .unwrap_err();
        assert!(error.to_string().contains("fast-forward"), "{error:#}");
        assert_eq!(head(&receiver)?, local_head);
        assert_eq!(
            run(&receiver, &["rev-parse", "origin/main"])?,
            head(&sender)?
        );
        git(&receiver, &["config", "pull.ff", "true"])?;
        Operation::Pull { autostash: false }.execute(&receiver)?;
        assert_eq!(run(&receiver, &["rev-parse", "HEAD^1"])?, local_head);
        assert_eq!(run(&receiver, &["rev-parse", "HEAD^2"])?, head(&sender)?);
        assert!(run(&receiver, &["status", "--porcelain"])?.is_empty());
        Ok(())
    }

    #[test]
    fn pull_uses_branch_rebase_and_configured_autostash() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let sender = tracking_fixture(sandbox.path())?;
        let send = |args: &[&str]| checked(output(&sender, args, false)?);
        std::fs::write(sender.join("notes"), "base\n")?;
        send(&["add", "notes"])?;
        send(&["commit", "-m", "add notes"])?;
        send(&["push", "origin", "main"])?;
        checked(output(
            sandbox.path(),
            &["clone", "bare remote.git", "receiver"],
            false,
        )?)?;
        let receiver = sandbox.path().join("receiver");
        let git = |args: &[&str]| checked(output(&receiver, args, false)?);
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "pull.rebase", "false"])?;
        git(&["config", "branch.main.rebase", "true"])?;
        std::fs::write(receiver.join("local"), "local commit\n")?;
        git(&["add", "local"])?;
        git(&["commit", "-m", "local change"])?;
        let before = git(&["rev-parse", "HEAD"])?;
        send(&["commit", "--allow-empty", "-m", "remote change"])?;
        send(&["push", "origin", "main"])?;
        let notes = receiver.join("notes");
        std::fs::write(&notes, "local edit\n")?;
        assert!(
            Operation::Pull { autostash: false }
                .execute(&receiver)
                .is_err()
        );
        assert_eq!(git(&["rev-parse", "HEAD"])?, before);
        assert_eq!(std::fs::read(&notes)?, b"local edit\n");
        git(&["config", "rebase.autoStash", "false"])?;
        git(&["config", "branch.main.rebase", "false"])?;
        Operation::Pull { autostash: true }.execute(&receiver)?;
        assert!(git(&["rev-parse", "--verify", "HEAD^2"]).is_err());
        assert_eq!(git(&["rev-parse", "HEAD^"])?, send(&["rev-parse", "HEAD"])?);
        assert_eq!(git(&["show", "HEAD:local"])?, b"local commit\n");
        assert_eq!(std::fs::read_to_string(&notes)?.trim_end(), "local edit");
        assert!(git(&["stash", "list"])?.is_empty());

        std::fs::write(sender.join("notes"), "upstream edit\n")?;
        send(&["commit", "-am", "edit notes upstream"])?;
        send(&["push", "origin", "main"])?;
        git(&["config", "branch.main.rebase", "true"])?;
        git(&["config", "rebase.autoStash", "true"])?;
        let error = Operation::Pull { autostash: false }
            .execute(&receiver)
            .unwrap_err();
        assert!(error.to_string().contains("冲突"), "{error:#}");
        assert!(!git(&["ls-files", "--unmerged"])?.is_empty());
        assert_eq!(git(&["show", "stash:notes"])?, b"local edit\n");
        Ok(())
    }

    #[test]
    fn real_git_history_worktree_and_commit_roundtrip() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().join("main repo");
        let linked = sandbox.path().join("linked worktree");
        std::fs::create_dir(&root)?;
        let git = |args: &[&str]| checked(output(&root, args, false)?);
        git(&["init", "--initial-branch=main"])?;
        git(&["config", "user.name", "Refdesk test"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "commit.gpgSign", "false"])?;
        git(&["config", "core.autocrlf", "false"])?;
        git(&["config", "core.hooksPath", "disabled-hooks"])?;
        std::fs::write(root.join("notes with spaces.txt"), "original\n")?;
        let notes = "notes with spaces.txt".to_owned();
        Operation::Stage(vec![notes.clone()]).execute(&root)?;
        Operation::Unstage(vec![notes.clone()]).execute(&root)?;
        assert_eq!(status(&root)?.files[0].code, '?');
        Operation::Stage(vec![notes.clone()]).execute(&root)?;
        git(&[
            "commit",
            "--date=2000-01-01T00:30:00+08:00",
            "-m",
            "initial commit",
        ])?;
        git(&["tag", "-a", "v1", "-m", "first release"])?;

        Operation::Branch("feature/forecast".into()).execute(&root)?;
        std::fs::write(root.join("forecast.txt"), "scattered clouds\n")?;
        Operation::Stage(vec!["forecast.txt".into()]).execute(&root)?;
        Operation::Commit("add forecast".into()).execute(&root)?;
        Operation::Switch("main".into()).execute(&root)?;
        std::fs::write(root.join(&notes), "revised\n")?;
        Operation::Stage(vec![notes.clone()]).execute(&root)?;
        assert_eq!(status(&root)?.files[0].area, Area::Staged);
        Operation::Unstage(vec![notes.clone()]).execute(&root)?;
        assert_eq!(status(&root)?.files[0].area, Area::Unstaged);
        Operation::Stage(vec![notes.clone()]).execute(&root)?;
        Operation::Commit("revise notes".into()).execute(&root)?;
        git(&[
            "merge",
            "--no-ff",
            "feature/forecast",
            "-m",
            "merge forecast",
        ])?;
        git(&[
            "worktree",
            "add",
            "-b",
            "review",
            linked.to_str().expect("Unicode path"),
            "v1",
        ])?;
        assert_eq!(worktrees(&root)?.len(), 2);
        assert_eq!(
            history(&linked, &HistoryScope::All, PAGE)?.info.branch,
            "review"
        );

        let history = history(&root, &HistoryScope::All, PAGE)?;
        assert_eq!(history.commits.len(), 4);
        let merge = &history.commits[0];
        assert_eq!(history.info.head.as_ref(), Some(&merge.id));
        assert_eq!(merge.parents.len(), 2);
        let base = history.commits.last().expect("root commit");
        assert_eq!(base.author_timestamp, Some(946_657_800));
        assert_eq!(base.date, "2000-01-01");
        assert!(
            history
                .info
                .refs
                .iter()
                .any(|reference| reference.label() == "v1" && reference.target == base.id)
        );
        let merge_details = details(&root, merge, None)?;
        assert_eq!(merge_details.files[0].path, "forecast.txt");
        let compared = details(&root, merge, Some(base))?;
        assert_eq!(compared.files.len(), 2);
        let change = compared
            .files
            .iter()
            .find(|change| change.path == notes)
            .expect("changed notes");
        let pair = compare(change, Some(&compared), None);
        assert_eq!(snapshot(&root, &pair.left, &notes, false)?, b"original\n");
        assert_eq!(snapshot(&root, &pair.right, &notes, false)?, b"revised\n");
        std::fs::write(linked.join("review-only.txt"), "review\n")?;
        Operation::Stage(vec!["review-only.txt".into()]).execute(&linked)?;
        Operation::Commit("independent review".into()).execute(&linked)?;
        let review = HistoryScope::Selected(BTreeSet::from(["refs/heads/review".into()]));
        let joint = HistoryScope::Selected(BTreeSet::from([
            "HEAD".into(),
            "refs/heads/review".into(),
            "refs/heads/feature/forecast".into(),
            "refs/heads/ref-deleted".into(),
        ]));
        let joint_log = super::history(&root, &joint, PAGE)?;
        let head_log = super::history(&root, &HistoryScope::Head, PAGE)?;
        let review_log = super::history(&root, &review, PAGE)?;
        assert_eq!(head_log.commits.len(), 4);
        assert_eq!(review_log.commits.len(), 2);
        assert_eq!(joint_log.commits.len(), 5);
        let graph = crate::graph::Graph::build(&joint_log.commits);
        let merge_index = joint_log
            .commits
            .iter()
            .position(|item| item.id == merge.id)
            .unwrap();
        assert_eq!(
            graph.rows[merge_index]
                .rails
                .iter()
                .filter(|rail| rail.start == crate::graph::Span::Middle)
                .count(),
            2
        );
        assert!(
            super::history(&root, &HistoryScope::Selected(BTreeSet::new()), PAGE)?
                .commits
                .is_empty()
        );
        Ok(())
    }
}
