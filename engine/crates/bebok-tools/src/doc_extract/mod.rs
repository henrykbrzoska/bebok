//! Native text extraction for documents (PDF, DOCX, XLSX, PPTX, ODT, EPUB, RTF).
//!
//! Used by `read_file` and by document attachments. The model never sees
//! binary bytes: parsing happens here, in-process, within hard limits, and only
//! plain text leaves this module. Detection is by payload (magic bytes and ZIP
//! entry names), never by the declared MIME type.
//!
//! Flow: [`sniff`] -> [`cache::load`] (full extraction, cached by sha256) ->
//! [`Extracted::render`] with a [`PageWindow`] (`pages="3-7"`).

pub mod cache;
mod odf;
mod ooxml;
mod pdf;

use std::io::{Cursor, Read};

use thiserror::Error;

/// Maximum accepted input size (same ceiling as attachments).
pub const MAX_INPUT_BYTES: usize = 20 * 1024 * 1024;
/// Maximum characters returned to the model in one render.
pub const MAX_OUTPUT_CHARS: usize = 200_000;
/// Total uncompressed bytes we are willing to read out of one ZIP-based document.
pub const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum number of entries in one ZIP-based document.
pub const MAX_ZIP_ENTRIES: usize = 10_000;

#[derive(Debug, Error)]
pub enum DocError {
    #[error("unsupported document format")]
    Unsupported,
    #[error("document is password-protected")]
    Encrypted,
    #[error("document is corrupt or unreadable: {0}")]
    Corrupt(String),
    #[error("document is too large: {0}")]
    TooLarge(String),
    #[error("{0}")]
    BadRange(String),
}

pub type DocResult<T> = Result<T, DocError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocKind {
    Pdf,
    Docx,
    Xlsx,
    Pptx,
    Odt,
    Rtf,
    Epub,
}

impl DocKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Docx => "DOCX",
            Self::Xlsx => "XLSX",
            Self::Pptx => "PPTX",
            Self::Odt => "ODT",
            Self::Rtf => "RTF",
            Self::Epub => "EPUB",
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Self::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            }
            Self::Odt => "application/vnd.oasis.opendocument.text",
            Self::Rtf => "application/rtf",
            Self::Epub => "application/epub+zip",
        }
    }

    /// Map a declared MIME type (client or HTTP input) to a kind. Advisory only:
    /// callers must still run [`sniff`] on the payload.
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        let mt = media_type.split(';').next()?.trim().to_ascii_lowercase();
        [
            Self::Pdf,
            Self::Docx,
            Self::Xlsx,
            Self::Pptx,
            Self::Odt,
            Self::Rtf,
            Self::Epub,
        ]
        .into_iter()
        .find(|k| k.media_type() == mt)
        .or_else(|| (mt == "text/rtf").then_some(Self::Rtf))
    }

    /// Map a file extension to a kind. Advisory only, used when sniffing is inconclusive.
    pub fn from_extension(name: &str) -> Option<Self> {
        let ext = name.rsplit('.').next()?.to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Some(Self::Pdf),
            "docx" => Some(Self::Docx),
            "xlsx" => Some(Self::Xlsx),
            "pptx" => Some(Self::Pptx),
            "odt" => Some(Self::Odt),
            "rtf" => Some(Self::Rtf),
            "epub" => Some(Self::Epub),
            _ => None,
        }
    }

    /// Whether the document is split into addressable units (`pages="..."` applies).
    pub fn has_units(self) -> bool {
        matches!(self, Self::Pdf | Self::Pptx | Self::Xlsx | Self::Epub)
    }

    /// Human name of one unit, used in headers.
    pub fn unit_name(self) -> &'static str {
        match self {
            Self::Pdf => "page",
            Self::Pptx => "slide",
            Self::Xlsx => "sheet",
            Self::Epub => "chapter",
            _ => "section",
        }
    }
}

/// Detect the document kind from the payload. `None` means "not a document we
/// handle" (plain text, images, unknown binaries), not an error.
pub fn sniff(bytes: &[u8]) -> Option<DocKind> {
    if bytes.starts_with(b"%PDF-") {
        return Some(DocKind::Pdf);
    }
    if bytes.starts_with(b"{\\rtf") {
        return Some(DocKind::Rtf);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return sniff_zip(bytes);
    }
    None
}

fn sniff_zip(bytes: &[u8]) -> Option<DocKind> {
    let mut zip = Zip::open(bytes).ok()?;
    if let Ok(Some(mimetype)) = zip.read_string("mimetype") {
        match mimetype.trim() {
            "application/epub+zip" => return Some(DocKind::Epub),
            "application/vnd.oasis.opendocument.text" => return Some(DocKind::Odt),
            _ => {}
        }
    }
    if zip.has("word/document.xml") {
        Some(DocKind::Docx)
    } else if zip.has("xl/workbook.xml") {
        Some(DocKind::Xlsx)
    } else if zip.has("ppt/presentation.xml") {
        Some(DocKind::Pptx)
    } else {
        None
    }
}

/// 1-based inclusive unit window parsed from `pages="3"`, `"3-7"`, `"3-"`, `"-7"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageWindow {
    first: Option<usize>,
    last: Option<usize>,
}

impl PageWindow {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn is_all(&self) -> bool {
        self.first.is_none() && self.last.is_none()
    }

    pub fn parse(spec: &str) -> DocResult<Self> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Ok(Self::all());
        }
        let bad =
            || DocError::BadRange(format!("invalid pages '{spec}': use e.g. 3, 3-7, 3- or -7"));
        let (first, last) = match spec.split_once('-') {
            None => {
                let n = spec.parse::<usize>().map_err(|_| bad())?;
                (Some(n), Some(n))
            }
            Some((a, b)) => {
                let a = a.trim();
                let b = b.trim();
                let first = if a.is_empty() {
                    None
                } else {
                    Some(a.parse::<usize>().map_err(|_| bad())?)
                };
                let last = if b.is_empty() {
                    None
                } else {
                    Some(b.parse::<usize>().map_err(|_| bad())?)
                };
                (first, last)
            }
        };
        if first == Some(0) || last == Some(0) {
            return Err(bad());
        }
        if let (Some(f), Some(l)) = (first, last)
            && f > l
        {
            return Err(bad());
        }
        Ok(Self { first, last })
    }

    pub fn contains(&self, unit: usize) -> bool {
        self.first.is_none_or(|f| unit >= f) && self.last.is_none_or(|l| unit <= l)
    }
}

/// One addressable part of a document: a PDF page, PPTX slide, XLSX sheet,
/// EPUB chapter. Single-unit formats (DOCX, ODT, RTF) have one unit.
#[derive(Debug, Clone)]
pub struct Unit {
    /// 1-based position in the document.
    pub index: usize,
    /// Display label, e.g. "Sales" for a sheet, or empty for numbered units.
    pub label: String,
    pub text: String,
}

/// Full extraction result. Cheap to window with [`Extracted::render`].
#[derive(Debug, Clone)]
pub struct Extracted {
    pub kind: DocKind,
    pub title: Option<String>,
    pub units: Vec<Unit>,
    /// Non-fatal notes (e.g. "embedded images skipped", "no text layer").
    pub warnings: Vec<String>,
}

impl Extracted {
    pub fn new(kind: DocKind) -> Self {
        Self {
            kind,
            title: None,
            units: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub fn push_unit(&mut self, label: impl Into<String>, text: impl Into<String>) {
        let index = self.units.len() + 1;
        self.units.push(Unit {
            index,
            label: label.into(),
            text: text.into(),
        });
    }

    /// True when at least one unit contains non-whitespace text.
    /// `false` for a scanned PDF (no text layer): callers report that, not an error.
    pub fn has_text(&self) -> bool {
        self.units.iter().any(|u| !u.text.trim().is_empty())
    }

    /// Render the units selected by `window`, with headers for unit-based formats.
    /// Output is capped at [`MAX_OUTPUT_CHARS`] on a char boundary, with a marker.
    pub fn render(&self, window: &PageWindow) -> DocResult<String> {
        let mut out = String::new();
        let mut warnings = self.warnings.clone();

        if self.kind.has_units() {
            let selected: Vec<&Unit> = self
                .units
                .iter()
                .filter(|u| window.contains(u.index))
                .collect();
            if selected.is_empty() && !self.units.is_empty() {
                return Err(DocError::BadRange(format!(
                    "{} '{}' is out of range: document has {} {}s",
                    self.kind.unit_name(),
                    window_spec(window),
                    self.units.len(),
                    self.kind.unit_name(),
                )));
            }
            for u in selected {
                let header = if u.label.is_empty() {
                    format!("--- {} {} ---", self.kind.unit_name(), u.index)
                } else {
                    format!("--- {} {}: {} ---", self.kind.unit_name(), u.index, u.label)
                };
                out.push_str(&header);
                out.push('\n');
                out.push_str(u.text.trim_end());
                out.push_str("\n\n");
            }
        } else {
            if !window.is_all() {
                warnings.push(format!("pages ignored: {} has no pages", self.kind.label()));
            }
            for u in &self.units {
                out.push_str(u.text.trim_end());
                out.push('\n');
            }
        }

        let mut out = out.trim_end().to_string();
        if out.chars().count() > MAX_OUTPUT_CHARS {
            let cut = out
                .char_indices()
                .nth(MAX_OUTPUT_CHARS)
                .map(|(i, _)| i)
                .unwrap_or(out.len());
            out.truncate(cut);
            warnings.push(format!(
                "output truncated at {MAX_OUTPUT_CHARS} characters; narrow the range with pages=\"...\""
            ));
        }
        for w in warnings {
            out.push_str(&format!("\n[doc: {w}]"));
        }
        Ok(out)
    }
}

fn window_spec(w: &PageWindow) -> String {
    match (w.first, w.last) {
        (Some(f), Some(l)) if f == l => f.to_string(),
        (Some(f), Some(l)) => format!("{f}-{l}"),
        (Some(f), None) => format!("{f}-"),
        (None, Some(l)) => format!("-{l}"),
        (None, None) => "all".into(),
    }
}

/// Parse a document fully (no cache). Prefer [`cache::load`] from callers.
pub fn parse(kind: DocKind, bytes: &[u8]) -> DocResult<Extracted> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(DocError::TooLarge(format!(
            "max {} MB",
            MAX_INPUT_BYTES / 1024 / 1024
        )));
    }
    match kind {
        DocKind::Pdf => pdf::extract(bytes),
        DocKind::Docx | DocKind::Xlsx | DocKind::Pptx => ooxml::extract(kind, bytes),
        DocKind::Odt | DocKind::Epub | DocKind::Rtf => odf::extract(kind, bytes),
    }
}

/// Bounded reader over a ZIP-based document. Only reads by exact entry name, so
/// nothing is written to disk and paths inside the archive cannot escape anything.
pub(crate) struct Zip<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    budget: u64,
}

impl<'a> Zip<'a> {
    pub(crate) fn open(bytes: &'a [u8]) -> DocResult<Self> {
        let archive = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|e| DocError::Corrupt(format!("zip: {e}")))?;
        if archive.len() > MAX_ZIP_ENTRIES {
            return Err(DocError::TooLarge(format!(
                "archive has {} entries",
                archive.len()
            )));
        }
        Ok(Self {
            archive,
            budget: MAX_UNPACKED_BYTES,
        })
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    #[allow(dead_code)] // for engines that enumerate entries (e.g. EPUB fallbacks)
    pub(crate) fn names(&self) -> Vec<String> {
        self.archive.file_names().map(str::to_string).collect()
    }

    /// Read one entry, charging its uncompressed size against the shared budget.
    /// `Ok(None)` when the entry does not exist.
    pub(crate) fn read(&mut self, name: &str) -> DocResult<Option<Vec<u8>>> {
        let Ok(file) = self.archive.by_name(name) else {
            return Ok(None);
        };
        let declared = file.size();
        if declared > self.budget {
            return Err(DocError::TooLarge(format!(
                "unpacked content exceeds {} MB",
                MAX_UNPACKED_BYTES / 1024 / 1024
            )));
        }
        // Read at most budget+1 so a lying header cannot blow past the limit.
        let mut buf = Vec::new();
        file.take(self.budget + 1)
            .read_to_end(&mut buf)
            .map_err(|e| DocError::Corrupt(format!("{name}: {e}")))?;
        let n = buf.len() as u64;
        if n > self.budget {
            return Err(DocError::TooLarge(format!(
                "unpacked content exceeds {} MB",
                MAX_UNPACKED_BYTES / 1024 / 1024
            )));
        }
        self.budget -= n;
        Ok(Some(buf))
    }

    pub(crate) fn read_string(&mut self, name: &str) -> DocResult<Option<String>> {
        Ok(self
            .read(name)?
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_parsing() {
        assert!(PageWindow::parse("").unwrap().is_all());
        let w = PageWindow::parse("3-7").unwrap();
        assert!(!w.contains(2) && w.contains(3) && w.contains(7) && !w.contains(8));
        assert!(PageWindow::parse("3-").unwrap().contains(900));
        assert!(PageWindow::parse("-2").unwrap().contains(1));
        assert!(PageWindow::parse("0").is_err());
        assert!(PageWindow::parse("7-3").is_err());
        assert!(PageWindow::parse("abc").is_err());
    }

    #[test]
    fn sniff_plain_text_is_not_a_document() {
        assert_eq!(sniff(b"hello world"), None);
        assert_eq!(sniff(b"\x89PNG\r\n"), None);
    }

    #[test]
    fn sniff_pdf_and_rtf_by_magic() {
        assert_eq!(sniff(b"%PDF-1.7\n..."), Some(DocKind::Pdf));
        assert_eq!(sniff(b"{\\rtf1\\ansi hi}"), Some(DocKind::Rtf));
    }

    #[test]
    fn declared_mime_is_advisory_only() {
        assert_eq!(
            DocKind::from_media_type("application/pdf; charset=x"),
            Some(DocKind::Pdf)
        );
        assert_eq!(DocKind::from_media_type("text/plain"), None);
    }

    #[test]
    fn render_windows_units_and_rejects_out_of_range() {
        let mut e = Extracted::new(DocKind::Pdf);
        e.push_unit("", "one");
        e.push_unit("", "two");
        e.push_unit("", "three");
        let out = e.render(&PageWindow::parse("2-3").unwrap()).unwrap();
        assert!(out.starts_with("--- page 2 ---\ntwo"));
        assert!(!out.contains("one"));
        assert!(e.render(&PageWindow::parse("9").unwrap()).is_err());
    }
}
