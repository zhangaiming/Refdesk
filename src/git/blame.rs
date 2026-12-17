use super::*;
use std::collections::HashMap;

pub(crate) fn blame_history(root: &Path, id: &str, path: &str) -> Result<Vec<PathCommit>> {
    let mut rows = path_log(root, id, path, false, 0)?;
    // --follow can omit a merge even when blame assigns the resolution to it.
    if rows.first().is_none_or(|row| row.commit.id != id) {
        let mut exact = path_log(root, id, "", true, 0)?
            .into_iter()
            .next()
            .filter(|row| row.commit.id == id)
            .context("无法定位追溯版本")?;
        exact.file_path = Some(path.to_owned());
        rows.insert(0, exact);
    }
    Ok(rows)
}

pub(crate) struct Attribution {
    pub id: String,
    pub author: String,
    pub date: String,
    pub summary: String,
    pub path: String,
}

pub(crate) struct Blame {
    pub lines: Vec<String>,
    pub syntax: Option<crate::syntax::Highlight>,
    pub owners: Vec<Option<usize>>,
    pub commits: Vec<Attribution>,
}

pub(crate) fn blame(
    root: &Path,
    path: &str,
    version: &Version,
    old_path: Option<&str>,
) -> Result<Blame> {
    let bytes = snapshot(root, version, path, false)?;
    ensure!(!bytes.contains(&0), "二进制文件不支持逐行追溯");
    ensure!(
        bytes.len() <= 8 * 1024 * 1024,
        "逐行追溯支持最多 8 MiB 的文件"
    );
    let text = std::str::from_utf8(&bytes).context("逐行追溯需要 UTF-8 文本")?;
    ensure!(text.lines().count() <= 100_000, "逐行追溯支持最多 10 万行");
    // Git counts LF-delimited rows. Keep embedded CR bytes from splitting syntax rows.
    let source = text.replace("\r\n", "\n").replace('\r', " ");
    let lines: Vec<_> = text
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect();
    let mut result = Blame {
        syntax: crate::syntax::highlight(Path::new(path), &source, || false),
        owners: vec![None; lines.len()],
        lines,
        commits: Vec::new(),
    };
    if bytes.is_empty() {
        return Ok(result);
    }
    let mut cmd = command(Some(root), true);
    cmd.args(["blame", "--incremental", "--no-textconv"]);
    let mut source = path;
    let mut contents;
    match version {
        Version::Head(id) | Version::Commit(id) => {
            ensure!(oid(id), "无效的提交标识");
            cmd.arg(id);
        }
        Version::Worktree | Version::ConflictWorktree | Version::Index => {
            let Some(head) = path_log_head(root)? else {
                return Ok(result);
            };
            if run(root, &["ls-tree", "-z", &head, "--", path])?.is_empty() {
                let Some(old) = old_path else {
                    return Ok(result);
                };
                safe_relative(old)?;
                source = old;
            }
            // Attribute the exact snapshot displayed, even when index and disk differ.
            contents = tempfile::NamedTempFile::new()?;
            contents.write_all(&bytes)?;
            cmd.arg("--contents").arg(contents.path());
        }
        _ => bail!("此版本不支持逐行追溯"),
    }
    let output = checked(cmd.args(["--", source]).output()?)?;
    result.assign(&string(&output))?;
    Ok(result)
}

impl Blame {
    fn assign(&mut self, data: &str) -> Result<()> {
        let mut records = data.lines();
        let mut known = HashMap::new();
        let mut remaining = self.lines.len();
        while let Some(header) = records.next() {
            let mut fields = header.split_whitespace();
            let id = fields
                .next()
                .filter(|id| oid(id))
                .context("无法读取追溯版本")?;
            let start = fields
                .nth(1)
                .context("缺少行号")?
                .parse::<usize>()?
                .checked_sub(1)
                .context("无效行号")?;
            let count = fields.next().context("缺少行数")?.parse::<usize>()?;
            let mut author = "";
            let mut date = String::new();
            let mut summary = "";
            let path = loop {
                let field = records.next().context("追溯记录不完整")?;
                if let Some(name) = field.strip_prefix("filename ") {
                    break name;
                }
                if let Some(value) = field.strip_prefix("author ") {
                    author = value;
                }
                if let Some(value) = field.strip_prefix("summary ") {
                    summary = value;
                }
                if let Some(value) = field.strip_prefix("author-time ")
                    && let Some(time) = chrono::DateTime::from_timestamp(value.parse()?, 0)
                {
                    date = time
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d")
                        .to_string();
                }
            };
            let owner = if id.bytes().all(|b| b == b'0') {
                None
            } else {
                Some(*known.entry(id).or_insert_with(|| {
                    self.commits.push(Attribution {
                        id: id.into(),
                        author: author.into(),
                        date,
                        summary: summary.into(),
                        path: path.into(),
                    });
                    self.commits.len() - 1
                }))
            };
            let end = start.checked_add(count).context("追溯行号超出范围")?;
            self.owners
                .get_mut(start..end)
                .context("追溯行数与文件不一致")?
                .fill(owner);
            remaining = remaining.checked_sub(count).context("追溯行数不正确")?;
        }
        ensure!(remaining == 0, "追溯结果不完整");
        Ok(())
    }
}
