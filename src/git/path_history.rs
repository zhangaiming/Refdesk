use super::*;
use std::collections::{HashMap, HashSet};

pub(crate) struct PathCommit {
    pub commit: Commit,
    pub file_path: Option<String>,
}

// The graph uses path-simplified parents. Resolve the physical parents before
// reading a patch, so changes in skipped commits never leak into the diff.
pub(crate) fn path_details(root: &Path, mut commit: Commit) -> Result<(Details, Vec<String>)> {
    ensure!(oid(&commit.id), "无效的提交标识");
    commit.parents = trim(&run(
        root,
        &["show", "-s", "--format=%P", &commit.id, "--"],
    )?)
    .split_whitespace()
    .map(str::to_owned)
    .collect();
    Ok((details(root, &commit, None)?, commit.parents))
}

pub(crate) fn path_log(
    root: &Path,
    revision: &str,
    path: &str,
    directory: bool,
    skip: usize,
) -> Result<Vec<PathCommit>> {
    ensure!(oid(revision), "无效的提交标识");
    if !path.is_empty() {
        safe_relative(path)?;
    }
    let limit = format!("--max-count={}", PATH_LOG_PAGE + 1);
    let offset = format!("--skip={skip}");
    let mut args = vec![
        "--literal-pathspecs",
        "log",
        "--topo-order",
        "--no-color",
        "-z",
        "--format=%x00%H%x00%P%x00%h%x00%an%x00%as%x00%at%x00%s",
    ];
    if directory {
        args.extend(["--parents", &limit, &offset]);
    } else {
        args.extend(["--follow", "--name-status"]);
    }
    args.extend([revision, "--"]);
    if !path.is_empty() {
        args.push(path);
    }
    let bytes = run(root, &args)?;
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut fields = bytes
        .strip_suffix(&[0])
        .unwrap_or(&bytes)
        .split(|b| *b == 0)
        .peekable();
    let mut rows = Vec::new();
    let mut names = BTreeSet::new();
    while fields.next().is_some() {
        let mut field = || fields.next().map(string).context("路径历史不完整");
        let id = field()?;
        ensure!(oid(&id), "无法读取路径历史");
        let commit = Commit {
            id,
            parents: field()?.split_whitespace().map(str::to_owned).collect(),
            short: field()?,
            author: field()?,
            date: field()?,
            author_timestamp: field()?.parse().ok(),
            subject: field()?,
        };
        let mut file_path = None;
        while fields.peek().is_some_and(|f| !f.is_empty()) {
            let status = string(fields.next().unwrap());
            let first = string(fields.next().context("路径状态不完整")?);
            let name = if status.trim().starts_with(['R', 'C']) {
                names.insert(first);
                string(fields.next().context("重命名记录不完整")?)
            } else {
                first
            };
            names.insert(name.clone());
            file_path.get_or_insert(name);
        }
        rows.push(PathCommit { commit, file_path });
    }
    if !directory && !rows.is_empty() {
        // --follow returns physical parents. Walk Git's path-limited ancestry
        // across all historical names and contract commits omitted by --follow.
        names.insert(path.to_owned());
        let mut graph_args = vec![
            "--literal-pathspecs",
            "rev-list",
            "--full-history",
            "--parents",
            "--topo-order",
            revision,
            "--",
        ];
        graph_args.extend(names.iter().map(String::as_str));
        let graph = string(&run(root, &graph_args)?);
        let included: HashSet<_> = rows.iter().map(|r| r.commit.id.as_str()).collect();
        let mut ancestors = HashMap::<&str, Vec<&str>>::new();
        let mut edges = HashMap::new();
        for line in graph.lines().rev() {
            let mut ids = line.split_whitespace();
            let Some(id) = ids.next() else { continue };
            let mut parents = Vec::new();
            for parent in ids {
                if let Some(nodes) = ancestors.get(parent) {
                    for &node in nodes {
                        if !parents.contains(&node) {
                            parents.push(node);
                        }
                    }
                }
            }
            if included.contains(id) {
                edges.insert(id, parents);
                ancestors.insert(id, vec![id]);
            } else {
                ancestors.insert(id, parents);
            }
        }
        for row in &mut rows {
            row.commit.parents = edges
                .remove(row.commit.id.as_str())
                .unwrap_or_default()
                .into_iter()
                .map(str::to_owned)
                .collect();
        }
        rows = rows.into_iter().skip(skip).collect();
    }
    Ok(rows)
}
