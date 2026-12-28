//! Pure-Rust Office (XLSX, DOCX) and PDF read/write runtime.

pub mod docx;
pub mod pdf;
#[cfg(test)]
mod tests;
pub mod xlsx;

use std::path::Path;

pub use docx::{
    read_docx, read_docx_bytes, write_docx, DocxBlock, DocxMetadata, DocxReadOptions,
    DocxReadResult, DocxSection, DocxWriteRequest, DocxWriteResult,
};
pub use pdf::{
    pdf_bytes_to_text, read_pdf, read_pdf_bytes, PdfMetadata, PdfPageText, PdfReadOptions,
    PdfReadResult,
};
pub use xlsx::{
    read_xlsx, read_xlsx_bytes, write_xlsx, xlsx_bytes_to_text, XlsxCellFormat, XlsxCellInput,
    XlsxReadOptions, XlsxReadResult, XlsxSheetInfo, XlsxSheetInput, XlsxStyledCell, XlsxWriteMode,
    XlsxWriteRequest, XlsxWriteResult,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentFormat {
    Xlsx,
    Docx,
    Pdf,
}

impl DocumentFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Self::from_ext(&ext)
    }

    pub fn from_ext(ext: &str) -> Option<Self> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "xlsx" | "xlsm" => Some(Self::Xlsx),
            "docx" => Some(Self::Docx),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Docx => "docx",
            Self::Pdf => "pdf",
        }
    }
}

/// Extracts readable text from document bytes (PDF, DOCX, XLSX, or UTF-8 plain text).
/// Returns `Ok(None)` for binary formats without text extraction (e.g. raster images).
pub fn extract_text_from_bytes(
    bytes: &[u8],
    filename: Option<&str>,
    mime_type: Option<&str>,
    max_chars: usize,
) -> Result<Option<(String, bool, &'static str)>, String> {
    let cap = max_chars.clamp(1, 200_000);
    let ext = filename
        .and_then(|name| Path::new(name).extension())
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let mime = mime_type.map(str::to_ascii_lowercase);

    let is_pdf = ext.as_deref() == Some("pdf")
        || mime.as_deref() == Some("application/pdf")
        || bytes
            .get(..bytes.len().min(1024))
            .is_some_and(|head| head.windows(5).any(|w| w == b"%PDF-"));
    if is_pdf {
        let (text, truncated) = pdf_bytes_to_text(bytes, cap)?;
        return Ok(Some((text, truncated, "pdf")));
    }

    let is_docx = ext.as_deref() == Some("docx")
        || mime.as_deref()
            == Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document");
    if is_docx {
        let res = read_docx_bytes(
            bytes,
            &DocxReadOptions {
                offset: 0,
                limit: cap,
            },
        )?;
        return Ok(Some((res.text, res.truncated, "docx")));
    }

    let is_xlsx = matches!(ext.as_deref(), Some("xlsx" | "xlsm"))
        || mime.as_deref()
            == Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
    if is_xlsx {
        let full = xlsx_bytes_to_text(bytes, cap.saturating_add(1))?;
        let total = full.chars().count();
        let truncated = total > cap;
        let text: String = full.chars().take(cap).collect();
        return Ok(Some((text, truncated, "xlsx")));
    }

    let is_text_hint = matches!(
        ext.as_deref(),
        Some(
            "txt"
                | "md"
                | "markdown"
                | "csv"
                | "tsv"
                | "json"
                | "yaml"
                | "yml"
                | "xml"
                | "html"
                | "htm"
                | "ics"
                | "eml"
        )
    ) || mime.as_deref().is_some_and(|m| {
        m.starts_with("text/")
            || m == "application/json"
            || m == "application/xml"
            || m == "application/yaml"
    });
    if is_text_hint {
        let decoded = std::str::from_utf8(bytes)
            .map_err(|_| "document is not valid UTF-8 text".to_string())?;
        let total = decoded.chars().count();
        let truncated = total > cap;
        let text: String = decoded.chars().take(cap).collect();
        return Ok(Some((text, truncated, "text")));
    }

    Ok(None)
}
