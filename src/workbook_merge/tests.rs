use super::*;
use std::io::Cursor;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn workbook(columns: &[(&str, &str, &str)], style: &str) -> Result<Vec<u8>> {
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default();
    output.start_file("xl/workbook.xml", opts)?;
    let last = columns.len() + 2;
    write!(
        output,
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Luban" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">'Luban'!$B$2:$D${last}</definedName></definedNames></workbook>"#
    )?;
    output.start_file("xl/_rels/workbook.xml.rels", opts)?;
    output.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#)?;
    output.start_file("xl/styles.xml", opts)?;
    output.write_all(style.as_bytes())?;
    output.start_file("xl/worksheets/sheet1.xml", opts)?;
    let inline = |address: &str, value: &str| {
        format!(r#"<c r="{address}" t="inlineStr" s="1"><is><t>{value}</t></is></c>"#)
    };
    let mut rows = format!(
        r#"<row r="1">{}{}{}{}</row><row r="2">{}{}{}{}</row>"#,
        inline("A1", "##var"),
        inline("B1", "id"),
        inline("C1", "name"),
        inline("D1", "value"),
        inline("A2", "##type"),
        inline("B2", "int"),
        inline("C2", "string"),
        inline("D2", "int"),
    );
    for (index, (id, text, value)) in columns.iter().enumerate() {
        let r = index + 3;
        rows.push_str(&format!(
            r#"<row r="{r}" ht="24" customHeight="1"><c r="B{r}"><v>{id}</v></c>{}<c s="1" r="D{r}"><v>{value}</v></c></row>"#,
            inline(&format!("C{r}"), text),
        ));
    }
    write!(
        output,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:D{last}"/><cols><col min="3" max="3" width="{style}"/></cols><sheetData>{rows}</sheetData><autoFilter ref="B2:D{last}"/></worksheet>"#
    )?;
    Ok(output.finish()?.into_inner())
}

fn archive_part(bytes: &[u8], path: &str) -> Result<String> {
    let mut value = String::new();
    ZipArchive::new(Cursor::new(bytes))?
        .by_name(path)?
        .read_to_string(&mut value)?;
    Ok(value)
}

#[test]
fn luban_conflict_merges_keyed_edits_and_rows_with_either_template() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path();
    let git = |args: &[&str]| -> Result<bool> {
        Ok(git::fixture_command(root)
            .args(args)
            .output()?
            .status
            .success())
    };
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Fixture"],
        &["config", "user.email", "fixture@example.invalid"],
        &["config", "core.autocrlf", "false"],
    ] {
        assert!(git(args)?);
    }
    let path = "Luban 配置.xlsx";
    let worktree = root.join(path);
    let commit = |book, label| -> Result<()> {
        std::fs::write(&worktree, book)?;
        assert!(git(&["add", "--", path])?);
        assert!(git(&["commit", "-m", label])?);
        Ok(())
    };
    commit(
        workbook(&[("1", "base", "10"), ("2", "delete", "20")], "18")?,
        "base",
    )?;
    assert!(git(&["switch", "-c", "incoming"])?);
    commit(
        workbook(
            &[
                ("5", "incoming", "50"),
                ("1", "theirs", "55"),
                ("2", "delete", "20"),
            ],
            "48",
        )?,
        "theirs",
    )?;
    assert!(git(&["switch", "main"])?);
    commit(
        workbook(&[("1", "ours", "10"), ("3", "ours only", "30")], "32")?,
        "ours",
    )?;
    assert!(!git(&["merge", "incoming"])?);
    let stages = git::status(root)?.conflicts[path].clone();
    let merge = Arc::new(Merge::open(root, path.into(), stages.clone())?);
    assert!(merge.coordinates.is_empty());
    assert_eq!(merge.conflicts.len(), 1);
    assert!(merge.conflicts[0].location.contains("主键 1 / name"));
    assert_eq!(merge.conflicts[0].texts[0], r#"{"text":"base"}"#);
    for (format, width) in [(FormatSource::Ours, "32"), (FormatSource::Theirs, "48")] {
        let save = Save {
            merge: Arc::clone(&merge),
            resolutions: vec![r#"{"text":"文本 \" & < >\r\njoined"}"#.into()],
            format,
        };
        let bytes = save.render()?;
        let xml = archive_part(&bytes, "xl/worksheets/sheet1.xml")?;
        assert!(xml.contains(&format!(r#"width="{width}""#)));
        assert_eq!(archive_part(&bytes, "xl/styles.xml")?, width);
        assert!(xml.contains(r#"<dimension ref="A1:D5"/>"#));
        assert!(xml.contains(r#"<autoFilter ref="B2:D5"/>"#));
        assert!(archive_part(&bytes, "xl/workbook.xml")?.contains("!$B$2:$D$5"));
        let book = Book::parse(bytes)?;
        let rows = &book.sheets["Luban"].values;
        assert_eq!(rows[&3]["B"], Value::Number("5".into()));
        assert_eq!(rows[&4]["C"], Value::Text("文本 \" & < >\r\njoined".into()));
        assert_eq!(rows[&4]["D"], Value::Number("55".into()));
        assert_eq!(rows[&5]["C"], Value::Text("ours only".into()));
    }
    let save = Save {
        merge,
        resolutions: vec![r#"{"text":"resolved"}"#.into()],
        format: FormatSource::Theirs,
    };
    assert!(
        Save {
            merge: Arc::clone(&save.merge),
            resolutions: vec!["invalid".into()],
            format: save.format,
        }
        .execute(root)
        .is_err()
    );
    assert_eq!(worktree_contents(&worktree)?, save.merge.original);
    save.execute(root)?;
    let saved = std::fs::read(&worktree)?;
    assert!(save.execute(root).is_err());
    assert_eq!(std::fs::read(&worktree)?, saved);
    assert_eq!(git::status(root)?.conflicts[path], stages);
    git::Operation::Stage(vec![path.into()]).execute(root)?;
    assert!(git::status(root)?.conflicts.is_empty());
    Ok(())
}
