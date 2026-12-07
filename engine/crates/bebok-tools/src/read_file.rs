use std::path::Path;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::doc_extract::{self, DocError, DocKind, Extracted, MAX_INPUT_BYTES, PageWindow};
use crate::pathguard::resolve_in_root;
use crate::tool::{Tool, ToolCtx, ToolOutput};

/// Read a UTF-8 text file from disk, optionally a line range.
///
/// Documents (PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB) are detected by content
/// and returned as extracted plain text instead of raw bytes.
pub struct ReadFile;

/// Magic prefixes that make a file a document candidate (see `doc_extract::sniff`).
const DOC_MAGICS: [&[u8]; 3] = [b"%PDF-", b"{\\rtf", b"PK\x03\x04"];

/// Outcome of probing a file for a document payload.
enum Probe {
    /// Not a document we handle: use the plain text path.
    Text,
    /// A sniffed document plus its full bytes.
    Doc(DocKind, Vec<u8>),
    /// A document candidate that cannot be read (e.g. too large).
    Error(String),
}

impl ReadFile {
    /// Slice `offset`/`limit` out of `text`.
    ///
    /// `offset` is 1-based (line 1 = start of file); `limit` counts lines.
    /// Returns the sliced text plus a trailing marker describing the window
    /// and how to see more, so the model never has to shell out to `head`,
    /// `sed -n` or a throw-away script just to read a fragment.
    fn slice(text: &str, offset: usize, limit: Option<usize>) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let start = offset.max(1);

        if total == 0 {
            return "[read_file: empty file]".to_string();
        }
        if start > total {
            return format!("[read_file: file has {total} lines; offset {start} is past the end]");
        }

        let end = match limit {
            Some(l) if l > 0 => start.saturating_add(l - 1).min(total),
            _ => total,
        };

        let mut out = lines[start - 1..end].join("\n");
        if start != 1 || end != total {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[read_file: lines {start}-{end} of {total}"));
            if end < total {
                out.push_str(&format!("; {} more, pass offset={}", total - end, end + 1));
            }
            out.push(']');
        }
        out
    }

    /// Cheap content probe: read 8 bytes, and only for a document magic check
    /// the size, read the whole file and run [`doc_extract::sniff`]. Any I/O
    /// problem falls back to the text path so its error messages stay unchanged.
    async fn probe(full: &Path) -> Probe {
        let Ok(file) = tokio::fs::File::open(full).await else {
            return Probe::Text;
        };
        let mut head = Vec::with_capacity(8);
        if file.take(8).read_to_end(&mut head).await.is_err() {
            return Probe::Text;
        }
        if !DOC_MAGICS.iter().any(|m| head.starts_with(m)) {
            return Probe::Text;
        }
        let Ok(meta) = tokio::fs::metadata(full).await else {
            return Probe::Text;
        };
        if meta.len() > MAX_INPUT_BYTES as u64 {
            return Probe::Error(format!(
                "document too large (max {} MB)",
                MAX_INPUT_BYTES / 1024 / 1024
            ));
        }
        let Ok(bytes) = tokio::fs::read(full).await else {
            return Probe::Text;
        };
        match doc_extract::sniff(&bytes) {
            Some(kind) => Probe::Doc(kind, bytes),
            None => Probe::Text,
        }
    }

    /// Map an extraction error to the message shown after `error: `.
    fn doc_error(kind: DocKind, e: DocError) -> String {
        match e {
            DocError::Encrypted => "document is password-protected; cannot extract text".into(),
            DocError::Corrupt(m) => format!("document is corrupt or unreadable: {m}"),
            e @ DocError::TooLarge(_) => e.to_string(),
            DocError::BadRange(m) => m,
            DocError::Unsupported => {
                format!("text extraction for {} is not supported yet", kind.label())
            }
        }
    }

    /// `"1 page"`, `"3 sheets"`.
    fn count(kind: DocKind, n: usize) -> String {
        let unit = kind.unit_name();
        if n == 1 {
            format!("1 {unit}")
        } else {
            format!("{n} {unit}s")
        }
    }

    /// Build the model-facing output for an extracted document: a header line,
    /// then the rendered text. Pure, so the formats are unit-testable.
    ///
    /// `pages` selects units of PDF/PPTX/XLSX/EPUB. `offset`/`limit` slice the
    /// rendered lines of single-unit formats (DOCX/ODT/RTF) only; unit-based
    /// formats are windowed with `pages` and ignore them.
    /// `Err` carries the message to report after `error: `.
    fn render_document(
        doc: &Extracted,
        pages: Option<&str>,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<String, String> {
        let kind = doc.kind;
        let window = match pages {
            Some(spec) => PageWindow::parse(spec).map_err(|e| Self::doc_error(kind, e))?,
            None => PageWindow::all(),
        };

        let mut header = format!("[read_file: {}", kind.label());
        if kind.has_units() {
            header.push_str(&format!(", {}", Self::count(kind, doc.units.len())));
        }
        if let Some(title) = doc
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            header.push_str(&format!(", title: \"{title}\""));
        }

        if !doc.has_text() {
            if kind == DocKind::Pdf {
                header.push_str(
                    ", no text layer — probably a scanned document; OCR is not supported]",
                );
            } else {
                header.push_str(", no text found]");
            }
            return Ok(header);
        }

        let body = doc.render(&window).map_err(|e| Self::doc_error(kind, e))?;

        if kind.has_units() {
            let shown: Vec<usize> = doc
                .units
                .iter()
                .map(|u| u.index)
                .filter(|i| window.contains(*i))
                .collect();
            match (window.is_all(), shown.first(), shown.last()) {
                (false, Some(first), Some(last)) => {
                    let unit = kind.unit_name();
                    if first == last {
                        header.push_str(&format!(", showing {unit} {first}]"));
                    } else {
                        header.push_str(&format!(", showing {unit}s {first}-{last}]"));
                    }
                }
                _ if doc.units.len() > 1 => {
                    header.push_str(&format!(
                        ", text extracted; pass pages=\"1-{}\" for a range]",
                        doc.units.len().min(5)
                    ));
                }
                _ => header.push_str(", text extracted]"),
            }
            Ok(format!("{header}\n{body}"))
        } else {
            header.push_str(", text extracted]");
            let body = if offset <= 1 && limit.is_none() {
                body
            } else {
                Self::slice(&body, offset, limit)
            };
            Ok(format!("{header}\n{body}"))
        }
    }

    async fn read_document(
        path: &str,
        kind: DocKind,
        bytes: Vec<u8>,
        pages: Option<&str>,
        offset: usize,
        limit: Option<usize>,
    ) -> ToolOutput {
        let loaded =
            tokio::task::spawn_blocking(move || doc_extract::cache::load(kind, &bytes)).await;
        let doc = match loaded {
            Ok(Ok(doc)) => doc,
            Ok(Err(e)) => {
                return ToolOutput::new(
                    format!("error: {}", Self::doc_error(kind, e)),
                    "read_file",
                );
            }
            Err(e) => {
                return ToolOutput::new(
                    format!("error: document extraction failed: {e}"),
                    "read_file",
                );
            }
        };
        match Self::render_document(&doc, pages, offset, limit) {
            Ok(out) => {
                let title = match pages {
                    Some(p) if kind.has_units() => format!("read_file {path} (pages {p})"),
                    _ => format!("read_file {path}"),
                };
                ToolOutput::new(out, title)
            }
            Err(m) => ToolOutput::new(format!("error: {m}"), "read_file"),
        }
    }
}

#[async_trait]
impl Tool for ReadFile {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "Read a UTF-8 text file from disk and return its contents. Use `offset`/`limit` to read a fragment of a large file instead of running `head`/`sed`/`node`. Documents (PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB) are detected by content and returned as extracted plain text (no OCR: scanned PDFs have no text); use `pages` to read a range of PDF pages, PPTX slides, XLSX sheets or EPUB chapters."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the file, relative to the project root."
                },
                "offset": {
                    "type": "integer",
                    "description": "1-based line number to start reading from. Omit to read from the first line. For documents applies to the extracted text of DOCX/ODT/RTF only."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of lines to return. Omit to read to the end of the file. For documents applies to the extracted text of DOCX/ODT/RTF only."
                },
                "pages": {
                    "type": "string",
                    "description": "Documents only (PDF pages, PPTX slides, XLSX sheets, EPUB chapters): 1-based range like \"3\", \"3-7\", \"3-\" or \"-7\"."
                }
            },
            "required": ["path"]
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolOutput::new("error: missing required parameter 'path'", "read_file");
        };
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .filter(|v| *v > 0)
            .map(|v| v as usize);

        let full = match resolve_in_root(&ctx.root, path) {
            Ok(full) => full,
            Err(e) => return ToolOutput::new(format!("error: {e}"), "read_file"),
        };
        match Self::probe(&full).await {
            Probe::Text => {}
            Probe::Error(m) => return ToolOutput::new(format!("error: {m}"), "read_file"),
            Probe::Doc(kind, bytes) => {
                let pages = args
                    .get("pages")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|p| !p.is_empty());
                return Self::read_document(path, kind, bytes, pages, offset, limit).await;
            }
        }
        match tokio::fs::read_to_string(&full).await {
            Ok(text) => {
                // A plain whole-file read returns the file verbatim (no
                // marker), so nothing downstream has to un-decorate it.
                let out = if offset <= 1 && limit.is_none() {
                    text
                } else {
                    Self::slice(&text, offset, limit)
                };
                let title = match (offset, limit) {
                    (1, None) => format!("read_file {path}"),
                    (o, Some(l)) => format!("read_file {path} (offset {o}, limit {l})"),
                    (o, None) => format!("read_file {path} (offset {o})"),
                };
                ToolOutput::new(out, title)
            }
            Err(e) => ToolOutput::new(format!("error: failed to read {path}: {e}"), "read_file"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReadFile;
    use crate::doc_extract::{DocKind, Extracted};
    use crate::tool::{Tool, tool_ctx};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    const DOC: &str = "one\ntwo\nthree\nfour\nfive";

    #[test]
    fn whole_file_is_verbatim() {
        assert_eq!(ReadFile::slice(DOC, 1, None), DOC);
    }

    #[test]
    fn offset_and_limit_window() {
        assert_eq!(
            ReadFile::slice(DOC, 2, Some(2)),
            "two\nthree\n[read_file: lines 2-3 of 5; 2 more, pass offset=4]"
        );
        assert_eq!(
            ReadFile::slice(DOC, 4, None),
            "four\nfive\n[read_file: lines 4-5 of 5]"
        );
    }

    #[test]
    fn past_the_end_is_reported_not_panicking() {
        assert_eq!(
            ReadFile::slice(DOC, 99, Some(3)),
            "[read_file: file has 5 lines; offset 99 is past the end]"
        );
        assert_eq!(ReadFile::slice("", 1, None), "[read_file: empty file]");
    }

    #[tokio::test]
    async fn rejects_paths_outside_root() {
        let base = std::env::temp_dir().join(format!("bebok-read-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let outside = base.join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        for path in [
            "../../secret",
            r"..\secret.txt",
            "/tmp/secret",
            r"C:\secret",
            outside.to_str().unwrap(),
        ] {
            let out = ReadFile
                .execute(
                    tool_ctx(root.clone(), String::new(), CancellationToken::new()),
                    json!({ "path": path }),
                )
                .await;
            assert!(out.text.starts_with("error: "), "{path}: {}", out.text);
            assert!(!out.text.contains("secret\n"));
        }
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "secret");
        std::fs::remove_dir_all(base).unwrap();
    }

    fn pdf(pages: &[&str]) -> Extracted {
        let mut e = Extracted::new(DocKind::Pdf);
        for p in pages {
            e.push_unit("", *p);
        }
        e
    }

    #[test]
    fn document_header_whole_and_windowed() {
        let e = pdf(&["one", "two", "three", "four", "five", "six", "seven"]);
        let out = ReadFile::render_document(&e, None, 1, None).unwrap();
        assert!(
            out.starts_with(
                "[read_file: PDF, 7 pages, text extracted; pass pages=\"1-5\" for a range]\n--- page 1 ---\none"
            ),
            "{out}"
        );
        let out = ReadFile::render_document(&e, Some("3-5"), 1, None).unwrap();
        assert!(
            out.starts_with("[read_file: PDF, 7 pages, showing pages 3-5]\n--- page 3 ---\nthree"),
            "{out}"
        );
        assert!(!out.contains("two") && !out.contains("six"));
        let out = ReadFile::render_document(&e, Some("6-"), 1, None).unwrap();
        assert!(
            out.starts_with("[read_file: PDF, 7 pages, showing pages 6-7]"),
            "{out}"
        );
        let out = ReadFile::render_document(&e, Some("2"), 1, None).unwrap();
        assert!(
            out.starts_with("[read_file: PDF, 7 pages, showing page 2]"),
            "{out}"
        );
    }

    #[test]
    fn document_header_singular_title_and_units() {
        let mut e = pdf(&["only"]);
        e.title = Some("Report".into());
        let out = ReadFile::render_document(&e, None, 1, None).unwrap();
        assert_eq!(
            out,
            "[read_file: PDF, 1 page, title: \"Report\", text extracted]\n--- page 1 ---\nonly"
        );

        let mut x = Extracted::new(DocKind::Xlsx);
        x.push_unit("Sales", "a\tb");
        x.push_unit("Costs", "c");
        x.push_unit("Notes", "d");
        let out = ReadFile::render_document(&x, None, 1, None).unwrap();
        assert!(out.starts_with("[read_file: XLSX, 3 sheets, text extracted; pass pages=\"1-3\" for a range]\n--- sheet 1: Sales ---"), "{out}");
    }

    #[test]
    fn single_unit_formats_honour_offset_limit() {
        let mut d = Extracted::new(DocKind::Docx);
        d.push_unit("", "l1\nl2\nl3\nl4");
        let out = ReadFile::render_document(&d, None, 1, None).unwrap();
        assert_eq!(out, "[read_file: DOCX, text extracted]\nl1\nl2\nl3\nl4");
        let out = ReadFile::render_document(&d, None, 2, Some(2)).unwrap();
        assert_eq!(
            out,
            "[read_file: DOCX, text extracted]\nl2\nl3\n[read_file: lines 2-3 of 4; 1 more, pass offset=4]"
        );
    }

    #[test]
    fn no_text_layer_is_reported_not_an_error() {
        let e = pdf(&["", "  \n"]);
        assert_eq!(
            ReadFile::render_document(&e, None, 1, None).unwrap(),
            "[read_file: PDF, 2 pages, no text layer — probably a scanned document; OCR is not supported]"
        );
    }

    #[test]
    fn bad_pages_range_is_an_error_message() {
        let e = pdf(&["one", "two"]);
        let err = ReadFile::render_document(&e, Some("abc"), 1, None).unwrap_err();
        assert!(err.contains("invalid pages 'abc'"), "{err}");
        let err = ReadFile::render_document(&e, Some("9"), 1, None).unwrap_err();
        assert!(
            err.contains("out of range") && err.contains("2 pages"),
            "{err}"
        );
    }

    /// Minimal one-page PDF with a Helvetica text run and an /Info title.
    fn build_pdf(text: &str, title: &str) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let content = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
        let contents_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "Contents" => contents_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let info_id = doc.add_object(dictionary! {
            "Title" => Object::string_literal(title.as_bytes().to_vec()),
        });
        doc.trailer.set("Info", info_id);
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        buf
    }

    #[tokio::test]
    async fn reads_pdf_by_content_and_plain_text_unchanged() {
        let root = std::env::temp_dir().join(format!("bebok-read-doc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        // Misleading extension: detection is by content.
        std::fs::write(root.join("report.bin"), build_pdf("Hello PDF", "Quarterly")).unwrap();
        std::fs::write(root.join("notes.txt"), DOC).unwrap();
        let ctx = || tool_ctx(root.clone(), String::new(), CancellationToken::new());

        let out = ReadFile
            .execute(ctx(), json!({ "path": "report.bin" }))
            .await;
        assert!(
            out.text
                .starts_with("[read_file: PDF, 1 page, title: \"Quarterly\", text extracted]\n"),
            "{}",
            out.text
        );
        assert!(out.text.contains("Hello PDF"), "{}", out.text);

        let out = ReadFile
            .execute(ctx(), json!({ "path": "report.bin", "pages": "4" }))
            .await;
        assert!(
            out.text.starts_with("error: ") && out.text.contains("out of range"),
            "{}",
            out.text
        );

        // `pages` on a plain text file is ignored.
        let out = ReadFile
            .execute(ctx(), json!({ "path": "notes.txt", "pages": "2" }))
            .await;
        assert_eq!(out.text, DOC);

        std::fs::remove_dir_all(root).unwrap();
    }
}
