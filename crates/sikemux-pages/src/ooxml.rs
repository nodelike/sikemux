//! Minimal zero-dependency ZIP central-directory reader and OOXML inspector for XLSX, PPTX, DOCX,
//! and ODS files, plus PPTX speaker-note stripping for public shares.

use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::LazyLock;

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use regex::Regex;

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const MAX_EOCD_SCAN: u64 = 66 * 1024;
const MAX_CD_BYTES: usize = 16 * 1024 * 1024;
const MAX_XML_BYTES: usize = 2 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 4_096;
const MAX_ARCHIVE_INFLATED_BYTES: usize = 64 * 1024 * 1024;
const MAX_RAW_ENTRY_BYTES: usize = 128 * 1024 * 1024;

static XLSX_SHEET_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "constant regex")]
    Regex::new(r#"(?is)<(?:[a-z0-9_-]+:)?sheet\b[^>]*\bname\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("xlsx sheet tag pattern")
});

static ODS_TABLE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "constant regex")]
    Regex::new(r#"(?is)<table:table\b[^>]*\btable:name\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .expect("ods table tag pattern")
});

static DOCX_PAGES_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "constant regex")]
    Regex::new(r#"(?is)<(?:[a-z0-9_-]+:)?Pages>\s*(\d+)\s*</(?:[a-z0-9_-]+:)?Pages>"#)
        .expect("docx pages pattern")
});

static NOTES_REL_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "constant regex")]
    Regex::new(r#"(?is)<Relationship\b[^>]*\bType\s*=\s*(?:"[^"]*?/notesSlide"|\'[^']*?/notesSlide\')[^>]*/>"#)
        .expect("notes rel pattern")
});

static NOTES_OVERRIDE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "constant regex")]
    Regex::new(
        r#"(?is)<Override\b[^>]*\bPartName\s*=\s*(?:"/ppt/(?:notesSlides|notesMasters)/[^"]*"|'/ppt/(?:notesSlides|notesMasters)/[^']*')[^>]*/>"#,
    )
    .expect("notes override pattern")
});

#[derive(Clone, Debug)]
struct ZipEntry {
    name: String,
    version_made: u16,
    version_needed: u16,
    flags: u16,
    method: u16,
    mod_time: u16,
    mod_date: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    disk_start: u16,
    internal_attrs: u16,
    external_attrs: u32,
    local_header_offset: u32,
    extra: Vec<u8>,
    comment: Vec<u8>,
}

pub(crate) struct ZipArchive<R: Read + Seek> {
    file: R,
    file_len: u64,
    total_inflated: usize,
    entries: Vec<ZipEntry>,
}

type ZipReader = ZipArchive<BufReader<File>>;

fn read_u16(buf: &[u8], at: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(at..at + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], at: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

impl ZipArchive<BufReader<File>> {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|error| format!("could not open archive: {error}"))?;
        let file_len = file
            .metadata()
            .map_err(|error| format!("could not stat archive: {error}"))?
            .len();
        Self::from_reader(BufReader::new(file), file_len)
    }
}

impl<'a> ZipArchive<Cursor<&'a [u8]>> {
    pub(crate) fn from_bytes(bytes: &'a [u8]) -> Result<Self, String> {
        Self::from_reader(Cursor::new(bytes), bytes.len() as u64)
    }
}

impl<R: Read + Seek> ZipArchive<R> {
    fn from_reader(mut reader: R, file_len: u64) -> Result<Self, String> {
        if file_len < 22 {
            return Err("file is too small to be a ZIP archive".into());
        }
        let scan_len = file_len.min(MAX_EOCD_SCAN) as usize;
        reader
            .seek(SeekFrom::Start(file_len - scan_len as u64))
            .map_err(|error| error.to_string())?;
        let mut tail = vec![0u8; scan_len];
        reader
            .read_exact(&mut tail)
            .map_err(|error| error.to_string())?;

        let mut eocd_at = None;
        let max_start = scan_len.saturating_sub(22);
        for pos in (0..=max_start).rev() {
            if tail.get(pos..pos + 4) == Some(&EOCD_SIG) {
                let comment_len = read_u16(&tail, pos + 20).unwrap_or(u16::MAX) as usize;
                if pos + 22 + comment_len == scan_len {
                    eocd_at = Some(pos);
                    break;
                }
            }
        }
        let Some(pos) = eocd_at else {
            return Err("not a valid ZIP archive".into());
        };

        let entry_count = read_u16(&tail, pos + 10).ok_or("truncated EOCD")?;
        let cd_size = read_u32(&tail, pos + 12).ok_or("truncated EOCD")?;
        let cd_offset = read_u32(&tail, pos + 16).ok_or("truncated EOCD")?;
        if entry_count == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err("ZIP64 archives are not supported".into());
        }
        if (entry_count as usize) > MAX_ZIP_ENTRIES {
            return Err(format!(
                "ZIP archive exceeds entry limit ({entry_count} > {MAX_ZIP_ENTRIES})"
            ));
        }
        if (cd_size as usize) > MAX_CD_BYTES
            || (cd_offset as u64).saturating_add(cd_size as u64) > file_len
        {
            return Err("ZIP central directory out of bounds".into());
        }

        reader
            .seek(SeekFrom::Start(cd_offset as u64))
            .map_err(|error| error.to_string())?;
        let mut cd = vec![0u8; cd_size as usize];
        reader
            .read_exact(&mut cd)
            .map_err(|error| error.to_string())?;

        let mut entries = Vec::with_capacity(entry_count as usize);
        let mut cursor = 0usize;
        for _ in 0..entry_count {
            if cd.get(cursor..cursor + 4) != Some(&CD_SIG) {
                return Err("corrupt ZIP central directory".into());
            }
            let version_made = read_u16(&cd, cursor + 4).ok_or("truncated CD")?;
            let version_needed = read_u16(&cd, cursor + 6).ok_or("truncated CD")?;
            let flags = read_u16(&cd, cursor + 8).ok_or("truncated CD")?;
            let method = read_u16(&cd, cursor + 10).ok_or("truncated CD")?;
            let mod_time = read_u16(&cd, cursor + 12).ok_or("truncated CD")?;
            let mod_date = read_u16(&cd, cursor + 14).ok_or("truncated CD")?;
            let crc32 = read_u32(&cd, cursor + 16).ok_or("truncated CD")?;
            let compressed_size = read_u32(&cd, cursor + 20).ok_or("truncated CD")?;
            let uncompressed_size = read_u32(&cd, cursor + 24).ok_or("truncated CD")?;
            let name_len = read_u16(&cd, cursor + 28).ok_or("truncated CD")? as usize;
            let extra_len = read_u16(&cd, cursor + 30).ok_or("truncated CD")? as usize;
            let comment_len = read_u16(&cd, cursor + 32).ok_or("truncated CD")? as usize;
            let disk_start = read_u16(&cd, cursor + 34).ok_or("truncated CD")?;
            let internal_attrs = read_u16(&cd, cursor + 36).ok_or("truncated CD")?;
            let external_attrs = read_u32(&cd, cursor + 38).ok_or("truncated CD")?;
            let local_header_offset = read_u32(&cd, cursor + 42).ok_or("truncated CD")?;
            if compressed_size == u32::MAX
                || uncompressed_size == u32::MAX
                || local_header_offset == u32::MAX
            {
                return Err("ZIP64 entry is not supported".into());
            }
            let name_start = cursor + 46;
            let name_end = name_start + name_len;
            let extra_end = name_end + extra_len;
            let comment_end = extra_end + comment_len;
            let name_bytes = cd.get(name_start..name_end).ok_or("truncated entry name")?;
            let extra = cd
                .get(name_end..extra_end)
                .ok_or("truncated entry extra")?
                .to_vec();
            let comment = cd
                .get(extra_end..comment_end)
                .ok_or("truncated entry comment")?
                .to_vec();
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            entries.push(ZipEntry {
                name,
                version_made,
                version_needed,
                flags,
                method,
                mod_time,
                mod_date,
                crc32,
                compressed_size,
                uncompressed_size,
                disk_start,
                internal_attrs,
                external_attrs,
                local_header_offset,
                extra,
                comment,
            });
            cursor = comment_end;
        }
        Ok(Self {
            file: reader,
            file_len,
            total_inflated: 0,
            entries,
        })
    }

    fn read_raw_entry(
        &mut self,
        entry: &ZipEntry,
        max_compressed: usize,
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        let lfh_offset = entry.local_header_offset as u64;
        if lfh_offset.saturating_add(30) > self.file_len {
            return Err("ZIP local file header out of bounds".into());
        }
        self.file
            .seek(SeekFrom::Start(lfh_offset))
            .map_err(|error| error.to_string())?;
        let mut header = [0u8; 30];
        self.file
            .read_exact(&mut header)
            .map_err(|error| error.to_string())?;
        if header.get(..4) != Some(&LFH_SIG) {
            return Err("corrupt ZIP local file header".into());
        }
        let name_len = read_u16(&header, 26).ok_or("truncated LFH")? as usize;
        let extra_len = read_u16(&header, 28).ok_or("truncated LFH")? as usize;
        let compressed_len = entry.compressed_size as usize;
        let data_offset = lfh_offset
            .checked_add(30)
            .and_then(|offset| offset.checked_add(name_len as u64))
            .and_then(|offset| offset.checked_add(extra_len as u64))
            .ok_or("ZIP local header offset overflow")?;
        let data_end = data_offset
            .checked_add(entry.compressed_size as u64)
            .ok_or("ZIP entry size overflow")?;
        if data_end > self.file_len {
            return Err("ZIP entry compressed size exceeds archive bounds".into());
        }
        if compressed_len > max_compressed {
            return Err("ZIP entry compressed size exceeds inspection limit".into());
        }
        self.file
            .seek(SeekFrom::Current(name_len as i64))
            .map_err(|error| error.to_string())?;
        let mut local_extra = Vec::new();
        if extra_len > 0 {
            local_extra
                .try_reserve_exact(extra_len)
                .map_err(|_| "ZIP extra allocation exceeded memory limit".to_owned())?;
            local_extra.resize(extra_len, 0);
            self.file
                .read_exact(&mut local_extra)
                .map_err(|error| error.to_string())?;
        }
        let mut compressed = Vec::new();
        compressed
            .try_reserve_exact(compressed_len)
            .map_err(|_| "ZIP entry allocation exceeded memory limit".to_owned())?;
        compressed.resize(compressed_len, 0);
        self.file
            .read_exact(&mut compressed)
            .map_err(|error| error.to_string())?;
        Ok((local_extra, compressed))
    }

    fn read_decompressed(&mut self, entry: &ZipEntry, max_bytes: usize) -> Result<Vec<u8>, String> {
        let remaining = MAX_ARCHIVE_INFLATED_BYTES.saturating_sub(self.total_inflated);
        let effective_max = max_bytes.min(remaining);
        if effective_max == 0 || (entry.uncompressed_size as usize) > effective_max {
            return Err("entry exceeds inspection limit".into());
        }
        let max_compressed = match entry.method {
            0 => effective_max,
            8 => effective_max.saturating_add(64 * 1024),
            other => return Err(format!("unsupported ZIP compression method {other}")),
        };
        let (_, compressed) = self.read_raw_entry(entry, max_compressed)?;
        let out = match entry.method {
            0 => compressed,
            8 => {
                let mut decoder = DeflateDecoder::new(compressed.as_slice());
                let mut out = Vec::new();
                let prealloc = (entry.uncompressed_size as usize)
                    .min(effective_max)
                    .min(1024 * 1024);
                let _ = out.try_reserve(prealloc);
                decoder
                    .by_ref()
                    .take((effective_max as u64) + 1)
                    .read_to_end(&mut out)
                    .map_err(|error| format!("could not inflate ZIP entry: {error}"))?;
                if out.len() > effective_max {
                    return Err("entry exceeds inspection limit".into());
                }
                out
            }
            other => return Err(format!("unsupported ZIP compression method {other}")),
        };
        self.total_inflated = self.total_inflated.saturating_add(out.len());
        Ok(out)
    }

    pub(crate) fn read_entry(
        &mut self,
        name: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
            .cloned()
        else {
            return Ok(None);
        };
        self.read_decompressed(&entry, max_bytes).map(Some)
    }

    pub(crate) fn read_entry_required(
        &mut self,
        name: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        self.read_entry(name, max_bytes)?
            .ok_or_else(|| format!("archive is missing required entry '{name}'"))
    }

    fn read_entry_by_name(&mut self, name: &str, max_bytes: usize) -> Option<Vec<u8>> {
        self.read_entry(name, max_bytes).ok().flatten()
    }
}

pub(crate) fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c == '\t' || c == '\n' || c == '\r' || c >= ' ' => out.push(c),
            _ => {}
        }
    }
    out
}

pub(crate) struct ZipBuilder {
    entries: Vec<(String, Vec<u8>)>,
}

impl ZipBuilder {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(crate) fn add_entry(&mut self, name: impl Into<String>, data: Vec<u8>) {
        self.entries.push((name.into(), data));
    }

    pub(crate) fn finish_bytes(self) -> Result<Vec<u8>, String> {
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<(String, u32, u32, u32, u16, u32)> =
            Vec::with_capacity(self.entries.len());

        for (name, plain) in self.entries {
            let local_offset = u32::try_from(out.len()).map_err(|_| "ZIP archive exceeds 4 GiB")?;
            let crc = crc32_of(&plain);
            let uncompressed_len =
                u32::try_from(plain.len()).map_err(|_| "ZIP entry exceeds 4 GiB")?;
            let deflated = deflate_bytes(&plain)?;
            let (method, payload): (u16, &[u8]) = if deflated.len() < plain.len() {
                (8, &deflated)
            } else {
                (0, &plain)
            };
            let compressed_len =
                u32::try_from(payload.len()).map_err(|_| "ZIP entry exceeds 4 GiB")?;
            let name_bytes = name.as_bytes();
            let name_len =
                u16::try_from(name_bytes.len()).map_err(|_| "ZIP entry name too long")?;

            let mut lfh = [0u8; 30];
            lfh[0..4].copy_from_slice(&LFH_SIG);
            lfh[4..6].copy_from_slice(&20u16.to_le_bytes());
            lfh[6..8].copy_from_slice(&0x0800u16.to_le_bytes());
            lfh[8..10].copy_from_slice(&method.to_le_bytes());
            lfh[14..18].copy_from_slice(&crc.to_le_bytes());
            lfh[18..22].copy_from_slice(&compressed_len.to_le_bytes());
            lfh[22..26].copy_from_slice(&uncompressed_len.to_le_bytes());
            lfh[26..28].copy_from_slice(&name_len.to_le_bytes());

            out.extend_from_slice(&lfh);
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(payload);

            central.push((
                name,
                crc,
                compressed_len,
                uncompressed_len,
                method,
                local_offset,
            ));
        }

        let cd_offset = u32::try_from(out.len()).map_err(|_| "ZIP archive exceeds 4 GiB")?;
        let cd_start = out.len();
        let total_entries = u16::try_from(central.len()).map_err(|_| "too many ZIP entries")?;
        for (name, crc, compressed_len, uncompressed_len, method, local_offset) in &central {
            let name_bytes = name.as_bytes();
            let name_len =
                u16::try_from(name_bytes.len()).map_err(|_| "ZIP entry name too long")?;
            let mut cdh = [0u8; 46];
            cdh[0..4].copy_from_slice(&CD_SIG);
            cdh[4..6].copy_from_slice(&20u16.to_le_bytes());
            cdh[6..8].copy_from_slice(&20u16.to_le_bytes());
            cdh[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
            cdh[10..12].copy_from_slice(&method.to_le_bytes());
            cdh[16..20].copy_from_slice(&crc.to_le_bytes());
            cdh[20..24].copy_from_slice(&compressed_len.to_le_bytes());
            cdh[24..28].copy_from_slice(&uncompressed_len.to_le_bytes());
            cdh[28..30].copy_from_slice(&name_len.to_le_bytes());
            cdh[42..46].copy_from_slice(&local_offset.to_le_bytes());

            out.extend_from_slice(&cdh);
            out.extend_from_slice(name_bytes);
        }

        let cd_size = u32::try_from(out.len().saturating_sub(cd_start))
            .map_err(|_| "central directory too large")?;
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&EOCD_SIG);
        eocd[8..10].copy_from_slice(&total_entries.to_le_bytes());
        eocd[10..12].copy_from_slice(&total_entries.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&eocd);
        Ok(out)
    }
}

fn unescape_xml(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((entity, tail)) = after.split_once(';') else {
            out.push('&');
            out.push_str(after);
            return out;
        };
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with('#') => {
                let code = if let Some(hex) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    entity
                        .strip_prefix('#')
                        .and_then(|digits| digits.parse::<u32>().ok())
                };
                if let Some(ch) = code.and_then(char::from_u32) {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Sheet names from an `.xlsx` / `.xlsm` workbook, in workbook order.
pub fn xlsx_sheet_names(path: &Path) -> Option<Vec<String>> {
    let mut zip = ZipReader::open(path).ok()?;
    let bytes = zip.read_entry_by_name("xl/workbook.xml", MAX_XML_BYTES)?;
    let xml = std::str::from_utf8(&bytes).ok()?;
    let mut sheets = Vec::new();
    for caps in XLSX_SHEET_TAG.captures_iter(xml) {
        let name = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| unescape_xml(m.as_str()).trim().to_owned())
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            sheets.push(name);
        }
    }
    (!sheets.is_empty()).then_some(sheets)
}

/// Sheet names from an `.ods` OpenDocument spreadsheet, in workbook order.
pub fn ods_sheet_names(path: &Path) -> Option<Vec<String>> {
    let mut zip = ZipReader::open(path).ok()?;
    let bytes = zip.read_entry_by_name("content.xml", MAX_XML_BYTES)?;
    let xml = std::str::from_utf8(&bytes).ok()?;
    let mut sheets = Vec::new();
    for caps in ODS_TABLE_TAG.captures_iter(xml) {
        let name = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| unescape_xml(m.as_str()).trim().to_owned())
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            sheets.push(name);
        }
    }
    (!sheets.is_empty()).then_some(sheets)
}

/// Number of slides in a `.pptx` deck, read directly from the ZIP central directory.
pub fn pptx_slide_count(path: &Path) -> Option<u32> {
    let zip = ZipReader::open(path).ok()?;
    let mut count = 0u32;
    for entry in &zip.entries {
        let lower = entry.name.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("ppt/slides/slide") else {
            continue;
        };
        let Some(digits) = rest.strip_suffix(".xml") else {
            continue;
        };
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            count = count.saturating_add(1);
        }
    }
    (count > 0).then_some(count)
}

/// Page count from a `.docx` file's `docProps/app.xml`, when present.
pub fn docx_page_count(path: &Path) -> Option<u32> {
    let mut zip = ZipReader::open(path).ok()?;
    let bytes = zip.read_entry_by_name("docProps/app.xml", 256 * 1024)?;
    let xml = std::str::from_utf8(&bytes).ok()?;
    let caps = DOCX_PAGES_TAG.captures(xml)?;
    let count = caps.get(1)?.as_str().parse::<u32>().ok()?;
    (count > 0).then_some(count)
}

fn is_notes_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("ppt/notesslides/") || lower.starts_with("ppt/notesmasters/")
}

fn is_slide_rels(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("ppt/slides/_rels/") && lower.ends_with(".rels")
}

fn deflate_bytes(plain: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(plain)
        .map_err(|error| format!("could not compress entry: {error}"))?;
    encoder
        .finish()
        .map_err(|error| format!("could not finish compression: {error}"))
}

fn crc32_of(plain: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(plain);
    crc.sum()
}

/// Copies `src` to `dst` with speaker notes (`ppt/notesSlides/*`, `ppt/notesMasters/*`, and their
/// relationships/content-type overrides) removed so speaker notes never leave the app on share.
/// Returns `Ok(false)` without writing `dst` when `src` contains no speaker notes.
pub fn strip_pptx_speaker_notes(src: &Path, dst: &Path) -> Result<bool, String> {
    let mut zip = ZipReader::open(src)?;
    if !zip.entries.iter().any(|entry| is_notes_part(&entry.name)) {
        return Ok(false);
    }

    let entries = zip.entries.clone();
    let out_file =
        File::create(dst).map_err(|error| format!("could not stage sanitized deck: {error}"))?;
    let mut out = BufWriter::new(out_file);
    let mut written_entries: Vec<(ZipEntry, u32)> = Vec::with_capacity(entries.len());
    let mut offset = 0u64;

    for mut entry in entries {
        if is_notes_part(&entry.name) {
            continue;
        }
        let (local_extra, compressed) = if is_slide_rels(&entry.name) {
            let plain = zip.read_decompressed(&entry, MAX_XML_BYTES)?;
            let xml = String::from_utf8_lossy(&plain);
            let stripped = NOTES_REL_TAG.replace_all(&xml, "");
            let new_plain = stripped.as_bytes();
            let new_compressed = deflate_bytes(new_plain)?;
            entry.method = 8;
            entry.flags &= !0x0008;
            entry.crc32 = crc32_of(new_plain);
            entry.compressed_size =
                u32::try_from(new_compressed.len()).map_err(|_| "sanitized entry too large")?;
            entry.uncompressed_size =
                u32::try_from(new_plain.len()).map_err(|_| "sanitized entry too large")?;
            (Vec::new(), new_compressed)
        } else if entry.name.eq_ignore_ascii_case("[Content_Types].xml") {
            let plain = zip.read_decompressed(&entry, MAX_XML_BYTES)?;
            let xml = String::from_utf8_lossy(&plain);
            let stripped = NOTES_OVERRIDE_TAG.replace_all(&xml, "");
            let new_plain = stripped.as_bytes();
            let new_compressed = deflate_bytes(new_plain)?;
            entry.method = 8;
            entry.flags &= !0x0008;
            entry.crc32 = crc32_of(new_plain);
            entry.compressed_size =
                u32::try_from(new_compressed.len()).map_err(|_| "sanitized entry too large")?;
            entry.uncompressed_size =
                u32::try_from(new_plain.len()).map_err(|_| "sanitized entry too large")?;
            (Vec::new(), new_compressed)
        } else {
            let (local_extra, raw) = zip.read_raw_entry(&entry, MAX_RAW_ENTRY_BYTES)?;
            // Clear data-descriptor flag because we write exact CRC32 and sizes directly in LFH.
            entry.flags &= !0x0008;
            (local_extra, raw)
        };

        let local_offset = u32::try_from(offset).map_err(|_| "sanitized deck exceeds 4 GiB")?;
        let name_bytes = entry.name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "entry name too long")?;
        let extra_len = u16::try_from(local_extra.len()).map_err(|_| "entry extra too long")?;

        let mut lfh = [0u8; 30];
        lfh[0..4].copy_from_slice(&LFH_SIG);
        lfh[4..6].copy_from_slice(&entry.version_needed.to_le_bytes());
        lfh[6..8].copy_from_slice(&entry.flags.to_le_bytes());
        lfh[8..10].copy_from_slice(&entry.method.to_le_bytes());
        lfh[10..12].copy_from_slice(&entry.mod_time.to_le_bytes());
        lfh[12..14].copy_from_slice(&entry.mod_date.to_le_bytes());
        lfh[14..18].copy_from_slice(&entry.crc32.to_le_bytes());
        lfh[18..22].copy_from_slice(&entry.compressed_size.to_le_bytes());
        lfh[22..26].copy_from_slice(&entry.uncompressed_size.to_le_bytes());
        lfh[26..28].copy_from_slice(&name_len.to_le_bytes());
        lfh[28..30].copy_from_slice(&extra_len.to_le_bytes());

        out.write_all(&lfh).map_err(|error| error.to_string())?;
        out.write_all(name_bytes)
            .map_err(|error| error.to_string())?;
        out.write_all(&local_extra)
            .map_err(|error| error.to_string())?;
        out.write_all(&compressed)
            .map_err(|error| error.to_string())?;

        offset = offset
            .saturating_add(30)
            .saturating_add(name_bytes.len() as u64)
            .saturating_add(local_extra.len() as u64)
            .saturating_add(compressed.len() as u64);
        written_entries.push((entry, local_offset));
    }

    let cd_offset = u32::try_from(offset).map_err(|_| "sanitized deck exceeds 4 GiB")?;
    let mut cd_size = 0u64;
    let total_entries = u16::try_from(written_entries.len()).map_err(|_| "too many ZIP entries")?;
    for (entry, local_offset) in &written_entries {
        let name_bytes = entry.name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "entry name too long")?;
        let extra_len = u16::try_from(entry.extra.len()).map_err(|_| "entry extra too long")?;
        let comment_len =
            u16::try_from(entry.comment.len()).map_err(|_| "entry comment too long")?;

        let mut cdh = [0u8; 46];
        cdh[0..4].copy_from_slice(&CD_SIG);
        cdh[4..6].copy_from_slice(&entry.version_made.to_le_bytes());
        cdh[6..8].copy_from_slice(&entry.version_needed.to_le_bytes());
        cdh[8..10].copy_from_slice(&entry.flags.to_le_bytes());
        cdh[10..12].copy_from_slice(&entry.method.to_le_bytes());
        cdh[12..14].copy_from_slice(&entry.mod_time.to_le_bytes());
        cdh[14..16].copy_from_slice(&entry.mod_date.to_le_bytes());
        cdh[16..20].copy_from_slice(&entry.crc32.to_le_bytes());
        cdh[20..24].copy_from_slice(&entry.compressed_size.to_le_bytes());
        cdh[24..28].copy_from_slice(&entry.uncompressed_size.to_le_bytes());
        cdh[28..30].copy_from_slice(&name_len.to_le_bytes());
        cdh[30..32].copy_from_slice(&extra_len.to_le_bytes());
        cdh[32..34].copy_from_slice(&comment_len.to_le_bytes());
        cdh[34..36].copy_from_slice(&entry.disk_start.to_le_bytes());
        cdh[36..38].copy_from_slice(&entry.internal_attrs.to_le_bytes());
        cdh[38..42].copy_from_slice(&entry.external_attrs.to_le_bytes());
        cdh[42..46].copy_from_slice(&local_offset.to_le_bytes());

        out.write_all(&cdh).map_err(|error| error.to_string())?;
        out.write_all(name_bytes)
            .map_err(|error| error.to_string())?;
        out.write_all(&entry.extra)
            .map_err(|error| error.to_string())?;
        out.write_all(&entry.comment)
            .map_err(|error| error.to_string())?;

        cd_size = cd_size
            .saturating_add(46)
            .saturating_add(name_bytes.len() as u64)
            .saturating_add(entry.extra.len() as u64)
            .saturating_add(entry.comment.len() as u64);
    }

    let cd_size_u32 = u32::try_from(cd_size).map_err(|_| "central directory too large")?;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&EOCD_SIG);
    eocd[8..10].copy_from_slice(&total_entries.to_le_bytes());
    eocd[10..12].copy_from_slice(&total_entries.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size_u32.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    out.write_all(&eocd).map_err(|error| error.to_string())?;
    out.flush().map_err(|error| error.to_string())?;
    Ok(true)
}
