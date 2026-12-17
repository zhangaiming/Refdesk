use chrono::Local;
use eframe::egui;
use std::{
    collections::VecDeque,
    path::Path,
    process::Output,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

const LIMIT: usize = 256;
const PREVIEW: usize = 4096;
static ENTRIES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub(crate) struct OutputMessage {
    pub text: Arc<str>,
    pub failed: bool,
}

impl OutputMessage {
    fn new(command: &str, message: &str, failed: bool) -> Self {
        let line = message
            .lines()
            .rev()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("");
        Self {
            text: format!("输出　{line}　{command}").into(),
            failed,
        }
    }
}

static LATEST: Mutex<Option<OutputMessage>> = Mutex::new(None);

pub(crate) fn latest_output() -> Option<OutputMessage> {
    LATEST.lock().unwrap().clone()
}

#[derive(Clone)]
struct Entry {
    id: u64,
    time: String,
    repo: Arc<str>,
    command: Arc<str>,
    result: Arc<str>,
    failed: bool,
    read_only: bool,
}

pub(crate) struct Record {
    command: Arc<str>,
    id: u64,
    started: Instant,
    blob: bool,
    finished: bool,
}

fn preview(bytes: &[u8]) -> String {
    let prefix = &bytes[..bytes.len().min(PREVIEW)];
    let mut result = String::from_utf8_lossy(prefix).trim().replace('\0', " · ");
    if bytes.len() > PREVIEW {
        result.push_str(" …（已截断）");
    }
    result
}

impl Record {
    pub(crate) fn start(root: &Path, args: &[&str], read_only: bool) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut command = String::from("git");
        for arg in args {
            command.push(' ');
            if arg.contains(char::is_whitespace) {
                command.push_str(&format!("{arg:?}"));
            } else {
                command.push_str(arg);
            }
            if command.len() > PREVIEW {
                break;
            }
        }
        let command: Arc<str> = preview(command.as_bytes()).into();
        let entry = Entry {
            id,
            time: Local::now().format("%H:%M:%S").to_string(),
            repo: root.to_string_lossy().into_owned().into(),
            command: command.clone(),
            result: "执行中".into(),
            failed: false,
            read_only,
        };
        let mut entries = ENTRIES.lock().unwrap();
        if entries.len() == LIMIT {
            entries.pop_front();
        }
        entries.push_back(entry);
        Self {
            command,
            id,
            started: Instant::now(),
            blob: args.starts_with(&["cat-file", "blob"]) || args.first() == Some(&"show"),
            finished: false,
        }
    }
    pub(crate) fn finish(&mut self, failed: bool, message: String) {
        if self.finished {
            return;
        }
        self.finished = true;
        *LATEST.lock().unwrap() = Some(OutputMessage::new(&self.command, &message, failed));
        if let Some(entry) = ENTRIES
            .lock()
            .unwrap()
            .iter_mut()
            .rev()
            .find(|e| e.id == self.id)
        {
            entry.result = format!("{} ms　{}", self.started.elapsed().as_millis(), message).into();
            entry.failed = failed;
        }
    }
    pub(crate) fn output(&mut self, out: &Output) {
        let mut result = format!(
            "退出码 {}",
            out.status
                .code()
                .map_or_else(|| "—".into(), |c| c.to_string())
        );
        if !out.stdout.is_empty() {
            result.push('\n');
            if self.blob {
                result.push_str(&format!("{} 字节", out.stdout.len()));
            } else {
                result.push_str(&preview(&out.stdout));
            }
        }
        if !out.stderr.is_empty() {
            result.push('\n');
            result.push_str(&preview(&out.stderr));
        }
        self.finish(!out.status.success(), result);
    }
    pub(crate) fn observe<E: std::fmt::Display>(&mut self, result: &Result<Output, E>) {
        match result {
            Ok(out) => self.output(out),
            Err(e) => self.finish(true, e.to_string()),
        }
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(false, "已结束读取".into());
        }
    }
}

pub(crate) fn panel(ui: &mut egui::Ui) -> bool {
    let colors = crate::theme::palette(ui.ctx());
    let filter = ui.id().with("writes-only");
    let mut writes = ui.data(|d| d.get_temp::<bool>(filter)).unwrap_or(false);
    let hide = crate::ui::view_header(ui, |ui| {
        let title = crate::ui::heading(ui, crate::layout::Pane::Output, "输出", None);
        if ui.checkbox(&mut writes, "仅写操作").changed() {
            ui.data_mut(|d| d.insert_temp(filter, writes));
        }
        title.double_clicked()
    });
    let query = crate::shortcuts::filter(ui, crate::layout::Pane::Output, "筛选命令、仓库或输出…");
    let entries: Vec<_> = ENTRIES
        .lock()
        .unwrap()
        .iter()
        .rev()
        .filter(|e| !writes || !e.read_only)
        .filter(|e| {
            query.is_empty()
                || [&e.command, &e.repo, &e.result]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();
    if entries.is_empty() {
        ui.weak("暂无命令记录");
    }
    let selection = ui.id().with("output-selection");
    let selected = ui.data(|d| d.get_temp::<u64>(selection));
    if crate::shortcuts::copy(ui, crate::layout::Pane::Output)
        && let Some(entry) = entries.iter().find(|e| Some(e.id) == selected)
    {
        ui.ctx()
            .copy_text(format!("{}\n{}", entry.command, entry.result));
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for e in entries {
                let result = e.result.lines().next().unwrap_or("");
                let color = if e.failed {
                    colors.removed.foreground
                } else {
                    colors.text
                };
                let name = Path::new(e.repo.as_ref())
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let header =
                    egui::RichText::new(format!("{}　{}　{}　{}", e.time, name, result, e.command))
                        .color(color);
                let header = if selected == Some(e.id) {
                    header.background_color(colors.selection)
                } else {
                    header
                };
                let response = egui::CollapsingHeader::new(header)
                    .id_salt(e.id)
                    .show(ui, |ui| {
                        ui.weak(e.repo.as_ref());
                        ui.monospace(e.command.as_ref());
                        ui.monospace(e.result.as_ref());
                    });
                if response.header_response.clicked() {
                    ui.data_mut(|d| d.insert_temp(selection, e.id));
                }
            }
        });
    hide
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn footer_shows_last_nonempty_result_line_or_exit_status() {
        let message =
            OutputMessage::new("git pull", "退出码 1\nfirst line\nlast error\n  \n", true);
        assert_eq!(message.text.as_ref(), "输出　last error　git pull");
        assert!(message.failed);
        assert_eq!(
            OutputMessage::new("git add", "退出码 0", false)
                .text
                .as_ref(),
            "输出　退出码 0　git add"
        );
    }

    #[test]
    fn git_records_both_successful_and_failed_commands() {
        let dir = tempfile::tempdir().unwrap();
        let _ = crate::git::history_snapshot(dir.path(), &crate::git::HistoryScope::Head);
        crate::git::fixture_command(dir.path())
            .arg("init")
            .output()
            .unwrap();
        crate::git::history_snapshot(dir.path(), &crate::git::HistoryScope::Head).unwrap();
        let entries = ENTRIES.lock().unwrap();
        let local = entries
            .iter()
            .filter(|e| e.repo.as_ref() == dir.path().to_string_lossy());
        assert!(
            local
                .clone()
                .any(|e| e.failed && e.result.contains("fatal"))
        );
        assert!(
            local
                .clone()
                .any(|e| !e.failed && e.result.contains("退出码 0"))
        );
    }
}
