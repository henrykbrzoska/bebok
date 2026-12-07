//! PDF text extraction (engine: lopdf).
//!
//! One unit per page, in page order. lopdf is fed untrusted bytes, so loading
//! and every per-page extraction run under `catch_unwind`: a panic in the
//! parser becomes [`DocError::Corrupt`] (load) or a warning (one page), never a
//! crashed request.

use std::panic::{AssertUnwindSafe, catch_unwind};

use lopdf::{Document, Object};

use super::{DocError, DocKind, DocResult, Extracted};

pub(super) fn extract(bytes: &[u8]) -> DocResult<Extracted> {
    let doc = match catch_unwind(AssertUnwindSafe(|| Document::load_mem(bytes))) {
        Ok(Ok(doc)) => doc,
        Ok(Err(e)) => return Err(DocError::Corrupt(format!("pdf: {e}"))),
        Err(p) => {
            return Err(DocError::Corrupt(format!(
                "pdf: parser panicked: {}",
                panic_msg(&p)
            )));
        }
    };

    // lopdf 0.48 already tries the empty user password while loading and, on
    // success, decrypts every object and drops `/Encrypt` from the trailer. A
    // document that still reports encryption therefore needs a real password.
    if doc.is_encrypted() || (doc.trailer.get(b"Encrypt").is_ok() && !doc.was_encrypted()) {
        return Err(DocError::Encrypted);
    }

    let mut out = Extracted::new(DocKind::Pdf);
    out.title = title(&doc);

    let pages = doc.get_pages();
    if pages.is_empty() {
        out.warnings.push("document has no pages".into());
        return Ok(out);
    }

    for &page_no in pages.keys() {
        match catch_unwind(AssertUnwindSafe(|| doc.extract_text(&[page_no]))) {
            Ok(Ok(text)) => out.push_unit("", normalise(&text)),
            _ => {
                out.push_unit("", "");
                out.warnings
                    .push(format!("page {page_no}: text extraction failed"));
            }
        }
    }

    if !out.has_text() {
        out.warnings
            .push("no text layer (scanned document?); OCR is not supported".into());
    }
    Ok(out)
}

/// `/Title` from the trailer's `/Info` dictionary, following references.
fn title(doc: &Document) -> Option<String> {
    let info = resolve(doc, doc.trailer.get(b"Info").ok()?)?
        .as_dict()
        .ok()?;
    let raw = resolve(doc, info.get(b"Title").ok()?)?;
    let title = lopdf::decode_text_string(raw).ok()?;
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_string())
}

fn resolve<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Object> {
    match obj {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    }
}

/// Trim trailing whitespace per line and keep at most two consecutive blank lines.
fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blanks = 0usize;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blanks += 1;
            if blanks > 2 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_matches('\n').to_string()
}

fn panic_msg(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{EncryptionState, EncryptionVersion, Permissions, Stream, dictionary};

    /// One page per entry of `contents` (raw content streams), Helvetica as /F1,
    /// an `/Info` with `/Title`, and the trailer `/ID` that encryption requires.
    fn build_doc(contents: &[&str], title: Option<&str>) -> Document {
        let mut doc = Document::with_version("1.5");
        doc.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal(b"0123456789abcdef".to_vec()),
                Object::string_literal(b"fedcba9876543210".to_vec()),
            ]),
        );
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let kids: Vec<Object> = contents
            .iter()
            .map(|c| {
                let contents_id =
                    doc.add_object(Stream::new(dictionary! {}, c.as_bytes().to_vec()));
                Object::Reference(doc.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                    "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                    "Contents" => contents_id,
                }))
            })
            .collect();
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => contents.len() as i64,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        if let Some(t) = title {
            let info_id = doc.add_object(dictionary! {
                "Title" => Object::string_literal(t.as_bytes().to_vec()),
            });
            doc.trailer.set("Info", info_id);
        }
        doc
    }

    fn save(mut doc: Document) -> Vec<u8> {
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        buf
    }

    fn encrypt(doc: &mut Document, user_password: &str) {
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: doc,
            owner_password: "owner",
            user_password,
            key_length: 128,
            permissions: Permissions::all(),
        })
        .unwrap();
        doc.encrypt(&state).unwrap();
    }

    const HELLO: &str = "BT /F1 12 Tf 72 700 Td (Hello PDF) Tj ET";

    #[test]
    fn extracts_text_and_title() {
        let bytes = save(build_doc(&[HELLO], Some("Test Title")));
        let e = extract(&bytes).unwrap();
        assert_eq!(e.units.len(), 1);
        assert!(
            e.units[0].text.contains("Hello PDF"),
            "{:?}",
            e.units[0].text
        );
        assert_eq!(e.title.as_deref(), Some("Test Title"));
        assert!(e.has_text());
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
    }

    #[test]
    fn garbage_is_corrupt() {
        let r = extract(b"%PDF-1.7\n garbage garbage garbage \x00\xff");
        assert!(matches!(r, Err(DocError::Corrupt(_))), "{r:?}");
    }

    #[test]
    fn empty_page_has_no_text_and_warns() {
        let bytes = save(build_doc(&[""], None));
        let e = extract(&bytes).unwrap();
        assert_eq!(e.units.len(), 1);
        assert!(!e.has_text());
        assert_eq!(e.title, None);
        assert!(e.warnings.iter().any(|w| w.contains("no text layer")));
    }

    #[test]
    fn pages_stay_in_order() {
        let p2 = "BT /F1 12 Tf 72 700 Td (Second) Tj ET";
        let bytes = save(build_doc(&[HELLO, p2], None));
        let e = extract(&bytes).unwrap();
        assert_eq!(e.units.len(), 2);
        assert!(e.units[0].text.contains("Hello PDF"));
        assert!(e.units[1].text.contains("Second"));
        assert_eq!(e.units[1].index, 2);
    }

    #[test]
    fn password_protected_is_encrypted_error() {
        let mut doc = build_doc(&[HELLO], None);
        encrypt(&mut doc, "secret");
        let r = extract(&save(doc));
        assert!(matches!(r, Err(DocError::Encrypted)), "{r:?}");
    }

    #[test]
    fn empty_user_password_is_extracted() {
        let mut doc = build_doc(&[HELLO], Some("Test Title"));
        encrypt(&mut doc, "");
        let e = extract(&save(doc)).unwrap();
        assert!(
            e.units[0].text.contains("Hello PDF"),
            "{:?}",
            e.units[0].text
        );
        assert_eq!(e.title.as_deref(), Some("Test Title"));
    }

    #[test]
    fn normalise_trims_and_collapses_blank_lines() {
        assert_eq!(normalise("a  \n\n\n\n\nb\t\n"), "a\n\n\nb");
    }
}
