use crate::git::{self, Commit, History, HistoryScope, HistoryStart, LogReader, PAGE};
use crate::graph::{GraphBuilder, GraphRow};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tempfile::TempDir;

#[derive(Deserialize, Serialize)]
pub struct Row {
    pub commit: Commit,
    pub graph: GraphRow,
}

pub type Pages = BTreeMap<usize, Arc<Vec<Row>>>;

#[derive(Clone, Copy, Default)]
pub struct HistorySummary {
    pub loaded: usize,
    pub head_row: Option<usize>,
    pub lanes: usize,
    pub has_more: bool,
    pub elapsed_ms: u128,
}

impl HistorySummary {
    pub fn page_count(self) -> usize {
        self.loaded.div_ceil(PAGE)
    }
}

pub struct HistoryView {
    pub cache: Arc<HistoryCache>,
    pub summary: HistorySummary,
    pub pages: Pages,
    pub generation: u64,
}

impl HistoryView {
    pub fn ready_to_draw(&self) -> bool {
        self.summary.loaded == 0 || !self.pages.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        self.pages.get(&(index / PAGE))?.get(index % PAGE)
    }

    pub fn cached_rows(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.pages.iter().flat_map(|(&page, rows)| {
            rows.iter()
                .enumerate()
                .map(move |(index, row)| (page * PAGE + index, row))
        })
    }
}

pub struct HistoryCache {
    pub info: History,
    dir: TempDir,
    start: HistoryStart,
    active: AtomicBool,
    progress: Mutex<Progress>,
}

struct Progress {
    summary: HistorySummary,
    pages: Vec<HistorySummary>,
    graph: GraphBuilder,
    reader: Option<LogReader>,
    lookahead: Option<Commit>,
    last_id: Option<String>,
}

#[derive(Clone, Copy)]
pub enum SearchDirection {
    Next,
    Previous,
    NextPage,
    ScrollPage,
}

pub struct SearchPage {
    pub summary: HistorySummary,
    pub matches: Vec<usize>,
    pub next: Option<usize>,
}

impl HistoryCache {
    pub fn open(root: &Path, scope: &HistoryScope, active: bool) -> Result<Arc<Self>> {
        let timer = Instant::now();
        let (info, start) = git::history_snapshot(root, scope)?;
        Ok(Arc::new(Self {
            info,
            dir: tempfile::tempdir().context("无法创建提交历史缓存")?,
            start,
            active: AtomicBool::new(active),
            progress: Mutex::new(Progress {
                summary: HistorySummary {
                    has_more: true,
                    elapsed_ms: timer.elapsed().as_millis(),
                    ..Default::default()
                },
                pages: Vec::new(),
                graph: GraphBuilder::default(),
                reader: None,
                lookahead: None,
                last_id: None,
            }),
        }))
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    pub fn pause_if_inactive(&self) {
        let mut progress = self.progress.lock().expect("history cache");
        if !self.active.load(Ordering::Acquire) {
            progress.close_reader();
        }
    }

    pub fn load_through(&self, page_count: usize, canceled: &AtomicBool) -> Result<HistorySummary> {
        let mut progress = self.progress.lock().expect("history cache");
        let timer = Instant::now();
        let result = (|| {
            while progress.summary.has_more && progress.summary.page_count() < page_count {
                ensure!(!canceled.load(Ordering::Relaxed), "提交历史请求已取消");
                let commits = progress.read_page(&self.start)?;
                if commits.is_empty() {
                    progress.summary.has_more = false;
                    break;
                }
                let page = progress.summary.page_count();
                // Publish progress only after the page has been fully written.
                let mut graph = progress.graph.clone();
                let rows: Vec<_> = commits
                    .into_iter()
                    .map(|commit| Row {
                        graph: graph.push(&commit),
                        commit,
                    })
                    .collect();
                self.write_page(page, &rows)?;
                if progress.summary.head_row.is_none() {
                    progress.summary.head_row = rows
                        .iter()
                        .position(|row| self.info.head.as_ref() == Some(&row.commit.id))
                        .map(|index| page * PAGE + index);
                }
                progress.last_id = rows.last().map(|row| row.commit.id.clone());
                progress.summary.loaded += rows.len();
                progress.summary.lanes = graph.lanes;
                progress.summary.has_more = progress.lookahead.is_some();
                progress.graph = graph;
                let summary = progress.summary;
                progress.pages.push(summary);
            }
            progress.summary.elapsed_ms += timer.elapsed().as_millis();
            if page_count > 0 && page_count < progress.pages.len() {
                return Ok(progress.pages[page_count - 1]);
            }
            Ok(progress.summary)
        })();
        if result.is_err() || !progress.summary.has_more || !self.active.load(Ordering::Acquire) {
            progress.close_reader();
        }
        result
    }

    pub fn window(
        &self,
        range: Range<usize>,
        summary: HistorySummary,
        mut pages: Pages,
    ) -> Result<Pages> {
        pages.retain(|page, _| range.contains(page));
        for page in range.start..range.end.min(summary.page_count()) {
            if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page) {
                entry.insert(Arc::new(self.read_page(page)?));
            }
        }
        Ok(pages)
    }

    pub fn sparse_window(&self, wanted: &[usize], mut pages: Pages) -> Result<Pages> {
        pages.retain(|page, _| wanted.binary_search(page).is_ok());
        for &page in wanted {
            if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page) {
                entry.insert(Arc::new(self.read_page(page)?));
            }
        }
        Ok(pages)
    }

    fn write_page(&self, page: usize, rows: &[Row]) -> Result<()> {
        let mut output = BufWriter::new(File::create(self.dir.path().join(page.to_string()))?);
        serde_json::to_writer(&mut output, rows)?;
        output.flush()?;
        Ok(())
    }

    fn read_page(&self, page: usize) -> Result<Vec<Row>> {
        let read = || -> Result<Vec<Row>> {
            let file = File::open(self.dir.path().join(page.to_string()))?;
            Ok(serde_json::from_reader(BufReader::new(file))?)
        };
        read().with_context(|| format!("无法读取第 {} 页提交历史", page + 1))
    }

    pub fn position(&self, loaded: usize, id: &str) -> Result<Option<usize>> {
        for page in 0..loaded.div_ceil(PAGE) {
            if let Some(index) = self
                .read_page(page)?
                .iter()
                .position(|row| row.commit.id == id)
            {
                return Ok(Some(page * PAGE + index));
            }
        }
        Ok(None)
    }

    pub fn search_page(
        &self,
        query: &str,
        mut cursor: usize,
        canceled: &AtomicBool,
    ) -> Result<SearchPage> {
        let mut matches = Vec::with_capacity(PAGE);
        loop {
            ensure!(!canceled.load(Ordering::Relaxed), "提交搜索已取消");
            let page = cursor / PAGE;
            let summary = self.load_through(page + 1, canceled)?;
            if cursor < summary.loaded {
                let rows = self.read_page(page)?;
                for row in &rows[cursor % PAGE..] {
                    if matches_search(&row.commit, &self.info, query) {
                        if matches.len() == PAGE {
                            return Ok(SearchPage {
                                matches,
                                summary,
                                next: Some(cursor),
                            });
                        }
                        matches.push(cursor);
                    }
                    cursor += 1;
                }
            }
            if cursor >= summary.loaded && !summary.has_more {
                return Ok(SearchPage {
                    matches,
                    summary,
                    next: None,
                });
            }
        }
    }
}

impl Progress {
    fn read_page(&mut self, start: &HistoryStart) -> Result<Vec<Commit>> {
        if self.reader.is_none() {
            let Some(mut reader) = start.open(self.summary.loaded.saturating_sub(1))? else {
                return Ok(Vec::new());
            };
            if let Some(last_id) = &self.last_id {
                let boundary = reader.next_commit()?;
                ensure!(
                    boundary.is_some_and(|commit| commit.id == *last_id),
                    "Git 历史快照已改变，请刷新"
                );
            }
            self.reader = Some(reader);
        }
        let reader = self.reader.as_mut().expect("history reader");
        let mut commits = Vec::with_capacity(PAGE);
        commits.extend(self.lookahead.take());
        while commits.len() < PAGE {
            let Some(commit) = reader.next_commit()? else {
                return Ok(commits);
            };
            commits.push(commit);
        }
        self.lookahead = reader.next_commit()?;
        Ok(commits)
    }

    fn close_reader(&mut self) {
        self.reader = None;
        self.lookahead = None;
    }
}

pub fn matches_search(commit: &Commit, history: &History, needle: &str) -> bool {
    commit.subject.to_lowercase().contains(needle)
        || commit.author.to_lowercase().contains(needle)
        || commit.id.contains(needle)
        || history.refs.iter().any(|reference| {
            reference.target == commit.id && reference.label().to_lowercase().contains(needle)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Span;
    use std::process::{Output, Stdio};

    const MAIN_COMMITS: usize = 3205;

    #[test]
    fn history_pages_continue_past_3000_and_restore_evicted_graph_rows() -> Result<()> {
        let repo = tempfile::tempdir()?;
        make_history(repo.path()).context("create paging fixture")?;
        let cache = HistoryCache::open(repo.path(), &HistoryScope::Head, true)?;
        let canceled = AtomicBool::new(false);
        let first = cache
            .load_through(1, &canceled)
            .context("load first page")?;
        assert_eq!(first.loaded, PAGE);
        assert_eq!(first.head_row, Some(0));
        assert!(first.has_more);
        let mut pages = cache.window(0..2, first, Pages::new())?;
        let merge = &pages[&0][0];
        let first_id = merge.commit.id.clone();
        let first_graph = merge.graph.clone();
        let merge_side = merge
            .graph
            .rails
            .iter()
            .filter(|rail| rail.start == Span::Middle)
            .nth(1)
            .unwrap();
        let (side_lane, side_color) = (merge_side.to, merge_side.color);

        // A failed page write leaves the preceding page readable and retryable.
        std::fs::create_dir(cache.dir.path().join("1"))?;
        assert!(cache.load_through(2, &canceled).is_err());
        assert_eq!(cache.progress.lock().unwrap().summary.loaded, PAGE);
        std::fs::remove_dir(cache.dir.path().join("1"))?;
        let second = cache
            .load_through(2, &canceled)
            .context("retry second page")?;
        pages = cache.window(0..3, second, pages)?;
        assert!(
            pages[&1][0]
                .graph
                .rails
                .iter()
                .any(|rail| rail.start == Span::Top
                    && rail.from == side_lane
                    && rail.color == side_color)
        );

        cache.set_active(false);
        cache.pause_if_inactive();
        assert!(cache.progress.lock().unwrap().reader.is_none());
        // Changing HEAD while inactive must not splice a different log into this snapshot.
        git(repo.path(), &["reset", "--soft", "HEAD^"])?;
        cache.set_active(true);
        let mut summary = second;
        while summary.has_more {
            let page = summary.page_count();
            summary = cache
                .load_through(page + 1, &canceled)
                .with_context(|| format!("load page {}", page + 1))?;
            pages = cache.window(page.saturating_sub(1)..page + 2, summary, pages)?;
            assert!(pages.len() <= 3);
        }
        assert_eq!(summary.loaded, MAIN_COMMITS + 1);
        assert_eq!(cache.load_through(100, &canceled)?.loaded, summary.loaded);
        assert!(!pages.contains_key(&0));

        let fresh = HistoryCache::open(repo.path(), &HistoryScope::Head, true)?;
        let sparse = cache.search_page("checkpoint", 0, &canceled)?;
        assert_eq!(sparse.matches, [0, MAIN_COMMITS]);
        assert!(sparse.next.is_none());
        let mut matches = Vec::new();
        let mut start = 0;
        loop {
            let page = fresh.search_page("main history", start, &canceled)?;
            if page.next.is_some() {
                assert_eq!(page.matches.len(), 100);
            }
            matches.extend(page.matches);
            let Some(next) = page.next else { break };
            start = next;
        }
        assert_eq!(matches.len(), MAIN_COMMITS - 2);
        assert!(matches.windows(2).all(|w| w[0] < w[1]));
        // Searching through the last page still lets normal scrolling append one page.
        assert_eq!(fresh.load_through(2, &canceled)?.loaded, 200);
        let restored = cache.window(0..2, summary, pages)?;
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[&0][0].commit.id, first_id);
        assert_eq!(restored[&0][0].graph, first_graph);

        let expected = git(
            repo.path(),
            &["log", "--date-order", "--format=%H", &first_id, "--"],
        )?;
        let expected = String::from_utf8(expected.stdout)?;
        let mut expected = expected.lines();
        for page in 0..summary.page_count() {
            for row in cache.read_page(page)? {
                assert_eq!(Some(row.commit.id.as_str()), expected.next());
            }
        }
        assert_eq!(expected.next(), None);

        let scope =
            HistoryScope::Selected(std::collections::BTreeSet::from(
                ["refs/heads/short".into()],
            ));
        let exact = HistoryCache::open(repo.path(), &scope, false)?.load_through(1, &canceled)?;
        assert_eq!(exact.loaded, PAGE);
        assert!(!exact.has_more);
        Ok(())
    }

    #[test]
    fn graph_search_collapses_rows_and_restores_selection() -> Result<()> {
        use crate::app::{CommitClick, Desk};
        use eframe::egui;
        use std::time::Duration;
        const CHILD: &str = "REFDESK_GRAPH_SEARCH_UI_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let config = tempfile::tempdir()?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "history::tests::graph_search_collapses_rows_and_restores_selection",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("REFDESK_CONFIG", config.path().join("settings.json"))
                .output()?;
            return checked(output).map(|_| ());
        }
        let repo = tempfile::tempdir()?;
        make_history(repo.path())?;
        let ctx = egui::Context::default();
        let mut desk = Desk::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            vec![repo.path().into()],
            false,
            Instant::now(),
        );
        let next_button = std::cell::Cell::new(None);
        let frame = |desk: &mut Desk, events| {
            desk.events(&ctx);
            let output = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 600.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| desk.history_panel(ui, ctx));
                },
            );
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => {
                        if t.galley.job.text == "下一页" {
                            next_button.set(Some(t.pos + t.galley.size() * 0.5));
                        }
                        Some(t.galley.job.text.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let wait = |desk: &mut Desk, text: &str| -> Result<Vec<String>> {
            let started = Instant::now();
            loop {
                let labels = frame(desk, vec![]);
                if labels.iter().any(|s| s == text) {
                    return Ok(labels);
                }
                ensure!(
                    started.elapsed() < Duration::from_secs(8),
                    "missing {text}, got {labels:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut desk, "main history")?;
        desk.search = "checkpoint".into();
        ctx.set_visuals(egui::Visuals::light());
        let labels = wait(&mut desk, "checkpoint merge")?;
        assert!(!labels.iter().any(|s| s == "main history"));
        desk.request_history_search(&ctx, "checkpoint", Some(SearchDirection::Next));
        let labels = wait(&mut desk, "checkpoint root")?;
        assert!(labels.iter().any(|s| s == "checkpoint merge"));
        assert!(!labels.iter().any(|s| s == "main history"));
        assert_eq!(desk.graph_matches(), &[0, MAIN_COMMITS]);
        assert_eq!(
            desk.state().unwrap().history.as_ref().unwrap().pages.len(),
            2
        );
        let root_commit = desk
            .state()
            .unwrap()
            .history
            .as_ref()
            .unwrap()
            .row(MAIN_COMMITS)
            .unwrap()
            .commit
            .clone();
        desk.choose_commit(&ctx, MAIN_COMMITS, root_commit, CommitClick::Single);
        desk.request_history_search(&ctx, "checkpoint", Some(SearchDirection::Previous));
        assert_eq!(desk.search_row, Some(0));
        ctx.set_visuals(egui::Visuals::dark());
        frame(
            &mut desk,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(desk.search.is_empty());
        let labels = wait(&mut desk, "checkpoint root")?;
        assert!(labels.iter().any(|s| s == "main history"));
        assert!(!labels.iter().any(|s| s == "checkpoint merge"));
        desk.search = "main history".into();
        wait(&mut desk, "已显示 100 条匹配提交")?;
        let pos = next_button.get().expect("next result page");
        frame(&mut desk, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                &mut desk,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        wait(&mut desk, "已显示 200 条匹配提交")?;
        let focused = desk.graph_matches()[100];
        assert_eq!(desk.search_row, Some(focused));
        frame(
            &mut desk,
            vec![
                egui::Event::PointerMoved(egui::pos2(400., 280.)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -3000.),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        wait(&mut desk, "已显示 300 条匹配提交")?;
        assert_eq!(desk.search_row, Some(focused));
        Ok(())
    }

    fn make_history(root: &Path) -> Result<()> {
        git(root, &["init", "--initial-branch=main"])?;
        let mut child = git::fixture_command(root)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        {
            let mut input = BufWriter::new(child.stdin.take().unwrap());
            for index in 1..MAIN_COMMITS {
                let message = if index == 1 {
                    "checkpoint root"
                } else {
                    "main history"
                };
                writeln!(
                    input,
                    "commit refs/heads/main\nmark :{index}\ncommitter Test <git@example.invalid> {} +0000\ndata {}\n{message}\n",
                    1_700_000_000 + index * 10,
                    message.len()
                )?;
                if index == PAGE {
                    writeln!(input, "reset refs/heads/short\nfrom :{index}\n")?;
                }
            }
            write!(
                input,
                "commit refs/heads/side\nmark :4000\ncommitter Test <git@example.invalid> 1700028005 +0000\ndata 4\nside\nfrom :2800\n\n"
            )?;
            write!(
                input,
                "commit refs/heads/main\ncommitter Test <git@example.invalid> 1700032050 +0000\ndata 16\ncheckpoint merge\nmerge :4000\n\ndone\n"
            )?;
            input.flush()?;
        }
        checked(child.wait_with_output()?)?;
        Ok(())
    }

    fn git(root: &Path, args: &[&str]) -> Result<Output> {
        checked(git::fixture_command(root).args(args).output()?)
    }

    fn checked(output: Output) -> Result<Output> {
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output)
    }
}
