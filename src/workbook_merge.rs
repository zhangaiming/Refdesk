mod package;
#[cfg(test)]
mod tests;

use crate::git::{self, ConflictStages};
use anyhow::{Context, Result, ensure};
use package::{Book, Sheet};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Value {
    Text(String),
    Number(String),
    Boolean(bool),
    Date(String),
    Error(String),
    Formula(String),
}

impl Value {
    fn number(text: &str) -> Result<Self> {
        let number: f64 = text.parse().context("单元格数值无效")?;
        ensure!(number.is_finite(), "单元格数值无效");
        Ok(Self::Number(if number == 0.0 {
            "0".to_owned()
        } else {
            number.to_string()
        }))
    }

    fn normalize(&mut self) -> Result<()> {
        if let Self::Number(text) = self {
            *self = Self::number(text)?;
        }
        Ok(())
    }
}

type Row = BTreeMap<String, Value>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RowId {
    Position(u32),
    Key(Value),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeyLayout {
    header: u32,
    start: u32,
    key: String,
    fields: BTreeMap<String, String>,
}

#[derive(Debug)]
struct Rows {
    values: BTreeMap<RowId, Row>,
    order: Vec<RowId>,
    positions: BTreeMap<RowId, u32>,
}

impl Rows {
    fn from_sheet(sheet: Option<&Sheet>, layout: Option<&KeyLayout>) -> Result<Self> {
        let mut rows = Self {
            values: BTreeMap::new(),
            order: Vec::new(),
            positions: BTreeMap::new(),
        };
        for (number, row) in sheet.into_iter().flat_map(|sheet| &sheet.values) {
            let id = if let Some(key) = layout.filter(|key| *number >= key.start) {
                let value = row
                    .get(&key.key)
                    .filter(|value| match value {
                        Value::Text(text) => !text.is_empty(),
                        Value::Number(_) => true,
                        _ => false,
                    })
                    .context("数据行缺少有效主键")?;
                RowId::Key(value.clone())
            } else {
                RowId::Position(*number)
            };
            ensure!(
                rows.values.insert(id.clone(), row.clone()).is_none(),
                "存在重复主键"
            );
            rows.positions.insert(id.clone(), *number);
            rows.order.push(id);
        }
        Ok(rows)
    }
}

impl Sheet {
    fn is_luban(&self) -> bool {
        self.values.values().take(8).any(|row| {
            row.values().take(4).any(|value| {
                matches!(value, Value::Text(text) if matches!(text.as_str(), "##var" | "##column#var"))
            })
        })
    }

    fn key_layout(&self) -> Option<KeyLayout> {
        if let Some((number, header)) = self.values.first_key_value()
            && matches!(header.get("A"), Some(Value::Text(text)) if text == "##column#var")
        {
            let start = self.values.range(number + 1..).find_map(|(row, values)| {
                matches!(values.get("A"), Some(Value::Text(key)) if !key.is_empty() && !key.starts_with("##"))
                    .then_some(*row)
            })?;
            return Some(KeyLayout {
                header: *number,
                start,
                key: "A".into(),
                fields: header
                    .iter()
                    .filter_map(|(column, value)| match value {
                        Value::Text(label) => Some((column.clone(), label.clone())),
                        _ => None,
                    })
                    .collect(),
            });
        }
        const MARKERS: &[&str] = &[
            "##var",
            "##type",
            "##group",
            "##desc",
            "##comment",
            "##ref",
            "##def",
            "##",
        ];
        let marker = |row: &Row| match row.get("A") {
            Some(Value::Text(text)) => MARKERS.iter().copied().find(|item| item == text),
            _ => None,
        };
        let headers: Vec<_> = self
            .values
            .iter()
            .take_while(|(number, row)| {
                marker(row).is_some_and(|value| value != "##" || **number <= 4)
            })
            .collect();
        if !headers.iter().any(|(_, row)| marker(row) == Some("##type")) {
            return None;
        }
        let [(header, names)] = headers
            .iter()
            .copied()
            .filter(|(_, row)| marker(row) == Some("##var"))
            .collect::<Vec<_>>()[..]
        else {
            return None;
        };
        let fields: BTreeMap<_, _> = names
            .iter()
            .filter_map(|(column, value)| {
                if let Value::Text(name) = value
                    && column != "A"
                {
                    return Some((column.clone(), name.clone()));
                }
                None
            })
            .collect();
        let key = ["id", "Id", "ID", "TID"].into_iter().find_map(|name| {
            let mut matching = fields.iter().filter(|(_, field)| *field == name);
            let (column, _) = matching.next()?;
            matching.next().is_none().then(|| column.clone())
        })?;
        Some(KeyLayout {
            header: *header,
            start: headers.last()?.0 + 1,
            key,
            fields,
        })
    }
}

#[derive(Clone, Debug)]
enum Target {
    Row(RowId),
    Cell(RowId, String),
}

#[derive(Debug)]
pub(crate) struct Conflict {
    sheet: usize,
    target: Target,
    pub(crate) location: String,
    pub(crate) texts: [String; 3],
}

struct SheetMerge {
    name: String,
    layout: Option<KeyLayout>,
    sources: [Rows; 3],
    merged: BTreeMap<RowId, Row>,
}

pub(crate) fn supported_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["xlsx", "xlsm"]
                .iter()
                .any(|kind| extension.eq_ignore_ascii_case(kind))
        })
}

pub(crate) struct Merge {
    path: String,
    stages: ConflictStages,
    original: Option<Vec<u8>>,
    templates: [Book; 2],
    sheets: Vec<SheetMerge>,
    pub(crate) conflicts: Vec<Conflict>,
    pub(crate) coordinates: Vec<String>,
}

fn text<T: Serialize>(value: Option<&T>) -> String {
    serde_json::to_string(&value).expect("semantic values are serializable")
}

fn three_way<T: PartialEq>([base, ours, theirs]: [Option<&T>; 3]) -> Option<Option<&T>> {
    if ours == theirs || base == theirs {
        Some(ours)
    } else if base == ours {
        Some(theirs)
    } else {
        None
    }
}

fn row_label(id: &RowId) -> String {
    match id {
        RowId::Position(row) => format!("第 {row} 行"),
        RowId::Key(Value::Text(key) | Value::Number(key)) => format!("主键 {key}"),
        RowId::Key(value) => text(Some(value)),
    }
}

fn merge_rows(
    index: usize,
    name: &str,
    layout: Option<&KeyLayout>,
    sources: &[Rows; 3],
    conflicts: &mut Vec<Conflict>,
) -> BTreeMap<RowId, Row> {
    let mut result = BTreeMap::new();
    let ids: BTreeSet<_> = sources.iter().flat_map(|rows| rows.values.keys()).collect();
    for id in ids {
        let rows = sources.each_ref().map(|side| side.values.get(id));
        if let Some(row) = three_way(rows) {
            if let Some(row) = row {
                result.insert(id.clone(), row.clone());
            }
            continue;
        }
        let location = format!("{name} / {}", row_label(id));
        let [base, Some(ours), Some(theirs)] = rows else {
            conflicts.push(Conflict {
                sheet: index,
                target: Target::Row(id.clone()),
                location,
                texts: rows.map(text),
            });
            continue;
        };
        let columns: BTreeSet<_> = base
            .into_iter()
            .chain([ours, theirs])
            .flat_map(Row::keys)
            .collect();
        let mut row = Row::new();
        for column in columns {
            let versions = rows.map(|row| row.and_then(|row| row.get(column)));
            if let Some(value) = three_way(versions) {
                if let Some(value) = value {
                    row.insert(column.clone(), value.clone());
                }
            } else {
                let field = layout
                    .and_then(|layout| layout.fields.get(column))
                    .unwrap_or(column);
                conflicts.push(Conflict {
                    sheet: index,
                    target: Target::Cell(id.clone(), column.clone()),
                    location: format!("{location} / {field}（{column}）"),
                    texts: versions.map(text),
                });
            }
        }
        result.insert(id.clone(), row);
    }
    result
}

fn worktree_contents(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(info) => {
            ensure!(
                info.is_file() && !info.is_symlink(),
                "工作树路径已被其他类型的文件占用"
            );
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take(git::MAX_MERGE_WORKBOOK_BYTES + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 <= git::MAX_MERGE_WORKBOOK_BYTES,
                "工作簿超过合并大小上限"
            );
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Merge {
    pub(crate) fn open(root: &Path, path: String, stages: ConflictStages) -> Result<Self> {
        let file = git::verify_conflict(root, &path, &stages)?;
        ensure!(stages.workbook(), "合并工作簿需要 ours 和 theirs 文件版本");
        let original = worktree_contents(&file)?;
        let [base, ours, theirs] = git::conflict_blobs(root, &stages)?;
        let base = base
            .map(Book::parse)
            .transpose()
            .context("无法读取 Base 工作簿")?;
        let ours = Book::parse(ours.context("索引中缺少 Ours")?).context("无法读取 Ours 工作簿")?;
        let theirs =
            Book::parse(theirs.context("索引中缺少 Theirs")?).context("无法读取 Theirs 工作簿")?;
        let books = [base.as_ref(), Some(&ours), Some(&theirs)];
        let names: BTreeSet<_> = ours.sheets.keys().collect();
        ensure!(
            books
                .iter()
                .flatten()
                .all(|book| book.sheets.keys().eq(names.iter().copied())),
            "各版本的工作表名称不同，无法在两侧格式中完整保存"
        );
        ensure!(
            ours.sheets
                .values()
                .chain(theirs.sheets.values())
                .any(Sheet::is_luban),
            "未识别到 Luban 工作表（##var 或 ##column#var）"
        );
        let mut sheets = Vec::new();
        let mut conflicts = Vec::new();
        let mut coordinates = Vec::new();
        for name in names {
            let versions = books.map(|book| book.and_then(|book| book.sheets.get(name)));
            let layout = ours.sheets[name].key_layout().filter(|layout| {
                versions
                    .iter()
                    .flatten()
                    .all(|sheet| sheet.key_layout().as_ref() == Some(layout))
            });
            let read = |layout| -> Result<_> {
                let [base, ours, theirs] = versions;
                Ok([
                    Rows::from_sheet(base, layout)?,
                    Rows::from_sheet(ours, layout)?,
                    Rows::from_sheet(theirs, layout)?,
                ])
            };
            let (layout, sources) = match layout.as_ref().and_then(|key| read(Some(key)).ok()) {
                Some(rows) => (layout, rows),
                None => {
                    coordinates.push(name.clone());
                    (None, read(None)?)
                }
            };
            let merged = merge_rows(
                sheets.len(),
                name,
                layout.as_ref(),
                &sources,
                &mut conflicts,
            );
            sheets.push(SheetMerge {
                name: name.clone(),
                layout,
                sources,
                merged,
            });
        }
        Ok(Self {
            path,
            stages,
            original,
            templates: [ours, theirs],
            sheets,
            conflicts,
            coordinates,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormatSource {
    Ours,
    Theirs,
}

impl FormatSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ours => "Ours 格式（索引第 2 阶段）",
            Self::Theirs => "Theirs 格式（索引第 3 阶段）",
        }
    }
}

pub(crate) struct Save {
    pub(crate) merge: Arc<Merge>,
    pub(crate) resolutions: Vec<String>,
    pub(crate) format: FormatSource,
}

impl std::fmt::Debug for Save {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkbookMergeSave")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

struct OutputRow {
    values: Row,
    template_row: Option<u32>,
}

struct OutputSheet {
    rows: BTreeMap<u32, OutputRow>,
    moves_rows: bool,
}

fn layout_rows(
    sheet: &SheetMerge,
    mut merged: BTreeMap<RowId, Row>,
    template: usize,
) -> Result<OutputSheet> {
    let source = &sheet.sources[template];
    let other = &sheet.sources[if template == 1 { 2 } else { 1 }];
    let mut rows = BTreeMap::new();
    merged.retain(|id, row| {
        if let RowId::Position(number) = id {
            if !row.is_empty() {
                rows.insert(
                    *number,
                    OutputRow {
                        values: std::mem::take(row),
                        template_row: Some(*number),
                    },
                );
            }
            false
        } else {
            true
        }
    });
    let mut moves_rows = false;
    if let Some(layout) = &sheet.layout {
        let original: Vec<_> = source
            .order
            .iter()
            .filter(|id| matches!(id, RowId::Key(_)))
            .collect();
        let mut before = BTreeMap::<&RowId, Vec<&RowId>>::new();
        let mut anchor = None;
        for id in other
            .order
            .iter()
            .rev()
            .filter(|id| matches!(id, RowId::Key(_)))
        {
            if !merged.contains_key(id) {
                continue;
            }
            if source.positions.contains_key(id) {
                anchor = Some(id);
            } else if let Some(anchor) = anchor {
                before.entry(anchor).or_default().push(id);
            }
        }
        let mut order = Vec::new();
        let mut used = BTreeSet::new();
        for id in original
            .iter()
            .copied()
            .filter(|id| merged.contains_key(*id))
        {
            order.extend(before.remove(id).into_iter().flatten().rev());
            order.push(id);
        }
        used.extend(order.iter().copied());
        order.extend(
            other
                .order
                .iter()
                .filter(|id| merged.contains_key(*id) && !used.contains(*id)),
        );
        ensure!(order.len() == merged.len(), "合并结果缺少主键行");
        moves_rows = order != original;
        // A new record can reuse the nearest data row's formatting.
        let mut next_template = Vec::with_capacity(order.len());
        let mut next = None;
        for id in order.iter().rev() {
            next = source.positions.get(*id).copied().or(next);
            next_template.push(next);
        }
        let mut previous = None;
        for (offset, (id, following)) in order
            .into_iter()
            .zip(next_template.into_iter().rev())
            .enumerate()
        {
            let number = if moves_rows {
                layout.start + u32::try_from(offset)?
            } else {
                source.positions[id]
            };
            let own_row = source.positions.get(id).copied();
            let template_row = own_row.or(previous).or(following);
            previous = own_row.or(previous);
            let values = merged.remove(id).context("合并结果存在重复行")?;
            ensure!(
                matches!(id, RowId::Key(key) if values.get(&layout.key) == Some(key)),
                "不能在合并编辑器中修改主键"
            );
            rows.insert(
                number,
                OutputRow {
                    values,
                    template_row,
                },
            );
        }
    }
    Ok(OutputSheet { rows, moves_rows })
}

impl Save {
    pub(crate) fn path(&self) -> &str {
        &self.merge.path
    }

    fn render(&self) -> Result<Vec<u8>> {
        let mut results: Vec<_> = self
            .merge
            .sheets
            .iter()
            .map(|sheet| sheet.merged.clone())
            .collect();
        ensure!(
            self.merge.conflicts.len() == self.resolutions.len(),
            "仍有未解决的冲突"
        );
        for (conflict, edit) in self.merge.conflicts.iter().zip(&self.resolutions) {
            let rows = &mut results[conflict.sheet];
            let mut apply = || -> Result<()> {
                match &conflict.target {
                    Target::Row(id) => {
                        if let Some(mut row) = serde_json::from_str::<Option<Row>>(edit)? {
                            for value in row.values_mut() {
                                value.normalize()?;
                            }
                            rows.insert(id.clone(), row);
                        } else {
                            rows.remove(id);
                        }
                    }
                    Target::Cell(id, column) => {
                        let row = rows.get_mut(id).context("合并结果缺少冲突行")?;
                        if let Some(mut value) = serde_json::from_str::<Option<Value>>(edit)? {
                            value.normalize()?;
                            row.insert(column.clone(), value);
                        } else {
                            row.remove(column);
                        }
                    }
                }
                Ok(())
            };
            apply().with_context(|| format!("无法读取 {} 的结果文本", conflict.location))?;
        }
        let template = usize::from(self.format == FormatSource::Theirs);
        let output = self
            .merge
            .sheets
            .iter()
            .zip(results)
            .map(|(sheet, rows)| Ok((sheet.name.clone(), layout_rows(sheet, rows, template + 1)?)))
            .collect::<Result<_>>()?;
        self.merge.templates[template].render(output)
    }

    pub(crate) fn execute(&self, root: &Path) -> Result<String> {
        let output = self.render()?;
        let file: PathBuf = git::verify_conflict(root, &self.merge.path, &self.merge.stages)?;
        ensure!(
            worktree_contents(&file)? == self.merge.original,
            "工作树文件已变化，请重新打开合并"
        );
        let mut temporary =
            tempfile::NamedTempFile::new_in(file.parent().context("缺少工作簿目录")?)?;
        temporary.write_all(&output)?;
        if let Ok(metadata) = std::fs::metadata(&file) {
            temporary
                .as_file()
                .set_permissions(metadata.permissions())?;
        }
        temporary.as_file().sync_all()?;
        git::verify_conflict(root, &self.merge.path, &self.merge.stages)?;
        ensure!(
            worktree_contents(&file)? == self.merge.original,
            "工作树文件已变化，请重新打开合并"
        );
        temporary.persist(file)?;
        Ok("已保存合并工作簿，确认后可暂存解决结果".into())
    }
}
