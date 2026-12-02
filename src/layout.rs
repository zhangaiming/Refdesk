use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum Pane {
    Repositories,
    Branches,
    History,
    Commit,
    Files,
    Directories,
    Diff,
    Output,
}

impl Pane {
    pub const ALL: [Self; 8] = [
        Self::Repositories,
        Self::Branches,
        Self::History,
        Self::Commit,
        Self::Files,
        Self::Directories,
        Self::Diff,
        Self::Output,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::Repositories => "仓库",
            Self::Branches => "分支",
            Self::History => "提交图",
            Self::Commit => "提交",
            Self::Directories => "目录树",
            Self::Files => "文件",
            Self::Diff => "差异",
            Self::Output => "输出",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Pane(Pane),
    Split {
        horizontal: bool,
        fraction: f32,
        children: Box<[Node; 2]>,
    },
}

impl Node {
    fn split(horizontal: bool, fraction: f32, first: Self, second: Self) -> Self {
        Self::Split {
            horizontal,
            fraction,
            children: Box::new([first, second]),
        }
    }
    pub fn has(&self, pane: Pane) -> bool {
        match self {
            Self::Pane(p) => *p == pane,
            Self::Split { children, .. } => children.iter().any(|n| n.has(pane)),
        }
    }
    fn remove(&mut self, pane: Pane) -> bool {
        match self {
            Self::Pane(p) => *p == pane,
            Self::Split { children, .. } => {
                for i in 0..2 {
                    if children[i].remove(pane) {
                        *self = children[1 - i].clone();
                        break;
                    }
                }
                false
            }
        }
    }
    fn insert(&mut self, target: Pane, pane: Pane, horizontal: bool, before: bool) {
        match self {
            Self::Pane(p) if *p == target => {
                let mut pair = [self.clone(), Self::Pane(pane)];
                if before {
                    pair.swap(0, 1);
                }
                let [a, b] = pair;
                *self = Self::split(horizontal, 0.5, a, b);
            }
            Self::Split { children, .. } => {
                for child in children.iter_mut() {
                    child.insert(target, pane, horizontal, before);
                }
            }
            _ => {}
        }
    }
    pub fn relocate(&mut self, pane: Pane, target: Pane, horizontal: bool, before: bool) {
        if pane != target && self.has(target) {
            self.remove(pane);
            self.insert(target, pane, horizontal, before);
        }
    }
    pub fn toggle(&mut self, pane: Pane) {
        if self.has(pane) {
            self.remove(pane);
        } else {
            *self = Self::split(false, 0.73, self.clone(), Self::Pane(pane));
        }
    }
    pub(crate) fn toggle_output(&mut self, previous: &mut Option<Node>) -> bool {
        if matches!(self, Self::Pane(Pane::Output)) {
            return false;
        }
        if self.has(Pane::Output) {
            *previous = Some(self.clone());
            self.toggle(Pane::Output);
            return true;
        }
        // Restore the old split only if the remaining panels still match.
        if let Some(saved) = previous.take() {
            let mut hidden = saved.clone();
            hidden.toggle(Pane::Output);
            if hidden == *self {
                *self = saved;
                return true;
            }
        }
        self.toggle(Pane::Output);
        true
    }

    fn validate(&self, seen: &mut Vec<Pane>) -> Result<()> {
        match self {
            Self::Pane(p) => {
                ensure!(!seen.contains(p), "窗格重复");
                seen.push(*p);
            }
            Self::Split {
                fraction, children, ..
            } => {
                ensure!((0.05..=0.95).contains(fraction), "分隔比例无效");
                for child in children.iter() {
                    child.validate(seen)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceLayout {
    version: u8,
    pub root: Node,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self::preset(false)
    }
}

impl WorkspaceLayout {
    pub fn preset(worktree: bool) -> Self {
        use Pane::*;
        let pane = Node::Pane;
        let split = Node::split;
        let nav = if worktree {
            split(
                false,
                0.55,
                split(false, 0.45, pane(Repositories), pane(Branches)),
                pane(Directories),
            )
        } else {
            split(false, 0.35, pane(Repositories), pane(Branches))
        };
        let body = if worktree {
            split(
                false,
                0.75,
                split(
                    true,
                    0.38,
                    split(false, 0.65, pane(Files), pane(Commit)),
                    pane(Diff),
                ),
                pane(Output),
            )
        } else {
            split(
                false,
                0.70,
                split(
                    true,
                    0.74,
                    pane(History),
                    split(false, 0.40, pane(Commit), pane(Files)),
                ),
                pane(Diff),
            )
        };
        Self {
            version: 1,
            root: split(true, 0.17, nav, body),
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "不支持此布局版本");
        self.root.validate(&mut Vec::new())
    }
    pub fn load(path: &Path) -> Result<Self> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(65537)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 65536, "布局文件过大");
        let layout: Self = serde_json::from_slice(&bytes)?;
        layout.validate()?;
        Ok(layout)
    }
    pub fn export(&self, path: &Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_click_toggle_restores_dock_and_respects_layout_edits() {
        let mut root = WorkspaceLayout::preset(true).root;
        root.relocate(Pane::Output, Pane::Files, true, true);
        let docked = root.clone();
        let mut previous = None;
        assert!(root.toggle_output(&mut previous));
        assert!(!root.has(Pane::Output));
        assert!(root.toggle_output(&mut previous));
        assert_eq!(root, docked);
        root.toggle_output(&mut previous);
        root.toggle(Pane::Files);
        root.toggle_output(&mut previous);
        assert!(!root.has(Pane::Files));
        assert!(root.has(Pane::Output));
        assert!(!Node::Pane(Pane::Output).toggle_output(&mut previous));
    }

    #[test]
    fn layout_round_trip_after_moving_resizing_and_hiding() -> Result<()> {
        let mut layout = WorkspaceLayout::preset(true);
        layout
            .root
            .relocate(Pane::Branches, Pane::Output, true, false);
        layout.root.toggle(Pane::History);
        layout.root.toggle(Pane::Files);
        if let Node::Split { fraction, .. } = &mut layout.root {
            *fraction = 0.39;
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("我的 layout.json");
        layout.export(&path)?;
        assert_eq!(WorkspaceLayout::load(&path)?, layout);
        layout.root = Node::split(false, 0.5, Node::Pane(Pane::Files), Node::Pane(Pane::Files));
        assert!(layout.validate().is_err());
        layout = WorkspaceLayout::default();
        layout.version = 2;
        assert!(layout.validate().is_err());
        Ok(())
    }
}
