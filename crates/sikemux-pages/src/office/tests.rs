#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde_json::json;

use super::*;

fn build_pdf_with_objects(objects: &[(u32, Vec<u8>)], trailer_entries: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<(u32, usize)> = Vec::new();
    for (num, body) in objects {
        offsets.push((*num, out.len()));
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = out.len();
    let max_obj = objects.iter().map(|(n, _)| *n).max().unwrap_or(0);
    out.extend_from_slice(format!("xref\n0 {}\n", max_obj + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for id in 1..=max_obj {
        if let Some((_, off)) = offsets.iter().find(|(n, _)| *n == id) {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        } else {
            out.extend_from_slice(b"0000000000 65535 f \n");
        }
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} {trailer_entries} >>\nstartxref\n{xref_pos}\n%%EOF\n",
            max_obj + 1
        )
        .as_bytes(),
    );
    out
}

fn zlib_compress(plain: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = enc.write_all(plain);
    enc.finish().unwrap_or_default()
}

fn stream_obj(dict_extra: &str, raw: &[u8]) -> Vec<u8> {
    let mut out = format!("<< /Length {} {dict_extra} >>\nstream\n", raw.len()).into_bytes();
    out.extend_from_slice(raw);
    out.extend_from_slice(b"\nendstream");
    out
}

#[test]
fn xlsx_create_read_and_update_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("q4-model.xlsx");

    let write_req = XlsxWriteRequest {
        mode: XlsxWriteMode::Create,
        author: Some("Finance Ops".into()),
        sheets: vec![
            XlsxSheetInput {
                name: "Revenue".into(),
                headers: vec!["Month".into(), "MRR".into(), "Active".into()],
                rows: vec![
                    vec![
                        XlsxCellInput::Scalar(json!("Oct & Co")),
                        XlsxCellInput::Styled(XlsxStyledCell {
                            value: Some(json!(12500.5)),
                            formula: None,
                            bold: false,
                            format: XlsxCellFormat::Currency,
                        }),
                        XlsxCellInput::Scalar(json!(true)),
                    ],
                    vec![
                        XlsxCellInput::Scalar(json!("Nov")),
                        XlsxCellInput::Scalar(json!(14200)),
                        XlsxCellInput::Scalar(json!(false)),
                    ],
                    vec![
                        XlsxCellInput::Styled(XlsxStyledCell {
                            value: Some(json!("Total")),
                            formula: None,
                            bold: true,
                            format: XlsxCellFormat::Text,
                        }),
                        XlsxCellInput::Styled(XlsxStyledCell {
                            value: None,
                            formula: Some("=SUM(B2:B3)".into()),
                            bold: true,
                            format: XlsxCellFormat::Currency,
                        }),
                        XlsxCellInput::Scalar(json!(null)),
                    ],
                ],
                column_widths: vec![18.0, 14.0, 10.0],
                freeze_header: Some(true),
            },
            XlsxSheetInput {
                name: "Summary".into(),
                headers: vec!["Metric".into(), "Value".into()],
                rows: vec![vec![
                    XlsxCellInput::Scalar(json!("Status")),
                    XlsxCellInput::Scalar(json!("Draft")),
                ]],
                column_widths: vec![],
                freeze_header: None,
            },
        ],
    };

    let written = write_xlsx(&path, &write_req).expect("write xlsx");
    assert_eq!(written.format, "xlsx");
    assert!(written.bytes > 0);
    assert_eq!(written.sheets.len(), 2);

    let read_rev = read_xlsx(&path, &XlsxReadOptions::default()).expect("read Revenue");
    assert_eq!(read_rev.sheet, "Revenue");
    assert_eq!(read_rev.sheets.len(), 2);
    assert_eq!(read_rev.rows.len(), 4);
    assert_eq!(
        read_rev.rows.first().and_then(|r| r.first()),
        Some(&json!("Month"))
    );
    assert_eq!(
        read_rev.rows.get(1).and_then(|r| r.first()),
        Some(&json!("Oct & Co"))
    );
    assert_eq!(
        read_rev.rows.get(1).and_then(|r| r.get(1)),
        Some(&json!(12500.5))
    );
    assert_eq!(
        read_rev.rows.get(1).and_then(|r| r.get(2)),
        Some(&json!(true))
    );
    assert_eq!(
        read_rev.formulas.get("B4").map(String::as_str),
        Some("=SUM(B2:B3)")
    );

    // Update Summary and append Notes while preserving Revenue untouched.
    let update_req = XlsxWriteRequest {
        mode: XlsxWriteMode::Update,
        author: None,
        sheets: vec![
            XlsxSheetInput {
                name: "Summary".into(),
                headers: vec!["Metric".into(), "Value".into()],
                rows: vec![vec![
                    XlsxCellInput::Scalar(json!("Status")),
                    XlsxCellInput::Scalar(json!("Approved")),
                ]],
                column_widths: vec![],
                freeze_header: None,
            },
            XlsxSheetInput {
                name: "Notes".into(),
                headers: vec!["Note".into()],
                rows: vec![vec![XlsxCellInput::Scalar(json!("Reviewed by CFO"))]],
                column_widths: vec![],
                freeze_header: None,
            },
        ],
    };
    let updated = write_xlsx(&path, &update_req).expect("update xlsx");
    assert_eq!(updated.sheets.len(), 3);

    let read_sum = read_xlsx(
        &path,
        &XlsxReadOptions {
            sheet: Some("Summary".into()),
            ..Default::default()
        },
    )
    .expect("read Summary");
    assert_eq!(
        read_sum.rows.get(1).and_then(|r| r.get(1)),
        Some(&json!("Approved"))
    );

    let read_rev_after = read_xlsx(
        &path,
        &XlsxReadOptions {
            sheet: Some("0".into()),
            ..Default::default()
        },
    )
    .expect("read preserved Revenue");
    assert_eq!(
        read_rev_after.formulas.get("B4").map(String::as_str),
        Some("=SUM(B2:B3)")
    );

    let raw_bytes = std::fs::read(&path).expect("read xlsx bytes");
    let extracted = extract_text_from_bytes(&raw_bytes, Some("q4-model.xlsx"), None, 8000)
        .expect("extract xlsx text")
        .expect("some text");
    assert_eq!(extracted.2, "xlsx");
    assert!(extracted.0.contains("Oct & Co"));
    assert!(extracted.0.contains("Reviewed by CFO"));
}

#[test]
fn docx_write_sections_and_markdown_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("policy-brief.docx");

    let req = DocxWriteRequest {
        title: Some("Travel Policy & Renewal".into()),
        subtitle: Some("FY 2027 Edition".into()),
        author: Some("Ops Team".into()),
        markdown: Some(
            "## Overview\n\nAll flights require economy class.\n\n- Keep boarding passes\n- Submit receipts within 7 days\n\n| Tier | Cap |\n| --- | --- |\n| Domestic | $500 |\n| Intl | $1800 |"
                .into(),
        ),
        sections: vec![
            DocxSection::Heading {
                level: 2,
                text: "Approval Escalation".into(),
            },
            DocxSection::Quote {
                text: "Exceptions need written manager approval.".into(),
            },
            DocxSection::Table {
                headers: vec!["Role".into(), "SLA".into()],
                rows: vec![vec!["Lead".into(), "24h".into()]],
            },
        ],
    };

    let written = write_docx(&path, &req).expect("write docx");
    assert_eq!(written.format, "docx");
    assert!(written.bytes > 0);
    assert_eq!(written.tables, 2);

    let read = read_docx(&path, &DocxReadOptions::default()).expect("read docx");
    assert_eq!(read.format, "docx");
    assert_eq!(
        read.metadata.title.as_deref(),
        Some("Travel Policy & Renewal")
    );
    assert_eq!(read.metadata.author.as_deref(), Some("Ops Team"));
    assert_eq!(read.tables.len(), 2);
    assert!(read.text.contains("All flights require economy class."));
    assert!(read.text.contains("Keep boarding passes"));
    assert!(read
        .text
        .contains("Exceptions need written manager approval."));
    assert!(read.text.contains("Domestic"));
    assert!(read.text.contains("24h"));

    let raw_bytes = std::fs::read(&path).expect("read docx bytes");
    let extracted = extract_text_from_bytes(&raw_bytes, Some("policy-brief.docx"), None, 8000)
        .expect("extract docx text")
        .expect("some text");
    assert_eq!(extracted.2, "docx");
    assert!(extracted.0.contains("Travel Policy & Renewal"));
}

#[test]
fn pdf_extracts_multipage_flate_tounicode_metadata_and_rejects_encrypted() {
    // Page 1: uncompressed standard text + TJ kerning
    let page1_stream =
        b"BT /F1 12 Tf 72 720 Td (Flight Itinerary) Tj 0 -18 Td [(PNR:) -250 (6E9KLM)] TJ ET";
    // Page 2: FlateDecode stream using a /ToUnicode 2-byte CMap
    let page2_plain = b"BT /F2 12 Tf 72 700 Td <000100020003> Tj ET";
    let page2_compressed = zlib_compress(page2_plain);
    let cmap_plain = b"/CIDInit /ProcSet findresource begin\n\
1 beginbfchar\n\
<0001> <004F>\n\
endbfchar\n\
1 beginbfrange\n\
<0002> <0003> <004B>\n\
endbfrange\n\
end";

    // Object 9 is an ObjStm containing object 10 (/Info dictionary with UTF-16BE Title + Author)
    let info_obj_body =
        b"<< /Title <FEFF004900740069006E00650072006100720079> /Author (IndiGo Air) >>";
    let objstm_header = b"10 0 ";
    let mut objstm_plain = Vec::new();
    objstm_plain.extend_from_slice(objstm_header);
    objstm_plain.extend_from_slice(info_obj_body);
    let objstm_compressed = zlib_compress(&objstm_plain);

    let pdf_bytes = build_pdf_with_objects(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".to_vec()),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
                    .to_vec(),
            ),
            (
                4,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                    .to_vec(),
            ),
            (5, stream_obj("", page1_stream)),
            (
                6,
                b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F2 7 0 R >> >> /Contents 8 0 R >>"
                    .to_vec(),
            ),
            (
                7,
                b"<< /Type /Font /Subtype /Type0 /ToUnicode 11 0 R >>".to_vec(),
            ),
            (8, stream_obj("/Filter /FlateDecode", &page2_compressed)),
            (
                9,
                stream_obj(
                    &format!(
                        "/Type /ObjStm /N 1 /First {} /Filter /FlateDecode",
                        objstm_header.len()
                    ),
                    &objstm_compressed,
                ),
            ),
            (11, stream_obj("", cmap_plain)),
        ],
        "/Root 1 0 R /Info 10 0 R",
    );

    let parsed = read_pdf_bytes(&pdf_bytes, &PdfReadOptions::default()).expect("parse pdf");
    assert_eq!(parsed.format, "pdf");
    assert_eq!(parsed.version.as_deref(), Some("1.5"));
    assert_eq!(parsed.page_count, 2);
    assert_eq!(parsed.metadata.title.as_deref(), Some("Itinerary"));
    assert_eq!(parsed.metadata.author.as_deref(), Some("IndiGo Air"));
    assert!(parsed.text.contains("Flight Itinerary"));
    assert!(parsed.text.contains("PNR: 6E9KLM"));
    assert!(parsed.text.contains("OKL"));

    // Page range filtering
    let page2_only = read_pdf_bytes(
        &pdf_bytes,
        &PdfReadOptions {
            start_page: Some(2),
            end_page: Some(2),
            ..Default::default()
        },
    )
    .expect("parse page 2");
    assert_eq!(page2_only.pages.len(), 1);
    assert_eq!(page2_only.pages.first().map(|p| p.page), Some(2));
    assert_eq!(page2_only.text.trim(), "OKL");

    // Auto-detect via extract_text_from_bytes
    let auto = extract_text_from_bytes(&pdf_bytes, Some("ticket.pdf"), None, 8000)
        .expect("auto pdf")
        .expect("some pdf");
    assert_eq!(auto.2, "pdf");
    assert!(auto.0.contains("6E9KLM"));

    // Encrypted PDF must be refused cleanly
    let encrypted = build_pdf_with_objects(
        &[(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec())],
        "/Root 1 0 R /Encrypt << /V 2 /R 3 >>",
    );
    let err = read_pdf_bytes(&encrypted, &PdfReadOptions::default()).expect_err("reject encrypted");
    assert!(err.contains("encrypted"), "unexpected error: {err}");
}

#[test]
fn xlsx_rejects_huge_row_index_duplicate_sheet_alias_and_oversized_zip_compressed_size() {
    use crate::ooxml::ZipBuilder;

    // P0-4: single-cell sparse huge row index must be rejected without OOM or panic.
    let mut huge_row_zip = ZipBuilder::new();
    huge_row_zip.add_entry(
        "xl/workbook.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><workbook><sheets><sheet name="Bomb" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_vec(),
    );
    huge_row_zip.add_entry(
        "xl/_rels/workbook.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?><Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#.to_vec(),
    );
    huge_row_zip.add_entry(
        "xl/worksheets/sheet1.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><worksheet><sheetData><row r="1048576"><c r="A1048576"><v>1</v></c></row></sheetData></worksheet>"#.to_vec(),
    );
    let huge_row_bytes = huge_row_zip.finish_bytes().expect("build zip");
    let err = read_xlsx_bytes(&huge_row_bytes, &XlsxReadOptions::default())
        .expect_err("huge row index must be rejected");
    assert!(
        err.contains("row") && err.contains("limit"),
        "unexpected error: {err}"
    );

    // P0-5: multiple sheets aliasing the same worksheet target must be rejected.
    let mut alias_zip = ZipBuilder::new();
    alias_zip.add_entry(
        "xl/workbook.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><workbook><sheets><sheet name="S1" sheetId="1" r:id="rId1"/><sheet name="S2" sheetId="2" r:id="rId1"/></sheets></workbook>"#.to_vec(),
    );
    alias_zip.add_entry(
        "xl/_rels/workbook.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?><Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#.to_vec(),
    );
    alias_zip.add_entry(
        "xl/worksheets/sheet1.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#.to_vec(),
    );
    let alias_bytes = alias_zip.finish_bytes().expect("build alias zip");
    let alias_err = read_xlsx_bytes(&alias_bytes, &XlsxReadOptions::default())
        .expect_err("duplicate sheet target alias must be rejected");
    assert!(
        alias_err.contains("duplicate worksheet target"),
        "unexpected error: {alias_err}"
    );

    // P0-5: forged ZIP central-directory compressed_size exceeding archive bounds must be
    // rejected BEFORE allocating vec![0u8; compressed_size].
    let mut forged_zip = alias_bytes;
    let cd_pos = forged_zip
        .windows(4)
        .position(|w| w == [0x50, 0x4b, 0x01, 0x02])
        .expect("CD signature");
    // Patch compressed_size (offset +20 in CD header) to 0x7FFF_0000 (~2 GiB)
    forged_zip[cd_pos + 20..cd_pos + 24].copy_from_slice(&0x7FFF_0000u32.to_le_bytes());
    let forged_err = read_xlsx_bytes(&forged_zip, &XlsxReadOptions::default())
        .expect_err("oversized compressed_size must be rejected before allocation");
    assert!(
        forged_err.contains("exceeds archive bounds")
            || forged_err.contains("exceeds inspection limit"),
        "unexpected error: {forged_err}"
    );

    // P0-B: Sparse high-column cells (1 cell at col 511 "SR" across 1,200 rows -> 614,400 dense
    // cells > 500,000 per-sheet cap) must be rejected before dense allocation.
    let mut sparse_sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=1_200 {
        sparse_sheet.push_str(&format!(r#"<row r="{r}"><c r="SR{r}"><v>1</v></c></row>"#));
    }
    sparse_sheet.push_str("</sheetData></worksheet>");
    let mut sparse_zip = ZipBuilder::new();
    sparse_zip.add_entry(
        "xl/workbook.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sparse" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_vec(),
    );
    sparse_zip.add_entry(
        "xl/_rels/workbook.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.to_vec(),
    );
    sparse_zip.add_entry("xl/worksheets/sheet1.xml", sparse_sheet.into_bytes());
    let sparse_bytes = sparse_zip.finish_bytes().expect("build sparse zip");
    let sparse_err = read_xlsx_bytes(&sparse_bytes, &XlsxReadOptions::default())
        .expect_err("sparse high-column sheet exceeding per-sheet cell cap must be rejected");
    assert!(
        sparse_err.contains("materialized cell limit"),
        "unexpected error: {sparse_err}"
    );

    // P0-B: Multi-sheet workbook staying under per-sheet cap (700 rows * 512 cols = 358,400/sheet)
    // but exceeding the 1,000,000 cumulative workbook cap on sheet 3 must be rejected.
    let mut medium_sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=700 {
        medium_sheet.push_str(&format!(r#"<row r="{r}"><c r="SR{r}"><v>1</v></c></row>"#));
    }
    medium_sheet.push_str("</sheetData></worksheet>");
    let mut multi_zip = ZipBuilder::new();
    multi_zip.add_entry(
        "xl/workbook.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/><sheet name="S2" sheetId="2" r:id="rId2"/><sheet name="S3" sheetId="3" r:id="rId3"/></sheets></workbook>"#.to_vec(),
    );
    multi_zip.add_entry(
        "xl/_rels/workbook.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet3.xml"/></Relationships>"#.to_vec(),
    );
    for idx in 1..=3 {
        multi_zip.add_entry(
            format!("xl/worksheets/sheet{idx}.xml"),
            medium_sheet.as_bytes().to_vec(),
        );
    }
    let multi_bytes = multi_zip.finish_bytes().expect("build multi zip");
    let multi_err = read_xlsx_bytes(&multi_bytes, &XlsxReadOptions::default())
        .expect_err("multi-sheet workbook exceeding cumulative cell budget must be rejected");
    assert!(
        multi_err.contains("materialized cell limit"),
        "unexpected error: {multi_err}"
    );
}

#[test]
fn pdf_enforces_dag_xobject_cap_filter_chain_cap_predictor_row_cap_and_bounded_pages() {
    // P0-6: Exponential DAG of Form XObjects (depth 18, branching factor 2 -> 2^18 = 262,144 calls)
    // must terminate quickly under MAX_XOBJECT_INVOCATIONS and return cleanly.
    let mut dag_objects: Vec<(u32, Vec<u8>)> = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
        (
            3,
            b"<< /Type /Page /Parent 2 0 R /Resources << /XObject << /X0 10 0 R >> >> /Contents 4 0 R >>"
                .to_vec(),
        ),
        (4, stream_obj("", b"/X0 Do")),
    ];
    for level in 0u32..18 {
        let obj_id = 10 + level;
        let next_id = obj_id + 1;
        if level < 17 {
            let body = stream_obj(
                &format!(
                    "/Type /XObject /Subtype /Form /Resources << /XObject << /A {next_id} 0 R /B {next_id} 0 R >> >>"
                ),
                b"/A Do /B Do",
            );
            dag_objects.push((obj_id, body));
        } else {
            let leaf = stream_obj("/Type /XObject /Subtype /Form", b"BT (X) Tj ET");
            dag_objects.push((obj_id, leaf));
        }
    }
    let dag_pdf = build_pdf_with_objects(&dag_objects, "/Root 1 0 R");
    let dag_res = read_pdf_bytes(&dag_pdf, &PdfReadOptions::default()).expect("bounded DAG parse");
    assert_eq!(dag_res.page_count, 1);
    assert!(dag_res.text.len() <= 200_000);

    // P0-6: Filter chain length > 8 is rejected cleanly (produces empty text without DoS).
    let long_filter = build_pdf_with_objects(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec()),
            (
                4,
                stream_obj(
                    "/Filter [/ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode /ASCIIHexDecode]",
                    b"41",
                ),
            ),
        ],
        "/Root 1 0 R",
    );
    let long_filter_res =
        read_pdf_bytes(&long_filter, &PdfReadOptions::default()).expect("graceful filter cap");
    assert!(long_filter_res.text.is_empty());

    // P0-6: Predictor with absurd Columns/Colors on a tiny stream is rejected without giant alloc.
    let bad_pred_stream = zlib_compress(b"\x00hello");
    let bad_pred_pdf = build_pdf_with_objects(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec()),
            (
                4,
                stream_obj(
                    "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 1000000 /Colors 16 /BitsPerComponent 16 >>",
                    &bad_pred_stream,
                ),
            ),
        ],
        "/Root 1 0 R",
    );
    let bad_pred_res =
        read_pdf_bytes(&bad_pred_pdf, &PdfReadOptions::default()).expect("graceful predictor cap");
    assert!(bad_pred_res.text.is_empty());

    // P2-3: `pages` field is bounded under `limit`, matching `text`.
    let two_pages_pdf = build_pdf_with_objects(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (
                2,
                b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
            ),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
            ),
            (4, stream_obj("", b"BT (First Page Content) Tj ET")),
            (
                5,
                b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".to_vec(),
            ),
            (6, stream_obj("", b"BT (Second Page Content) Tj ET")),
        ],
        "/Root 1 0 R",
    );
    let bounded = read_pdf_bytes(
        &two_pages_pdf,
        &PdfReadOptions {
            start_page: None,
            end_page: None,
            offset: 0,
            limit: 10,
        },
    )
    .expect("bounded read");
    assert!(bounded.truncated);
    assert_eq!(bounded.text.chars().count(), 10);
    let total_page_chars: usize = bounded.pages.iter().map(|p| p.text.chars().count()).sum();
    assert!(total_page_chars <= 10, "pages exceeded limit: {bounded:?}");
}

#[test]
fn docx_bounds_blocks_and_tables_under_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.docx");
    let req = DocxWriteRequest {
        title: Some("Title".into()),
        subtitle: None,
        author: None,
        markdown: None,
        sections: vec![
            DocxSection::Paragraph {
                text: "A".repeat(200),
                bold: false,
                italic: false,
            },
            DocxSection::Table {
                headers: vec!["Col1".into(), "Col2".into()],
                rows: vec![vec!["B".repeat(200), "C".repeat(200)]],
            },
        ],
    };
    write_docx(&path, &req).expect("write docx");
    let bounded = read_docx(
        &path,
        &DocxReadOptions {
            offset: 0,
            limit: 50,
        },
    )
    .expect("read bounded docx");
    assert!(bounded.truncated);
    assert_eq!(bounded.text.chars().count(), 50);
    assert!(
        bounded.tables.is_empty(),
        "table past limit must not leak in structured tables field"
    );
    let block_chars: usize = bounded
        .blocks
        .iter()
        .map(|b| match b {
            DocxBlock::Heading { text, .. }
            | DocxBlock::Paragraph { text }
            | DocxBlock::ListItem { text } => text.chars().count(),
            DocxBlock::Table { rows } => rows
                .iter()
                .flat_map(|r| r.iter())
                .map(|c| c.chars().count())
                .sum(),
        })
        .sum();
    assert!(block_chars <= 50, "blocks exceeded limit: {block_chars}");
}
