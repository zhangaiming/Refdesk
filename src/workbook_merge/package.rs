use super::{OutputSheet, Row, Value, git};
use anyhow::{Context, Result, bail, ensure};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io::{Cursor, Read};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MAX_XML_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ROWS: u32 = 1_048_576;
const MAX_COLUMNS: u32 = 16_384;

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;

pub(super) struct Book {
    bytes: Vec<u8>,
    pub(super) sheets: BTreeMap<String, Sheet>,
    can_move_rows: bool,
}

pub(super) struct Sheet {
    part: String,
    index: usize,
    pub(super) values: BTreeMap<u32, Row>,
}

fn is(node: Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name((MAIN, name))
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|node| is(*node, name))
}

fn xml(archive: &mut Archive<'_>, part: &str, budget: &mut u64) -> Result<String> {
    let file = archive.by_name(part)?;
    ensure!(file.size() <= *budget, "工作簿 XML 超过大小上限");
    let mut data = String::new();
    file.take(*budget + 1).read_to_string(&mut data)?;
    *budget = budget
        .checked_sub(data.len() as u64)
        .context("工作簿 XML 超过大小上限")?;
    Ok(data)
}

fn rich_text(node: Node<'_, '_>) -> String {
    node.children()
        .flat_map(|part| {
            if is(part, "t") {
                Some(part)
            } else if is(part, "r") {
                child(part, "t")
            } else {
                None
            }
        })
        .filter_map(|text| text.text())
        .collect()
}

fn column_number(column: &str) -> Result<u32> {
    ensure!(
        !column.is_empty() && column.len() <= 3,
        "无效的 Excel 列 {column}"
    );
    let mut number = 0;
    for letter in column.bytes() {
        ensure!(letter.is_ascii_uppercase(), "无效的 Excel 列 {column}");
        number = number * 26 + u32::from(letter - b'A' + 1);
    }
    ensure!(number <= MAX_COLUMNS, "Excel 列超出范围");
    Ok(number)
}

fn address<'a>(cell: Node<'a, '_>, number: u32) -> Result<&'a str> {
    let address = cell.attribute("r").context("缺少 Excel 单元格坐标")?;
    let split = address
        .find(|ch: char| ch.is_ascii_digit())
        .context("无效的 Excel 单元格坐标")?;
    let (column, row) = address.split_at(split);
    ensure!(row.parse::<u32>()? == number, "单元格坐标与行不一致");
    column_number(column)?;
    Ok(column)
}

fn row_number(node: Node<'_, '_>) -> Result<u32> {
    let number: u32 = node.attribute("r").context("缺少 Excel 行号")?.parse()?;
    ensure!((1..=MAX_ROWS).contains(&number), "Excel 行超出范围");
    Ok(number)
}

fn cell_value(cell: Node<'_, '_>, strings: &[String]) -> Result<Option<Value>> {
    if let Some(formula) = child(cell, "f") {
        ensure!(
            formula.attributes().len() == 0 && formula.text().is_some(),
            "工作簿包含共享、数组或动态公式"
        );
        return Ok(formula.text().map(|value| Value::Formula(value.to_owned())));
    }
    let kind = cell.attribute("t").unwrap_or("n");
    if kind == "inlineStr" {
        return Ok(child(cell, "is").map(|node| Value::Text(rich_text(node))));
    }
    let Some(value) = child(cell, "v").and_then(|node| node.text()) else {
        return Ok(None);
    };
    Ok(Some(match kind {
        "s" => Value::Text(
            strings
                .get(value.parse::<usize>()?)
                .context("共享字符串索引无效")?
                .clone(),
        ),
        "str" => Value::Text(value.to_owned()),
        "n" => Value::number(value)?,
        "b" if matches!(value, "0" | "1") => Value::Boolean(value == "1"),
        "d" => Value::Date(value.to_owned()),
        "e" => Value::Error(value.to_owned()),
        _ => bail!("不支持的 Excel 单元格类型 {kind}"),
    }))
}

fn sheet_values(document: &Document<'_>, strings: &[String]) -> Result<BTreeMap<u32, Row>> {
    let data = child(document.root_element(), "sheetData").context("工作表缺少 sheetData")?;
    let mut rows = BTreeMap::new();
    let mut seen_rows = BTreeSet::new();
    for row in data.children().filter(|node| is(*node, "row")) {
        let number = row_number(row)?;
        let mut values = Row::new();
        let mut seen = BTreeSet::new();
        ensure!(seen_rows.insert(number), "重复的 Excel 行 {number}");
        for cell in row.children().filter(|node| is(*node, "c")) {
            let column = address(cell, number)?;
            ensure!(seen.insert(column), "重复的 Excel 单元格 {column}{number}");
            if let Some(value) = cell_value(cell, strings)? {
                values.insert(column.to_owned(), value);
            }
        }
        if !values.is_empty() {
            rows.insert(number, values);
        }
    }
    Ok(rows)
}

impl Book {
    pub(super) fn parse(bytes: Vec<u8>) -> Result<Self> {
        let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice()))
            .context("文件不是可读取的 OOXML 工作簿")?;
        let mut budget = MAX_XML_BYTES;
        let book = xml(&mut archive, "xl/workbook.xml", &mut budget)?;
        let book = Document::parse(&book)?;
        let workbook = book.root_element();
        let relationships = xml(&mut archive, "xl/_rels/workbook.xml.rels", &mut budget)?;
        let relationships = Document::parse(&relationships)?;
        let targets: BTreeMap<_, _> = relationships
            .root_element()
            .children()
            .filter(|node| node.attribute("TargetMode") != Some("External"))
            .filter_map(|node| {
                Some((
                    node.attribute("Id")?,
                    (node.attribute("Type")?, node.attribute("Target")?),
                ))
            })
            .collect();
        let strings = if archive.index_for_name("xl/sharedStrings.xml").is_some() {
            let xml = xml(&mut archive, "xl/sharedStrings.xml", &mut budget)?;
            Document::parse(&xml)?
                .root_element()
                .children()
                .filter(|node| is(*node, "si"))
                .map(rich_text)
                .collect()
        } else {
            Vec::new()
        };
        let nodes = child(workbook, "sheets").context("工作簿缺少工作表列表")?;
        let mut sheets = BTreeMap::new();
        let mut parts = BTreeSet::new();
        let mut can_move_rows = !archive.file_names().any(|name| {
            [
                "xl/drawings/",
                "xl/charts/",
                "xl/tables/",
                "xl/pivot",
                "xl/comments",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        }) && child(workbook, "definedNames").is_none_or(|names| {
            names
                .children()
                .filter(Node::is_element)
                .all(is_named_filter)
        });
        for (index, node) in nodes
            .children()
            .filter(|node| is(*node, "sheet"))
            .enumerate()
        {
            let name = node.attribute("name").context("工作表缺少名称")?;
            let id = node.attribute((REL, "id")).context("工作表缺少关系 ID")?;
            let &(kind, target) = targets.get(id).context("找不到工作表关系")?;
            // Preserve non-worksheet parts from the selected package as-is.
            if kind != format!("{REL}/worksheet") {
                continue;
            }
            let part = if let Some(absolute) = target.strip_prefix('/') {
                absolute.to_owned()
            } else {
                format!("xl/{target}")
            };
            ensure!(parts.insert(part.clone()), "存在重复工作表部件");
            let raw = xml(&mut archive, &part, &mut budget)?;
            let document = Document::parse(&raw)?;
            let values =
                sheet_values(&document, &strings).with_context(|| format!("工作表 {name}"))?;
            can_move_rows &= !values
                .values()
                .flat_map(Row::values)
                .any(|value| matches!(value, Value::Formula(_)));
            ensure!(
                sheets
                    .insert(
                        name.to_owned(),
                        Sheet {
                            part,
                            index,
                            values
                        }
                    )
                    .is_none(),
                "存在同名工作表"
            );
        }
        ensure!(!sheets.is_empty(), "工作簿没有可合并的工作表");
        drop(archive);
        Ok(Self {
            bytes,
            sheets,
            can_move_rows,
        })
    }

    pub(super) fn render(&self, output: BTreeMap<String, OutputSheet>) -> Result<Vec<u8>> {
        let mut source = ZipArchive::new(Cursor::new(self.bytes.as_slice()))?;
        let mut patches = BTreeMap::new();
        let mut filters = BTreeMap::new();
        let mut budget = MAX_XML_BYTES;
        let has_chain = source.index_for_name("xl/calcChain.xml").is_some();
        ensure!(
            !source
                .file_names()
                .any(|name| name.starts_with("_xmlsignatures/")),
            "数字签名工作簿无法安全改写"
        );
        for (name, result) in &output {
            let sheet = &self.sheets[name];
            if sheet
                .values
                .iter()
                .eq(result.rows.iter().map(|(r, row)| (r, &row.values)))
            {
                continue;
            }
            let raw = xml(&mut source, &sheet.part, &mut budget)?;
            let patch = render_sheet(&raw, sheet, result, self.can_move_rows, has_chain)
                .with_context(|| format!("工作表 {name}"))?;
            patches.insert(sheet.part.as_str(), patch.xml);
            if let Some(filter) = patch.filter {
                filters.insert(sheet.index, (name.as_str(), filter));
            }
        }
        if patches.is_empty() {
            return Ok(self.bytes.clone());
        }
        if !filters.is_empty() {
            let raw = xml(&mut source, "xl/workbook.xml", &mut budget)?;
            if let Some(workbook) = resize_named_filters(&raw, &filters)? {
                patches.insert("xl/workbook.xml", workbook);
            }
        }
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..source.len() {
            let entry = source.by_index_raw(index)?;
            if let Some(bytes) = patches.get(entry.name()) {
                use std::io::Write as _;
                archive.start_file(
                    entry.name(),
                    SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )?;
                archive.write_all(bytes.as_bytes())?;
            } else {
                archive.raw_copy_file(entry)?;
            }
        }
        let result = archive.finish()?.into_inner();
        ensure!(
            result.len() as u64 <= git::MAX_MERGE_WORKBOOK_BYTES,
            "合并结果超过工作簿大小上限"
        );
        let reopened = Self::parse(result.clone()).context("合并后的工作簿无法重新读取")?;
        ensure!(
            output.iter().all(|(name, expected)| {
                reopened.sheets.get(name).is_some_and(|sheet| {
                    sheet.values.iter().eq(expected
                        .rows
                        .iter()
                        .map(|(number, row)| (number, &row.values)))
                })
            }),
            "保存后的工作簿内容与合并结果不一致"
        );
        Ok(result)
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\r', "&#13;")
}

fn valid_xml(text: &str) -> bool {
    text.chars().all(|ch| matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
}

fn name(node: Node<'_, '_>, raw: &str) -> String {
    let start = &raw[node.range().start + 1..];
    start
        .split(|ch: char| ch.is_ascii_whitespace() || ch == '/' || ch == '>')
        .next()
        .expect("XML element has a name")
        .to_owned()
}

fn attributes(output: &mut String, node: Node<'_, '_>, except: &[&str]) -> Result<()> {
    if let Some(parent) = node.parent_element() {
        for ns in node
            .namespaces()
            .filter(|ns| parent.lookup_namespace_uri(ns.name()) != Some(ns.uri()))
        {
            let suffix = ns
                .name()
                .map_or(String::new(), |prefix| format!(":{prefix}"));
            write!(output, " xmlns{suffix}=\"{}\"", escaped(ns.uri()))?;
        }
    }
    for attr in node
        .attributes()
        .filter(|attr| !except.contains(&attr.name()))
    {
        let prefix = attr
            .namespace()
            .map(|ns| node.lookup_prefix(ns).context("无法保留 XML 属性命名空间"))
            .transpose()?;
        write!(
            output,
            " {}{}=\"{}\"",
            prefix.map_or(String::new(), |prefix| format!("{prefix}:")),
            attr.name(),
            escaped(attr.value())
        )?;
    }
    Ok(())
}

fn replace_attribute(
    raw: &str,
    node: Node<'_, '_>,
    attribute: &str,
    value: &str,
) -> Result<String> {
    let attr = node
        .attribute_node(attribute)
        .context("XML 部件缺少所需属性")?;
    let range = node.range();
    let tail = &raw[attr.position()..range.end];
    let quoted = tail.find(['"', '\'']).context("XML 属性缺少引号")?;
    let start = attr.position() + quoted + 1;
    let quote = char::from(tail.as_bytes()[quoted]);
    let end = start
        + raw[start..range.end]
            .find(quote)
            .context("XML 属性缺少结束引号")?;
    Ok(format!(
        "{}{}{}",
        &raw[range.start..start],
        escaped(value),
        &raw[end..range.end]
    ))
}

fn resized_filter(reference: &str, old_bottom: u32, new_bottom: u32) -> Result<String> {
    let split = |cell: &str| -> Result<usize> {
        let at = cell
            .find(|ch: char| ch.is_ascii_digit())
            .context("自动筛选范围不可识别")?;
        column_number(&cell[..at])?;
        Ok(at)
    };
    let (first, last) = reference.split_once(':').context("自动筛选范围不可识别")?;
    let first_row: u32 = first[split(first)?..].parse()?;
    let (last_col, last_row) = last.split_at(split(last)?);
    let last_row: u32 = last_row.parse()?;
    ensure!(
        last_row == old_bottom,
        "自动筛选范围与源数据末行不同，无法安全调整"
    );
    Ok(format!("{first}:{last_col}{}", new_bottom.max(first_row)))
}

struct FilterRange {
    before: String,
    after: String,
}

fn is_named_filter(node: Node<'_, '_>) -> bool {
    is(node, "definedName") && node.attribute("name") == Some("_xlnm._FilterDatabase")
}

fn resize_named_filters(
    raw: &str,
    filters: &BTreeMap<usize, (&str, FilterRange)>,
) -> Result<Option<String>> {
    let document = Document::parse(raw)?;
    let Some(names) = child(document.root_element(), "definedNames") else {
        return Ok(None);
    };
    let mut replacements = Vec::new();
    for node in names.children().filter(|node| is_named_filter(*node)) {
        let index: usize = node
            .attribute("localSheetId")
            .context("自动筛选缺少工作表索引")?
            .parse()?;
        let Some((sheet, filter)) = filters.get(&index) else {
            continue;
        };
        let value = node
            .first_child()
            .filter(Node::is_text)
            .context("自动筛选缺少定义范围")?;
        let (owner, address) = value
            .text()
            .and_then(|text| text.rsplit_once('!'))
            .context("自动筛选定义范围不可识别")?;
        let quoted = format!("'{}'", sheet.replace('\'', "''"));
        ensure!(
            (owner == *sheet || owner == quoted) && address.replace('$', "") == filter.before,
            "自动筛选的工作表范围与工作簿定义不同"
        );
        let start_of_row = |address: &str| {
            address
                .rfind(|ch: char| !ch.is_ascii_digit())
                .map_or(0, |last| last + 1)
        };
        let last_row = &filter.after[start_of_row(&filter.after)..];
        replacements.push((
            value.range(),
            escaped(&format!(
                "{owner}!{}{last_row}",
                &address[..start_of_row(address)]
            )),
        ));
    }
    Ok((!replacements.is_empty()).then(|| replace_ranges(raw, replacements)))
}

fn render_cell(
    output: &mut String,
    prefix: &str,
    address: &str,
    style: Option<&str>,
    value: Option<&Value>,
) -> Result<()> {
    write!(output, "<{prefix}c r=\"{address}\"")?;
    if let Some(style) = style {
        write!(output, " s=\"{}\"", escaped(style))?;
    }
    let Some(value) = value else {
        output.push_str("/>");
        return Ok(());
    };
    let (kind, tag, value) = match value {
        Value::Text(value) => {
            ensure!(
                value.encode_utf16().count() <= 32767 && valid_xml(value),
                "文本超出 Excel 单元格限制"
            );
            write!(
                output,
                " t=\"inlineStr\"><{prefix}is><{prefix}t xml:space=\"preserve\">{}</{prefix}t></{prefix}is></{prefix}c>",
                escaped(value)
            )?;
            return Ok(());
        }
        Value::Number(value) => {
            ensure!(
                value.parse::<f64>().is_ok_and(f64::is_finite),
                "请输入有效的数值"
            );
            ("n", "v", value.as_str())
        }
        Value::Boolean(value) => ("b", "v", if *value { "1" } else { "0" }),
        Value::Date(value) => ("d", "v", value.as_str()),
        Value::Error(value) => ("e", "v", value.as_str()),
        Value::Formula(value) => ("n", "f", value.as_str()),
    };
    ensure!(!value.is_empty() && valid_xml(value), "无效的单元格内容");
    write!(
        output,
        " t=\"{kind}\"><{prefix}{tag}>{}</{prefix}{tag}></{prefix}c>",
        escaped(value)
    )?;
    Ok(())
}

struct SheetPatch {
    xml: String,
    filter: Option<FilterRange>,
}

fn render_sheet(
    raw: &str,
    sheet: &Sheet,
    result: &OutputSheet,
    can_move_rows: bool,
    has_chain: bool,
) -> Result<SheetPatch> {
    let document = Document::parse(raw)?;
    let root = document.root_element();
    let data = child(root, "sheetData").context("工作表缺少 sheetData")?;
    let row_nodes = data
        .children()
        .filter(|node| is(*node, "row"))
        .map(|row| Ok((row_number(row)?, row)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let range_sensitive = [
        "mergeCells",
        "conditionalFormatting",
        "dataValidations",
        "hyperlinks",
        "drawing",
        "legacyDrawing",
        "tableParts",
        "extLst",
        "rowBreaks",
    ];
    if result.moves_rows {
        ensure!(
            can_move_rows
                && !range_sensitive
                    .iter()
                    .any(|name| child(root, name).is_some()),
            "新增或删除数据行会改变公式或格式范围，无法安全调整此工作表"
        );
    }
    let formula_cells = |rows: &BTreeMap<u32, Row>| {
        rows.iter()
            .flat_map(|(number, row)| {
                row.iter().filter_map(move |(column, value)| match value {
                    Value::Formula(formula) => Some(((*number, column.clone()), formula.clone())),
                    _ => None,
                })
            })
            .collect::<BTreeMap<_, _>>()
    };
    let new_values = result
        .rows
        .iter()
        .map(|(number, row)| (*number, row.values.clone()))
        .collect();
    let formula_changed = formula_cells(&sheet.values) != formula_cells(&new_values);
    ensure!(
        !formula_changed || !(has_chain || result.moves_rows),
        "无法安全变更带计算链或移位的公式"
    );
    let data_name = name(data, raw);
    let prefix = data_name
        .split_once(':')
        .map_or(String::new(), |(prefix, _)| format!("{prefix}:"));
    let mut merged_data = format!("<{data_name}");
    attributes(&mut merged_data, data, &[])?;
    merged_data.push('>');
    let positions: BTreeSet<_> = row_nodes
        .keys()
        .chain(result.rows.keys())
        .copied()
        .collect();
    let mut upper = (0, 0);
    let mut lower = (MAX_COLUMNS, MAX_ROWS);
    for number in positions {
        let row = result.rows.get(&number);
        let source = match row {
            Some(row) => row
                .template_row
                .and_then(|number| row_nodes.get(&number).copied()),
            None if !result.moves_rows || !sheet.values.contains_key(&number) => {
                row_nodes.get(&number).copied()
            }
            None => None,
        };
        if source.is_none() && row.is_none() {
            continue;
        }
        ensure!(
            (1..=MAX_ROWS).contains(&number),
            "合并结果超过 Excel 行数上限"
        );
        let original_number = source.map(row_number).transpose()?.unwrap_or(number);
        let original_values = sheet.values.get(&original_number);
        let mut original_cells = BTreeMap::new();
        if let Some(source) = source {
            for cell in source.children().filter(|node| node.is_element()) {
                ensure!(is(cell, "c"), "工作表存在无法安全改写的行属性");
                original_cells.insert(address(cell, original_number)?, cell);
            }
        }
        let values = row.map(|row| &row.values);
        let columns: BTreeSet<_> = original_cells
            .keys()
            .copied()
            .chain(values.into_iter().flat_map(Row::keys).map(String::as_str))
            .collect();
        write!(merged_data, "<{prefix}row r=\"{number}\"")?;
        if let Some(source) = source {
            attributes(&mut merged_data, source, &["r", "spans"])?;
        }
        merged_data.push('>');
        let mut columns = columns
            .into_iter()
            .map(|column| Ok((column_number(column)?, column)))
            .collect::<Result<Vec<_>>>()?;
        columns.sort_unstable();
        for (ordinal, column) in columns {
            let cell = original_cells.get(column).copied();
            let value = values.and_then(|values| values.get(column));
            let prior = original_values.and_then(|values| values.get(column));
            let style = cell.and_then(|cell| cell.attribute("s"));
            if value == prior
                && let Some(cell) = cell
            {
                if number == original_number {
                    merged_data.push_str(&raw[cell.range()]);
                } else {
                    merged_data.push_str(&replace_attribute(
                        raw,
                        cell,
                        "r",
                        &format!("{column}{number}"),
                    )?);
                }
            } else if style.is_some() || value.is_some() {
                if let Some(cell) = cell {
                    ensure!(
                        cell.attributes()
                            .all(|attr| matches!(attr.name(), "r" | "t" | "s"))
                            && cell.children().filter(Node::is_element).all(|node| [
                                "v", "is", "f"
                            ]
                            .iter()
                            .any(|name| is(node, name))),
                        "单元格包含无法安全改写的元数据"
                    );
                }
                render_cell(
                    &mut merged_data,
                    &prefix,
                    &format!("{column}{number}"),
                    style,
                    value,
                )?;
            } else {
                continue;
            }
            lower.0 = lower.0.min(ordinal);
            lower.1 = lower.1.min(number);
            upper.0 = upper.0.max(ordinal);
            upper.1 = upper.1.max(number);
        }
        write!(merged_data, "</{prefix}row>")?;
    }
    write!(merged_data, "</{data_name}>")?;
    let mut replacements = vec![(data.range(), merged_data)];
    let old_bottom = sheet.values.last_key_value().map_or(0, |(row, _)| *row);
    let new_bottom = result.rows.last_key_value().map_or(0, |(row, _)| *row);
    let filter = if old_bottom != new_bottom
        && let Some(filter) = child(root, "autoFilter")
    {
        ensure!(
            child(filter, "sortState").is_none(),
            "无法安全调整带排序状态的自动筛选范围"
        );
        let reference = filter.attribute("ref").context("自动筛选缺少范围")?;
        let range = resized_filter(reference, old_bottom, new_bottom)?;
        replacements.push((
            filter.range(),
            replace_attribute(raw, filter, "ref", &range)?,
        ));
        Some(FilterRange {
            before: reference.to_owned(),
            after: range,
        })
    } else {
        None
    };
    if let Some(dimension) = child(root, "dimension") {
        let cell = |(mut column, row): (u32, u32)| {
            let mut letters = Vec::new();
            while column > 0 {
                column -= 1;
                letters.push(char::from(b'A' + (column % 26) as u8));
                column /= 26;
            }
            format!("{}{row}", letters.into_iter().rev().collect::<String>())
        };
        let range = if upper.0 == 0 {
            "A1".to_owned()
        } else if lower == upper {
            cell(lower)
        } else {
            format!("{}:{}", cell(lower), cell(upper))
        };
        replacements.push((
            dimension.range(),
            replace_attribute(raw, dimension, "ref", &range)?,
        ));
    }
    Ok(SheetPatch {
        xml: replace_ranges(raw, replacements),
        filter,
    })
}

fn replace_ranges(raw: &str, mut replacements: Vec<(std::ops::Range<usize>, String)>) -> String {
    replacements.sort_unstable_by_key(|(range, _)| range.start);
    let mut sheet = String::new();
    let mut offset = 0;
    for (range, replacement) in replacements {
        sheet.push_str(&raw[offset..range.start]);
        sheet.push_str(&replacement);
        offset = range.end;
    }
    sheet.push_str(&raw[offset..]);
    sheet
}
