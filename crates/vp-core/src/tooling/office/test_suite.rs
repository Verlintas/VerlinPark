use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn context(root: &Path) -> ToolContext {
        ToolContext {
            root: root.to_path_buf(),
            project_root: root.to_path_buf(),
            sandbox_root: root.join(".sandbox"),
            secret_roots: Vec::new(),
            network_allowed: false,
            home: root.join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        }
    }

    #[tokio::test]
    async fn oversized_office_container_is_rejected_before_parser_admission() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("large.docx");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_ARCHIVE_BYTES + 1).unwrap();
        let output = ReadDocument
            .execute(&context(dir.path()), json!({"path": "large.docx"}))
            .await
            .unwrap();
        assert!(output.content.contains("document exceeds"));
        assert_eq!(
            output.structured.as_ref().unwrap()["code"],
            "FILE_TOO_LARGE"
        );
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);
        for (name, contents) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    fn write_docx(path: &Path, document: &str) {
        write_zip(
            path,
            &[
                (
                    "[Content_Types].xml",
                    r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
                ),
                ("word/document.xml", document),
            ],
        );
    }

    const DOCX_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Project Title</w:t></w:r></w:p>
    <w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:t xml:space="preserve"> world &amp; friends</w:t></w:r></w:p>
    <w:tbl>
      <w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr>
      <w:tr><w:tc><w:p><w:r><w:t>Alpha</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>42</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
    <w:p><w:r><w:t>After table</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

    #[tokio::test]
    async fn extracts_docx_paragraphs_headings_and_tables_in_order() {
        let dir = TempDir::new().unwrap();
        write_docx(&dir.path().join("spec.docx"), DOCX_XML);
        let output = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "spec.docx", "include_tables": true}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(
            output.content.contains("# Project Title"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("Hello world & friends"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("| Name | Value |"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("| Alpha | 42 |"),
            "{}",
            output.content
        );
        let structured = output.structured.unwrap();
        assert_eq!(structured["format"], "docx");
        assert_eq!(structured["entries"], 4);
        assert_eq!(structured["tables"][0]["rows"][0][0], "Name");
        let heading = output
            .content
            .find("# Project Title")
            .expect("heading position");
        let paragraph = output
            .content
            .find("Hello world & friends")
            .expect("paragraph position");
        let table = output
            .content
            .find("| Name | Value |")
            .expect("table position");
        let after = output
            .content
            .find("After table")
            .expect("trailing paragraph position");
        assert!(heading < paragraph && paragraph < table && table < after);
    }

    #[tokio::test]
    async fn omits_docx_tables_when_requested() {
        let dir = TempDir::new().unwrap();
        write_docx(&dir.path().join("spec.docx"), DOCX_XML);
        let output = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "spec.docx", "include_tables": false}),
            )
            .await
            .unwrap();
        assert!(!output.is_error);
        assert!(
            !output.content.contains("| Name | Value |"),
            "{}",
            output.content
        );
        assert!(output.content.contains("table 1: 2 rows x 2 cols omitted"));
    }

    #[tokio::test]
    async fn truncates_docx_output_honestly() {
        let dir = TempDir::new().unwrap();
        let mut xml = String::from("<w:document xmlns:w=\"http://x\"><w:body>");
        for index in 0..50 {
            xml.push_str(&format!(
                "<w:p><w:r><w:t>paragraph {index} with some text</w:t></w:r></w:p>"
            ));
        }
        xml.push_str("</w:body></w:document>");
        write_docx(&dir.path().join("long.docx"), &xml);
        let output = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "long.docx", "max_chars": 100}),
            )
            .await
            .unwrap();
        assert!(!output.is_error);
        let structured = output.structured.unwrap();
        assert_eq!(structured["truncated"], true);
        assert!(output.content.contains("… document text truncated"));
    }

    #[tokio::test]
    async fn rejects_malformed_and_missing_docx_parts() {
        let dir = TempDir::new().unwrap();
        write_docx(
            &dir.path().join("broken.docx"),
            "<w:document><w:body><w:p><w:r><w:t>unclosed</w:t></w:r></w:p></w:body>",
        );
        let broken = ReadDocument
            .execute(&context(dir.path()), json!({"path": "broken.docx"}))
            .await
            .unwrap();
        assert!(broken.is_error);
        assert_eq!(broken.structured.unwrap()["code"], "MALFORMED_XML");

        write_zip(&dir.path().join("empty.docx"), &[("foo.xml", "<foo/>")]);
        let missing = ReadDocument
            .execute(&context(dir.path()), json!({"path": "empty.docx"}))
            .await
            .unwrap();
        assert!(missing.is_error);
        assert_eq!(missing.structured.unwrap()["code"], "MISSING_DOCUMENT_PART");
    }

    #[tokio::test]
    async fn rejects_path_escape_and_unsupported_extensions() {
        let dir = TempDir::new().unwrap();
        let outside = dir.path().parent().unwrap().join("outside.docx");
        std::fs::write(&outside, b"not a zip").unwrap();
        let escape = ReadDocument
            .execute(&context(dir.path()), json!({"path": "../outside.docx"}))
            .await;
        assert!(escape.is_err());
        std::fs::write(dir.path().join("legacy.doc"), b"binary").unwrap();
        let unsupported = ReadDocument
            .execute(&context(dir.path()), json!({"path": "legacy.doc"}))
            .await
            .unwrap();
        assert!(unsupported.is_error);
        assert_eq!(
            unsupported.structured.unwrap()["code"],
            "UNSUPPORTED_FORMAT"
        );
    }

    #[tokio::test]
    async fn enforces_zip_limits_and_path_traversal() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("limits.docx");
        write_zip(
            &path,
            &[
                ("word/document.xml", "<document>hello</document>"),
                ("other.xml", "<other/>"),
                ("third.xml", "<third/>"),
            ],
        );
        let file = File::open(&path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let too_few = validate_archive(
            &mut archive,
            ZipLimits {
                max_entries: 2,
                ..ZipLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(too_few.code, "ZIP_ENTRY_LIMIT");

        let file = File::open(&path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let too_large = validate_archive(
            &mut archive,
            ZipLimits {
                max_entry_bytes: 4,
                ..ZipLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(too_large.code, "ZIP_ENTRY_TOO_LARGE");

        let file = File::open(&path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let total = validate_archive(
            &mut archive,
            ZipLimits {
                max_total_bytes: 10,
                ..ZipLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(total.code, "ZIP_TOTAL_TOO_LARGE");

        let traversal = dir.path().join("traversal.docx");
        write_zip(
            &traversal,
            &[("../evil.xml", "<evil/>"), ("word/document.xml", "<d/>")],
        );
        let file = File::open(&traversal).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let error = validate_archive(&mut archive, ZipLimits::default()).unwrap_err();
        assert_eq!(error.code, "ZIP_PATH_TRAVERSAL");
    }

    #[tokio::test]
    async fn follows_presentation_relationship_order_and_page_filter() {
        let dir = TempDir::new().unwrap();
        let presentation = r#"<?xml version="1.0"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
        let rels = r#"<?xml version="1.0"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
        let slide1 = r#"<p:sld xmlns:p="http://x" xmlns:a="http://y"><p:cSld><p:spTree>
          <p:sp><p:txBody><a:p><a:r><a:t>First-file text</a:t></a:r></a:p></p:txBody></p:sp>
        </p:spTree></p:cSld></p:sld>"#;
        let slide2 = r#"<p:sld xmlns:p="http://x" xmlns:a="http://y"><p:cSld><p:spTree>
          <p:sp><p:txBody><a:p><a:r><a:t>Second-file text</a:t></a:r></a:p><a:p><a:r><a:t>More detail</a:t></a:r></a:p></p:txBody></p:sp>
        </p:spTree></p:cSld></p:sld>"#;
        write_zip(
            &dir.path().join("deck.pptx"),
            &[
                ("ppt/presentation.xml", presentation),
                ("ppt/_rels/presentation.xml.rels", rels),
                ("ppt/slides/slide1.xml", slide1),
                ("ppt/slides/slide2.xml", slide2),
            ],
        );
        let output = ReadDocument
            .execute(&context(dir.path()), json!({"path": "deck.pptx"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let first = output.content.find("[slide 1]").unwrap();
        let second = output.content.find("[slide 2]").unwrap();
        assert!(first < second);
        assert!(
            output.content.find("Second-file text").unwrap()
                < output.content.find("[slide 2]").unwrap()
        );
        assert!(output.content.find("First-file text").unwrap() > second);
        let structured = output.structured.unwrap();
        assert_eq!(structured["slide_count"], 2);
        assert_eq!(
            structured["slides"][0]["text"],
            "Second-file text\nMore detail"
        );
        assert_eq!(structured["slides"][1]["text"], "First-file text");

        let filtered = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "deck.pptx", "pages": "2"}),
            )
            .await
            .unwrap();
        assert!(!filtered.is_error);
        let structured = filtered.structured.unwrap();
        assert_eq!(structured["slides"].as_array().unwrap().len(), 1);
        assert_eq!(structured["slides"][0]["number"], 2);
    }

    #[tokio::test]
    async fn extracts_xlsx_shared_strings_types_rows_and_sheet_filter() {
        let dir = TempDir::new().unwrap();
        let workbook = r#"<?xml version="1.0"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Data" sheetId="1" r:id="rId1"/>
    <sheet name="Summary" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#;
        let rels = r#"<?xml version="1.0"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#;
        let shared = r#"<?xml version="1.0"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3">
  <si><t>Name</t></si>
  <si><t>Alpha</t></si>
  <si><r><t>Beta</t></r><r><t> Two</t></r></si>
</sst>"#;
        let sheet1 = r#"<?xml version="1.0"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
  <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
  <row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>42</v></c><c r="C2" t="b"><v>1</v></c></row>
  <row r="3"><c r="A3" t="inlineStr"><is><t>Inline</t></is></c></row>
</sheetData></worksheet>"#;
        let sheet2 = r#"<?xml version="1.0"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
  <row r="1"><c r="A1" t="inlineStr"><is><t>Total</t></is></c><c r="B1"><v>42</v></c></row>
</sheetData></worksheet>"#;
        write_zip(
            &dir.path().join("book.xlsx"),
            &[
                ("xl/workbook.xml", workbook),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/sharedStrings.xml", shared),
                ("xl/worksheets/sheet1.xml", sheet1),
                ("xl/worksheets/sheet2.xml", sheet2),
            ],
        );
        let output = ReadDocument
            .execute(&context(dir.path()), json!({"path": "book.xlsx"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let structured = output.structured.unwrap();
        assert_eq!(structured["sheet_names"][0], "Data");
        assert_eq!(structured["sheet_names"][1], "Summary");
        assert_eq!(structured["sheets"][0]["rows"][0][0], "Name");
        assert_eq!(structured["sheets"][0]["rows"][1][0], "Beta Two");
        assert_eq!(structured["sheets"][0]["rows"][1][1], "42");
        assert_eq!(structured["sheets"][0]["rows"][1][2], "TRUE");
        assert_eq!(structured["sheets"][0]["rows"][2][0], "Inline");
        assert!(output.content.contains("[sheet 1: Data"));

        let filtered = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "book.xlsx", "sheets": "summary"}),
            )
            .await
            .unwrap();
        let structured = filtered.structured.unwrap();
        assert_eq!(structured["sheets"].as_array().unwrap().len(), 1);
        assert_eq!(structured["sheets"][0]["name"], "Summary");
        assert_eq!(structured["sheets"][0]["rows"][0][1], "42");

        let capped = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "book.xlsx", "max_rows": 1, "max_cols": 2}),
            )
            .await
            .unwrap();
        let structured = capped.structured.unwrap();
        assert_eq!(structured["sheets"][0]["row_count"], 1);
        assert_eq!(structured["sheets"][0]["truncated"], true);

        let missing = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "book.xlsx", "sheets": "Nope"}),
            )
            .await
            .unwrap();
        assert!(missing.is_error);
        assert_eq!(missing.structured.unwrap()["code"], "SHEET_NOT_FOUND");
    }

    #[tokio::test]
    async fn extracts_odt_ods_and_odp_text() {
        let dir = TempDir::new().unwrap();
        let odt = r#"<?xml version="1.0"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:text>
    <text:h text:outline-level="2">ODT Heading</text:h>
    <text:p>ODT paragraph with <text:s text:c="2"/>spacing.</text:p>
    <table:table table:name="T1">
      <table:table-row><table:table-cell><text:p>A</text:p></table:table-cell><table:table-cell><text:p>B</text:p></table:table-cell></table:table-row>
      <table:table-row><table:table-cell><text:p>C</text:p></table:table-cell><table:table-cell><text:p>D</text:p></table:table-cell></table:table-row>
    </table:table>
  </office:text></office:body>
</office:document-content>"#;
        write_zip(&dir.path().join("note.odt"), &[("content.xml", odt)]);
        let output = ReadDocument
            .execute(&context(dir.path()), json!({"path": "note.odt"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(
            output.content.contains("## ODT Heading"),
            "{}",
            output.content
        );
        assert!(output.content.contains("| A | B |"), "{}", output.content);
        let structured = output.structured.unwrap();
        assert_eq!(structured["format"], "odt");

        let ods = r#"<?xml version="1.0"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="Numbers">
      <table:table-row><table:table-cell office:value-type="string"><text:p>Item</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>Count</text:p></table:table-cell></table:table-row>
      <table:table-row><table:table-cell office:value-type="string"><text:p>Apples</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="3"><text:p>3</text:p></table:table-cell></table:table-row>
    </table:table>
    <table:table table:name="Empty"><table:table-row><table:table-cell/></table:table-row></table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#;
        write_zip(&dir.path().join("book.ods"), &[("content.xml", ods)]);
        let output = ReadDocument
            .execute(
                &context(dir.path()),
                json!({"path": "book.ods", "sheets": "Numbers"}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let structured = output.structured.unwrap();
        assert_eq!(structured["sheet_names"].as_array().unwrap().len(), 2);
        assert_eq!(structured["sheets"].as_array().unwrap().len(), 1);
        assert_eq!(structured["sheets"][0]["rows"][1][0], "Apples");
        assert_eq!(structured["sheets"][0]["rows"][1][1], "3");

        let odp = r#"<?xml version="1.0"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0">
  <office:body><office:presentation>
    <draw:page draw:name="Intro"><draw:frame><draw:text-box><text:p>Slide one</text:p></draw:text-box></draw:frame></draw:page>
    <draw:page draw:name="Details"><draw:frame><draw:text-box><text:p>Slide two</text:p><text:p>Second paragraph</text:p></draw:text-box></draw:frame>
      <presentation:notes><text:p>Speaker note that should not be slide text</text:p></presentation:notes>
    </draw:page>
  </office:presentation></office:body>
</office:document-content>"#;
        write_zip(&dir.path().join("deck.odp"), &[("content.xml", odp)]);
        let output = ReadDocument
            .execute(&context(dir.path()), json!({"path": "deck.odp"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let structured = output.structured.unwrap();
        assert_eq!(structured["slide_count"], 2);
        assert_eq!(structured["slides"][0]["name"], "Intro");
        assert_eq!(
            structured["slides"][1]["text"],
            "Slide two\nSecond paragraph"
        );
        assert!(!output.content.contains("Speaker note"));
    }
}
