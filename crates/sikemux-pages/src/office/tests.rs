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
