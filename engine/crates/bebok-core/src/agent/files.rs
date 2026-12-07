//! Validation for file attachments sent with a prompt.
//!
//! Two kinds of attachment are accepted:
//! - UTF-8 text files (source, Markdown, JSON, ...), passed through verbatim;
//! - documents (PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB), detected from the
//!   payload bytes and converted to plain text in-process by
//!   [`bebok_tools::doc_extract`]. The model never sees the binary.
//!
//! Bytes travel as base64 so the same HTTP API works for text and images; the
//! model receives the (extracted) text inline in the user message. The declared
//! media type is advisory: the payload decides.

use base64::Engine;
use bebok_tools::doc_extract::{self, DocError, DocKind, Extracted, PageWindow};
use serde::Deserialize;

use crate::error::{CoreError, Result};

/// Maximum number of non-image files attached to one prompt.
pub const MAX_FILES_PER_PROMPT: usize = 10;
/// Maximum decoded size of one attached file (20 MiB).
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct AgentFileInput {
    pub media_type: String,
    pub data: String,
    #[serde(default)]
    pub name: Option<String>,
}

fn is_text_media_type(media_type: &str) -> bool {
    media_type.starts_with("text/")
        || matches!(
            media_type,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-yaml"
                | "application/yaml"
                | "application/x-sh"
        )
}

/// Validate an attachment and turn it into a persisted file part.
///
/// Blocking: documents are parsed synchronously. From async code use
/// [`validate_files_async`].
pub fn validate_file(input: &AgentFileInput) -> Result<crate::session::Part> {
    let name = input.name.clone().unwrap_or_else(|| "attachment".into());
    if input.data.len() > MAX_FILE_BYTES.saturating_mul(2) {
        return Err(CoreError::Other(format!(
            "file attachment '{name}' is too large (max 20 MB)"
        )));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&input.data)
        .map_err(|_| CoreError::Other(format!("invalid base64 in file attachment '{name}'")))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(CoreError::Other(format!(
            "file attachment '{name}' is too large (max 20 MB)"
        )));
    }

    if let Some(kind) = doc_extract::sniff(&bytes) {
        let text = extract_document(kind, &bytes, &name)?;
        return Ok(crate::session::Part::File {
            media_type: kind.media_type().to_string(),
            name,
            text,
        });
    }

    if let Some(declared) = DocKind::from_media_type(&input.media_type) {
        return Err(CoreError::Other(format!(
            "attached file '{name}': file content does not match its type ({})",
            declared.label()
        )));
    }
    if !is_text_media_type(&input.media_type) {
        return Err(CoreError::Other(format!(
            "unsupported file type '{}' for '{name}': attach a UTF-8 text file or a document \
             (PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB)",
            input.media_type
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| CoreError::Other(format!("attached file '{name}' is not valid UTF-8 text")))?;
    Ok(crate::session::Part::File {
        media_type: input.media_type.clone(),
        name,
        text,
    })
}

/// Extract a document to text prefixed with a one-line header for the model.
fn extract_document(kind: DocKind, bytes: &[u8], name: &str) -> Result<String> {
    let doc = doc_extract::cache::load(kind, bytes).map_err(|e| doc_error(kind, name, e))?;
    let summary = summary(&doc);
    if !doc.has_text() {
        return Ok(format!(
            "[document: {summary}no text layer — probably a scanned document; OCR is not supported]"
        ));
    }
    let body = doc
        .render(&PageWindow::all())
        .map_err(|e| doc_error(kind, name, e))?;
    let mut header = format!("[document: {summary}text extracted");
    if let Some(title) = doc
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        header.push_str(&format!(", title: \"{title}\""));
    }
    header.push(']');
    Ok(format!("{header}\n{body}"))
}

/// `"PDF, 12 pages, "` for unit-based formats, `"DOCX, "` otherwise.
fn summary(doc: &Extracted) -> String {
    let kind = doc.kind;
    if kind.has_units() {
        let n = doc.units.len();
        let plural = if n == 1 { "" } else { "s" };
        format!("{}, {n} {}{plural}, ", kind.label(), kind.unit_name())
    } else {
        format!("{}, ", kind.label())
    }
}

fn doc_error(kind: DocKind, name: &str, e: DocError) -> CoreError {
    let label = kind.label();
    CoreError::Other(match e {
        DocError::Unsupported => {
            format!("cannot read attached file '{name}': {label} documents are not supported yet")
        }
        DocError::Encrypted => format!(
            "cannot read attached file '{name}': the {label} document is password-protected"
        ),
        other => format!("cannot read attached file '{name}' ({label}): {other}"),
    })
}

/// Validate all attachments of one prompt. Blocking (documents are parsed
/// synchronously); from async code use [`validate_files_async`].
pub fn validate_files(inputs: &[AgentFileInput]) -> Result<Vec<crate::session::Part>> {
    if inputs.len() > MAX_FILES_PER_PROMPT {
        return Err(CoreError::Other(format!(
            "too many files: maximum {MAX_FILES_PER_PROMPT} per prompt"
        )));
    }
    inputs.iter().map(validate_file).collect()
}

/// [`validate_files`] on the blocking pool, so document parsing never stalls
/// the async runtime.
pub async fn validate_files_async(
    inputs: Vec<AgentFileInput>,
) -> Result<Vec<crate::session::Part>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || validate_files(&inputs))
        .await
        .map_err(|e| CoreError::Other(format!("file attachment validation failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Part;

    fn input(media_type: &str, bytes: &[u8], name: &str) -> AgentFileInput {
        AgentFileInput {
            media_type: media_type.into(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            name: Some(name.into()),
        }
    }

    fn file_text(part: Part) -> (String, String) {
        match part {
            Part::File {
                media_type, text, ..
            } => (media_type, text),
            other => panic!("expected a file part, got {other:?}"),
        }
    }

    /// Minimal one-page PDF with a Helvetica text run and correct xref offsets.
    fn tiny_pdf(content: &str) -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn plain_text_is_accepted() {
        let part = validate_file(&input("text/plain", b"hello world", "a.txt")).unwrap();
        let (mt, text) = file_text(part);
        assert_eq!(mt, "text/plain");
        assert_eq!(text, "hello world");
    }

    #[test]
    fn non_utf8_non_document_is_rejected() {
        let err = validate_file(&input("text/plain", &[0xff, 0xfe, 0x00, 0x81], "b.txt"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not valid UTF-8"), "{err}");
        let err = validate_file(&input("application/octet-stream", b"\x00\x01", "c.bin"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unsupported file type"), "{err}");
    }

    #[test]
    fn declared_pdf_with_text_bytes_is_rejected() {
        let err = validate_file(&input("application/pdf", b"just some text", "fake.pdf"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match its type"), "{err}");
        assert!(err.contains("fake.pdf"), "{err}");
    }

    #[test]
    fn corrupt_pdf_is_rejected_with_name() {
        let err = validate_file(&input(
            "application/pdf",
            b"%PDF-1.7\n garbage \xff",
            "x.pdf",
        ))
        .unwrap_err()
        .to_string();
        assert!(err.contains("x.pdf"), "{err}");
    }

    #[test]
    fn real_pdf_becomes_file_part_with_text() {
        let pdf = tiny_pdf("BT /F1 12 Tf 72 700 Td (Hello attachment) Tj ET");
        // Declared type is advisory: the payload decides.
        let part = validate_file(&input("", &pdf, "doc.pdf")).unwrap();
        let (mt, text) = file_text(part);
        assert_eq!(mt, "application/pdf");
        assert!(
            text.starts_with("[document: PDF, 1 page, text extracted]"),
            "{text}"
        );
        assert!(text.contains("Hello attachment"), "{text}");
    }

    #[test]
    fn pdf_without_text_layer_is_a_part_not_an_error() {
        let pdf = tiny_pdf("0 0 m 100 100 l S");
        let part = validate_file(&input("application/pdf", &pdf, "scan.pdf")).unwrap();
        let (_, text) = file_text(part);
        assert!(
            text.starts_with("[document: PDF, 1 page, no text layer"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn async_wrapper_validates() {
        let parts = validate_files_async(vec![input("text/plain", b"x", "x.txt")])
            .await
            .unwrap();
        assert_eq!(parts.len(), 1);
    }
}
