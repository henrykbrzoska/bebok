//! ODT / EPUB / RTF text extraction (ZIP + quick-xml for ODT and EPUB, a
//! hand-written tokenizer for RTF).
//!
//! - ODT: one unit with the body of `content.xml`; title from `meta.xml`.
//! - EPUB: one unit per spine document, in spine order; title from the OPF.
//! - RTF: one unit; title from `{\info{\title ...}}`.
//!
//! All XML is read leniently (mismatched or dangling end tags, bare `&`): a
//! parse error mid-document keeps the text read so far and adds a warning.
//! Non-breaking spaces are emitted as plain spaces (never collapsed).

use std::collections::{HashMap, HashSet};

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use super::{DocError, DocKind, DocResult, Extracted, Zip};

pub(super) fn extract(kind: DocKind, bytes: &[u8]) -> DocResult<Extracted> {
    match kind {
        DocKind::Odt => odt(bytes),
        DocKind::Epub => epub(bytes),
        DocKind::Rtf => rtf(bytes),
        _ => Err(DocError::Unsupported),
    }
}

// ---------------------------------------------------------------------------
// Shared XML helpers
// ---------------------------------------------------------------------------

/// A reader that tolerates the sloppiness found in real-world XHTML/ODF.
fn xml_reader(xml: &str) -> Reader<&[u8]> {
    let mut r = Reader::from_str(xml.strip_prefix('\u{feff}').unwrap_or(xml));
    let c = r.config_mut();
    c.check_end_names = false;
    c.allow_unmatched_ends = true;
    c.allow_dangling_amp = true;
    r
}

/// Walk all events; on a parse error stop and return its description.
fn walk_xml<'a>(xml: &'a str, mut f: impl FnMut(Event<'a>)) -> Option<String> {
    let mut r = xml_reader(xml);
    loop {
        match r.read_event() {
            Ok(Event::Eof) => return None,
            Ok(ev) => f(ev),
            Err(e) => return Some(format!("XML error at byte {}: {e}", r.error_position())),
        }
    }
}

/// Attribute value by exact (qualified) name, entities resolved where possible.
fn attr(e: &BytesStart, name: &str) -> Option<String> {
    let a = e.try_get_attribute(name).ok()??;
    let v = a
        .normalized_value(XmlVersion::Implicit1_0)
        .map(|v| v.into_owned())
        .unwrap_or_else(|_| a.value.clone().into_owned());
    Some(v)
}

fn qname(e: &BytesStart) -> String {
    e.name().as_ref().to_string()
}

fn local_lower(e: &BytesStart) -> String {
    e.local_name().as_ref().to_ascii_lowercase()
}

/// Resolve `&name;` / `&#N;`. With `html`, common HTML entities are known too.
/// Unknown entities are kept literally.
fn resolve_ref(r: &BytesRef, html: bool) -> String {
    let name: &str = r;
    if r.is_char_ref() {
        return match r.resolve_char_ref() {
            Ok(Some(c)) => c.to_string(),
            _ => format!("&{name};"),
        };
    }
    if let Some(s) = resolve_predefined_entity(name) {
        return s.to_string();
    }
    if html && let Some(c) = html_entity(name) {
        return c.to_string();
    }
    format!("&{name};")
}

/// Latin-1 entities for U+00A0..=U+00BF.
const LATIN1_SYMBOLS: [&str; 32] = [
    "nbsp", "iexcl", "cent", "pound", "curren", "yen", "brvbar", "sect", "uml", "copy", "ordf",
    "laquo", "not", "shy", "reg", "macr", "deg", "plusmn", "sup2", "sup3", "acute", "micro",
    "para", "middot", "cedil", "sup1", "ordm", "raquo", "frac14", "frac12", "frac34", "iquest",
];
/// Latin-1 entities for U+00C0..=U+00FF.
const LATIN1_LETTERS: [&str; 64] = [
    "Agrave", "Aacute", "Acirc", "Atilde", "Auml", "Aring", "AElig", "Ccedil", "Egrave", "Eacute",
    "Ecirc", "Euml", "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve", "Oacute",
    "Ocirc", "Otilde", "Ouml", "times", "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute",
    "THORN", "szlig", "agrave", "aacute", "acirc", "atilde", "auml", "aring", "aelig", "ccedil",
    "egrave", "eacute", "ecirc", "euml", "igrave", "iacute", "icirc", "iuml", "eth", "ntilde",
    "ograve", "oacute", "ocirc", "otilde", "ouml", "divide", "oslash", "ugrave", "uacute", "ucirc",
    "uuml", "yacute", "thorn", "yuml",
];
const HTML_OTHER: [(&str, char); 39] = [
    ("ndash", '\u{2013}'),
    ("mdash", '\u{2014}'),
    ("lsquo", '\u{2018}'),
    ("rsquo", '\u{2019}'),
    ("sbquo", '\u{201A}'),
    ("ldquo", '\u{201C}'),
    ("rdquo", '\u{201D}'),
    ("bdquo", '\u{201E}'),
    ("dagger", '\u{2020}'),
    ("Dagger", '\u{2021}'),
    ("bull", '\u{2022}'),
    ("hellip", '\u{2026}'),
    ("permil", '\u{2030}'),
    ("prime", '\u{2032}'),
    ("Prime", '\u{2033}'),
    ("lsaquo", '\u{2039}'),
    ("rsaquo", '\u{203A}'),
    ("euro", '\u{20AC}'),
    ("trade", '\u{2122}'),
    ("larr", '\u{2190}'),
    ("uarr", '\u{2191}'),
    ("rarr", '\u{2192}'),
    ("darr", '\u{2193}'),
    ("harr", '\u{2194}'),
    ("ensp", '\u{2002}'),
    ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'),
    ("zwnj", '\u{200C}'),
    ("zwj", '\u{200D}'),
    ("lrm", '\u{200E}'),
    ("rlm", '\u{200F}'),
    ("minus", '\u{2212}'),
    ("OElig", '\u{0152}'),
    ("oelig", '\u{0153}'),
    ("Scaron", '\u{0160}'),
    ("scaron", '\u{0161}'),
    ("Yuml", '\u{0178}'),
    ("fnof", '\u{0192}'),
    ("circ", '\u{02C6}'),
];

fn html_entity(name: &str) -> Option<char> {
    if let Some(i) = LATIN1_SYMBOLS.iter().position(|n| *n == name) {
        return char::from_u32(0xA0 + i as u32);
    }
    if let Some(i) = LATIN1_LETTERS.iter().position(|n| *n == name) {
        return char::from_u32(0xC0 + i as u32);
    }
    if name == "tilde" {
        return Some('\u{02DC}');
    }
    HTML_OTHER.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn collapse_ws(s: &str) -> String {
    s.split(is_ws)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Text of the first element whose qualified name is `name` (whitespace collapsed).
fn element_text(xml: &str, name: &str) -> Option<String> {
    let mut depth = 0usize;
    let mut buf = String::new();
    let mut done = false;
    walk_xml(xml, |ev| {
        if done {
            return;
        }
        match ev {
            Event::Start(e) => {
                if depth > 0 {
                    depth += 1;
                } else if qname(&e) == name {
                    depth = 1;
                }
            }
            Event::End(_) if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    done = true;
                }
            }
            Event::Text(t) if depth > 0 => buf.push_str(&t.xml10_content()),
            Event::CData(t) if depth > 0 => buf.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if depth > 0 => buf.push_str(&resolve_ref(&r, true)),
            _ => {}
        }
    });
    let t = collapse_ws(&buf.replace('\u{a0}', " "));
    (!t.is_empty()).then_some(t)
}

/// Trim line ends, squeeze runs of blank lines to one, trim blank edges.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0usize;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        out.push_str(line);
    }
    out
}

// ---------------------------------------------------------------------------
// ODT
// ---------------------------------------------------------------------------

fn odt(bytes: &[u8]) -> DocResult<Extracted> {
    let mut zip = Zip::open(bytes)?;
    if let Some(manifest) = zip.read_string("META-INF/manifest.xml")?
        && odt_content_encrypted(&manifest)
    {
        return Err(DocError::Encrypted);
    }
    let content = zip
        .read_string("content.xml")?
        .ok_or_else(|| DocError::Corrupt("odt: content.xml missing".into()))?;

    let mut out = Extracted::new(DocKind::Odt);
    if let Some(meta) = zip.read_string("meta.xml")? {
        out.title = element_text(&meta, "dc:title");
    }
    let (text, err) = odt_text(&content);
    if let Some(e) = err {
        out.warnings
            .push(format!("content.xml: {e}; text may be incomplete"));
    }
    out.push_unit("", text);
    Ok(out)
}

/// True when the manifest lists `encryption-data` for `content.xml`.
fn odt_content_encrypted(manifest: &str) -> bool {
    let mut current: Option<String> = None;
    let mut encrypted = false;
    walk_xml(manifest, |ev| match ev {
        Event::Start(e) | Event::Empty(e) => match qname(&e).as_str() {
            "manifest:file-entry" => current = attr(&e, "manifest:full-path"),
            "manifest:encryption-data" if current.as_deref() == Some("content.xml") => {
                encrypted = true;
            }
            _ => {}
        },
        Event::End(e) if e.name().as_ref() == "manifest:file-entry" => current = None,
        _ => {}
    });
    encrypted
}

/// A paragraph being built with ODF whitespace rules (runs collapse to one
/// space, leading/trailing collapsed space dropped; `text:s` is literal).
struct Para {
    text: String,
    /// Last char is a collapsed space, or nothing was written yet.
    soft: bool,
}

impl Para {
    fn new() -> Self {
        Self {
            text: String::new(),
            soft: true,
        }
    }

    fn push_text(&mut self, s: &str) {
        for ch in s.chars() {
            if is_ws(ch) {
                if !self.soft {
                    self.text.push(' ');
                    self.soft = true;
                }
            } else if ch == '\u{a0}' {
                self.text.push(' ');
                self.soft = false;
            } else {
                self.text.push(ch);
                self.soft = false;
            }
        }
    }

    fn push_literal(&mut self, s: &str) {
        self.text.push_str(s);
        self.soft = false;
    }

    fn finish(mut self) -> String {
        if self.soft && self.text.ends_with(' ') {
            self.text.pop();
        }
        self.text
    }
}

enum OdtFrame {
    Para(Para),
    Cell(String),
    Row(Vec<String>),
}

#[derive(Default)]
struct OdtWalker {
    lines: Vec<String>,
    stack: Vec<OdtFrame>,
    /// Depth inside skipped subtrees (annotations, tracked deletions).
    skip: usize,
}

impl OdtWalker {
    /// Emit a finished block (paragraph or table row) into the innermost
    /// paragraph or cell, or as a new line at the top level.
    fn emit_block(&mut self, text: String) {
        for frame in self.stack.iter_mut().rev() {
            match frame {
                OdtFrame::Para(p) => {
                    if !text.is_empty() {
                        if !p.text.is_empty() && !p.text.ends_with(' ') {
                            p.push_literal(" ");
                        }
                        p.push_literal(&text);
                    }
                    return;
                }
                OdtFrame::Cell(c) => {
                    if !text.is_empty() {
                        if !c.is_empty() {
                            c.push(' ');
                        }
                        c.push_str(&text);
                    }
                    return;
                }
                OdtFrame::Row(_) => {}
            }
        }
        self.lines.push(text);
    }

    fn para(&mut self) -> Option<&mut Para> {
        match self.stack.last_mut() {
            Some(OdtFrame::Para(p)) => Some(p),
            _ => None,
        }
    }

    fn inline(&mut self, e: &BytesStart) {
        let lit = match qname(e).as_str() {
            "text:s" => {
                let n = attr(e, "text:c")
                    .and_then(|c| c.trim().parse::<usize>().ok())
                    .unwrap_or(1)
                    .min(1000);
                " ".repeat(n)
            }
            "text:tab" => "\t".into(),
            "text:line-break" => "\n".into(),
            _ => return,
        };
        if let Some(p) = self.para() {
            p.push_literal(&lit);
        }
    }

    fn start(&mut self, e: &BytesStart) {
        if self.skip > 0 {
            self.skip += 1;
            return;
        }
        match qname(e).as_str() {
            "office:annotation" | "text:tracked-changes" => self.skip = 1,
            "text:p" | "text:h" => self.stack.push(OdtFrame::Para(Para::new())),
            "table:table-row" => self.stack.push(OdtFrame::Row(Vec::new())),
            "table:table-cell" | "table:covered-table-cell" => {
                self.stack.push(OdtFrame::Cell(String::new()))
            }
            _ => self.inline(e),
        }
    }

    fn end(&mut self, name: &str) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        match name {
            "text:p" | "text:h" => {
                if matches!(self.stack.last(), Some(OdtFrame::Para(_)))
                    && let Some(OdtFrame::Para(p)) = self.stack.pop()
                {
                    self.emit_block(p.finish());
                }
            }
            "table:table-cell" | "table:covered-table-cell" => {
                if matches!(self.stack.last(), Some(OdtFrame::Cell(_)))
                    && let Some(OdtFrame::Cell(c)) = self.stack.pop()
                    && let Some(OdtFrame::Row(row)) = self.stack.last_mut()
                {
                    row.push(c);
                }
            }
            "table:table-row" => {
                if matches!(self.stack.last(), Some(OdtFrame::Row(_)))
                    && let Some(OdtFrame::Row(mut row)) = self.stack.pop()
                {
                    while row.last().is_some_and(|c| c.is_empty()) {
                        row.pop();
                    }
                    self.emit_block(row.join(" | "));
                }
            }
            _ => {}
        }
    }

    fn empty(&mut self, e: &BytesStart) {
        if self.skip > 0 {
            return;
        }
        match qname(e).as_str() {
            "text:p" | "text:h" => self.emit_block(String::new()),
            "table:table-cell" | "table:covered-table-cell" => {
                if let Some(OdtFrame::Row(row)) = self.stack.last_mut() {
                    row.push(String::new());
                }
            }
            _ => self.inline(e),
        }
    }

    fn text(&mut self, s: &str) {
        if self.skip > 0 {
            return;
        }
        if let Some(p) = self.para() {
            p.push_text(s);
        }
    }

    /// Flush unclosed frames (truncated or malformed input).
    fn finish(mut self) -> String {
        while let Some(frame) = self.stack.pop() {
            let text = match frame {
                OdtFrame::Para(p) => p.finish(),
                OdtFrame::Cell(c) => c,
                OdtFrame::Row(r) => r.join(" | "),
            };
            self.emit_block(text);
        }
        tidy(&self.lines.join("\n"))
    }
}

fn odt_text(content: &str) -> (String, Option<String>) {
    let mut w = OdtWalker::default();
    let err = walk_xml(content, |ev| match ev {
        Event::Start(e) => w.start(&e),
        Event::End(e) => w.end(e.name().as_ref()),
        Event::Empty(e) => w.empty(&e),
        Event::Text(t) => w.text(&t.xml10_content()),
        Event::CData(t) => w.text(&t.xml10_content()),
        Event::GeneralRef(r) => {
            let s = resolve_ref(&r, false);
            if w.skip == 0
                && let Some(p) = w.para()
            {
                p.push_literal(&s);
            }
        }
        _ => {}
    });
    (w.finish(), err)
}

// ---------------------------------------------------------------------------
// EPUB
// ---------------------------------------------------------------------------

fn epub(bytes: &[u8]) -> DocResult<Extracted> {
    let mut zip = Zip::open(bytes)?;
    let opf_path = zip
        .read_string("META-INF/container.xml")?
        .and_then(|c| container_rootfile(&c))
        .or_else(|| {
            zip.names()
                .into_iter()
                .find(|n| n.to_ascii_lowercase().ends_with(".opf"))
        })
        .ok_or_else(|| DocError::Corrupt("epub: no package document (OPF)".into()))?;
    let opf = zip
        .read_string(&opf_path)?
        .ok_or_else(|| DocError::Corrupt(format!("epub: {opf_path} missing")))?;
    let pkg = parse_opf(&opf, &opf_path)?;

    if let Some(enc) = zip.read_string("META-INF/encryption.xml")? {
        let encrypted = encrypted_uris(&enc);
        if pkg.spine.iter().any(|item| encrypted.contains(&item.path)) {
            return Err(DocError::Encrypted);
        }
    }

    let mut out = Extracted::new(DocKind::Epub);
    out.title = pkg.title;
    out.warnings = pkg.warnings;
    if pkg.spine.is_empty() {
        out.warnings.push("spine is empty: no chapters".into());
    }
    for item in &pkg.spine {
        let mut doc = zip.read_string(&item.path)?;
        if doc.is_none() && item.raw != item.path {
            doc = zip.read_string(&item.raw)?;
        }
        let Some(doc) = doc else {
            out.warnings
                .push(format!("spine item {} missing; skipped", item.path));
            continue;
        };
        let x = xhtml_text(&doc);
        if let Some(e) = x.error {
            out.warnings
                .push(format!("{}: {e}; text may be incomplete", item.path));
        }
        out.push_unit(x.label, x.text);
    }
    Ok(out)
}

fn container_rootfile(container: &str) -> Option<String> {
    let mut found = None;
    walk_xml(container, |ev| {
        if let Event::Start(e) | Event::Empty(e) = ev
            && found.is_none()
            && e.local_name().as_ref() == "rootfile"
        {
            found = attr(&e, "full-path")
                .map(|p| normalize_path("", &p))
                .filter(|p| !p.is_empty());
        }
    });
    found
}

struct SpineItem {
    /// Percent-decoded, normalised archive path.
    path: String,
    /// Normalised but not percent-decoded (fallback for odd archives).
    raw: String,
}

struct Package {
    title: Option<String>,
    spine: Vec<SpineItem>,
    warnings: Vec<String>,
}

fn parse_opf(opf: &str, opf_path: &str) -> DocResult<Package> {
    let base = opf_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let mut manifest: HashMap<String, (String, String)> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut title: Option<String> = None;
    let mut title_buf: Option<String> = None;

    let err = walk_xml(opf, |ev| match ev {
        Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
            "item" => {
                if let (Some(id), Some(href)) = (attr(&e, "id"), attr(&e, "href")) {
                    let href = href.split('#').next().unwrap_or("").to_string();
                    let path = normalize_path(base, &percent_decode(&href));
                    let raw = normalize_path(base, &href);
                    manifest.insert(id, (path, raw));
                }
            }
            "itemref" => {
                if let Some(id) = attr(&e, "idref") {
                    spine_ids.push(id);
                }
            }
            "title" if title.is_none() && e.name().as_ref().starts_with("dc:") => {
                title_buf = Some(String::new());
            }
            _ => {}
        },
        Event::End(e) if title_buf.is_some() && e.local_name().as_ref() == "title" => {
            let t = collapse_ws(&title_buf.take().unwrap_or_default());
            if !t.is_empty() {
                title = Some(t);
            }
        }
        Event::Text(t) => {
            if let Some(b) = title_buf.as_mut() {
                b.push_str(&t.xml10_content());
            }
        }
        Event::GeneralRef(r) => {
            if let Some(b) = title_buf.as_mut() {
                b.push_str(&resolve_ref(&r, true));
            }
        }
        _ => {}
    });
    if let Some(e) = err {
        return Err(DocError::Corrupt(format!("epub: {opf_path}: {e}")));
    }

    let mut warnings = Vec::new();
    let mut spine = Vec::new();
    for id in spine_ids {
        match manifest.get(&id) {
            Some((path, raw)) => spine.push(SpineItem {
                path: path.clone(),
                raw: raw.clone(),
            }),
            None => warnings.push(format!("spine references unknown manifest id '{id}'")),
        }
    }
    Ok(Package {
        title,
        spine,
        warnings,
    })
}

/// Archive paths listed as encrypted in `META-INF/encryption.xml`.
fn encrypted_uris(enc: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    walk_xml(enc, |ev| {
        if let Event::Start(e) | Event::Empty(e) = ev
            && e.local_name().as_ref() == "CipherReference"
            && let Some(uri) = attr(&e, "URI")
        {
            let uri = uri.split('#').next().unwrap_or("");
            set.insert(normalize_path("", &percent_decode(uri)));
        }
    });
    set
}

/// Decode `%XX` escapes (invalid escapes are kept literally).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Join `href` onto `base` (both archive-relative) and resolve `.` / `..`
/// purely in-string. A leading `/` means the archive root. `..` never climbs
/// above the root.
fn normalize_path(base: &str, href: &str) -> String {
    let joined = if let Some(abs) = href.strip_prefix('/') {
        abs.to_string()
    } else if base.is_empty() {
        href.to_string()
    } else {
        format!("{base}/{href}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

struct XhtmlText {
    label: String,
    text: String,
    error: Option<String>,
}

const HTML_BLOCKS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "tr",
    "table",
    "section",
    "article",
    "aside",
    "header",
    "footer",
    "nav",
    "main",
    "blockquote",
    "pre",
    "figure",
    "figcaption",
    "address",
    "hr",
    "body",
    "caption",
];

#[derive(Default)]
struct HtmlWalker {
    out: String,
    pending_space: bool,
    /// Depth inside script/style/template.
    skip: usize,
    in_head: bool,
    pre: usize,
    /// Cell counters for open `<tr>`s.
    rows: Vec<usize>,
    cell_depth: usize,
    title_buf: Option<String>,
    title: Option<String>,
    heading_start: Option<usize>,
    heading: Option<String>,
}

impl HtmlWalker {
    fn block(&mut self) {
        if self.cell_depth > 0 {
            self.pending_space = true;
            return;
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        self.pending_space = false;
    }

    fn line_break(&mut self) {
        if self.cell_depth > 0 {
            self.pending_space = true;
        } else {
            self.out.push('\n');
            self.pending_space = false;
        }
    }

    fn push_char(&mut self, ch: char) {
        if self.pending_space && !self.out.is_empty() && !self.out.ends_with(['\n', ' ', '\t']) {
            self.out.push(' ');
        }
        self.pending_space = false;
        self.out.push(ch);
    }

    fn text(&mut self, s: &str) {
        if self.skip > 0 {
            return;
        }
        if let Some(t) = self.title_buf.as_mut() {
            t.push_str(s);
            return;
        }
        if self.in_head {
            return;
        }
        for ch in s.chars() {
            if self.pre > 0 {
                self.out.push(if ch == '\u{a0}' { ' ' } else { ch });
                self.pending_space = false;
            } else if is_ws(ch) {
                self.pending_space = true;
            } else if ch == '\u{a0}' {
                self.push_char(' ');
            } else {
                self.push_char(ch);
            }
        }
    }

    fn start(&mut self, name: &str) {
        if self.skip > 0 {
            self.skip += 1;
            return;
        }
        match name {
            "script" | "style" | "template" => self.skip = 1,
            "head" => self.in_head = true,
            "title" if self.title.is_none() => self.title_buf = Some(String::new()),
            "br" => self.line_break(),
            "td" | "th" => {
                if let Some(n) = self.rows.last_mut() {
                    if *n > 0 {
                        self.out.push_str(" | ");
                        self.pending_space = false;
                    }
                    *n += 1;
                }
                self.cell_depth += 1;
            }
            _ => {
                if HTML_BLOCKS.contains(&name) {
                    self.block();
                }
                match name {
                    "tr" => self.rows.push(0),
                    "pre" => self.pre += 1,
                    "h1" | "h2" if self.heading.is_none() && self.heading_start.is_none() => {
                        self.heading_start = Some(self.out.len());
                    }
                    _ => {}
                }
            }
        }
    }

    fn end(&mut self, name: &str) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        match name {
            "head" => self.in_head = false,
            "title" => {
                if let Some(t) = self.title_buf.take() {
                    let t = collapse_ws(&t.replace('\u{a0}', " "));
                    if !t.is_empty() {
                        self.title = Some(t);
                    }
                }
            }
            "td" | "th" => self.cell_depth = self.cell_depth.saturating_sub(1),
            _ => {
                match name {
                    "tr" => {
                        self.rows.pop();
                    }
                    "pre" => self.pre = self.pre.saturating_sub(1),
                    "h1" | "h2" => {
                        if let Some(start) = self.heading_start.take() {
                            let t = collapse_ws(self.out.get(start..).unwrap_or(""));
                            if !t.is_empty() {
                                self.heading = Some(t);
                            }
                        }
                    }
                    _ => {}
                }
                if HTML_BLOCKS.contains(&name) {
                    self.block();
                }
            }
        }
    }
}

fn xhtml_text(doc: &str) -> XhtmlText {
    let mut w = HtmlWalker::default();
    let error = walk_xml(doc, |ev| match ev {
        Event::Start(e) => w.start(&local_lower(&e)),
        Event::End(e) => w.end(&e.local_name().as_ref().to_ascii_lowercase()),
        Event::Empty(e) if w.skip == 0 => {
            let name = local_lower(&e);
            match name.as_str() {
                "br" => w.line_break(),
                "script" | "style" | "template" => {}
                _ => {
                    w.start(&name);
                    w.end(&name);
                }
            }
        }
        Event::Text(t) => w.text(&t.xml10_content()),
        Event::CData(t) => w.text(&t.xml10_content()),
        Event::GeneralRef(r) => w.text(&resolve_ref(&r, true)),
        _ => {}
    });
    let label = w.title.clone().or(w.heading.clone()).unwrap_or_default();
    XhtmlText {
        label,
        text: tidy(&w.out),
        error,
    }
}

// ---------------------------------------------------------------------------
// RTF
// ---------------------------------------------------------------------------

/// Maximum group nesting accepted before the document is declared corrupt.
const RTF_MAX_DEPTH: usize = 1000;

/// Destinations whose content is never text.
const RTF_SKIP_DESTS: &[&str] = &[
    "colortbl",
    "stylesheet",
    "pict",
    "object",
    "objdata",
    "nonshppict",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "listtable",
    "listoverridetable",
    "generator",
    "themedata",
    "datastore",
    "latentstyles",
    "xmlnstbl",
    "rsidtbl",
    "filetbl",
    "revtbl",
    "pgdsctbl",
    "colorschememapping",
    "fldinst",
    "bkmkstart",
    "bkmkend",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dest {
    Text,
    Skip,
    Info,
    Title,
    FontTbl,
}

#[derive(Clone, Copy)]
struct RtfGroup {
    dest: Dest,
    /// `\ucN`: fallback chars to skip after `\uN`.
    uc: usize,
    /// Codepage selected by the current font (`None` = document `\ansicpg`).
    cp: Option<u16>,
}

struct Rtf<'a> {
    b: &'a [u8],
    i: usize,
    stack: Vec<RtfGroup>,
    cur: RtfGroup,
    out: String,
    title: String,
    ansi_cp: u16,
    fonts: HashMap<i32, u16>,
    font_def: Option<i32>,
    skip_chars: usize,
    high_surrogate: Option<u32>,
    warnings: Vec<String>,
}

fn rtf(bytes: &[u8]) -> DocResult<Extracted> {
    let mut p = Rtf {
        b: bytes,
        i: 0,
        stack: Vec::new(),
        cur: RtfGroup {
            dest: Dest::Text,
            uc: 1,
            cp: None,
        },
        out: String::new(),
        title: String::new(),
        ansi_cp: 1252,
        fonts: HashMap::new(),
        font_def: None,
        skip_chars: 0,
        high_surrogate: None,
        warnings: Vec::new(),
    };
    p.run()?;
    let mut out = Extracted::new(DocKind::Rtf);
    let title = collapse_ws(&p.title);
    out.title = (!title.is_empty()).then_some(title);
    out.warnings = p.warnings;
    out.push_unit("", tidy(&p.out));
    Ok(out)
}

impl Rtf<'_> {
    fn run(&mut self) -> DocResult<()> {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'{' => {
                    if self.stack.len() >= RTF_MAX_DEPTH {
                        return Err(DocError::Corrupt(format!(
                            "rtf: groups nested deeper than {RTF_MAX_DEPTH}"
                        )));
                    }
                    self.stack.push(self.cur);
                    self.skip_chars = 0;
                }
                b'}' => {
                    let Some(g) = self.stack.pop() else {
                        break;
                    };
                    self.cur = g;
                    self.skip_chars = 0;
                    if self.stack.is_empty() {
                        break;
                    }
                }
                b'\\' => self.control(),
                b'\r' | b'\n' => {}
                _ => {
                    if self.skip_chars > 0 {
                        self.skip_chars -= 1;
                    } else {
                        self.emit_byte(c);
                    }
                }
            }
        }
        if !self.stack.is_empty() {
            self.warnings
                .push("unbalanced braces: document ends inside a group".into());
        }
        Ok(())
    }

    fn control(&mut self) {
        let Some(&c) = self.b.get(self.i) else {
            return;
        };
        if c.is_ascii_alphabetic() {
            let start = self.i;
            while self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
                self.i += 1;
            }
            let word = String::from_utf8_lossy(&self.b[start..self.i]).into_owned();
            let mut param: Option<i64> = None;
            let neg = self.b.get(self.i) == Some(&b'-')
                && self.b.get(self.i + 1).is_some_and(u8::is_ascii_digit);
            if neg {
                self.i += 1;
            }
            let dstart = self.i;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i > dstart {
                let digits = &self.b[dstart..self.i.min(dstart + 12)];
                let v = std::str::from_utf8(digits)
                    .ok()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                param = Some(if neg { -v } else { v });
            }
            if self.b.get(self.i) == Some(&b' ') {
                self.i += 1;
            }
            self.word(&word, param);
            return;
        }

        self.i += 1;
        if self.skip_chars > 0 {
            // A control symbol counts as one fallback character.
            self.skip_chars -= 1;
            if c == b'\'' {
                self.i = (self.i + 2).min(self.b.len());
            }
            return;
        }
        match c {
            b'\'' => {
                let h = self.b.get(self.i).copied().and_then(hex_val);
                let l = self.b.get(self.i + 1).copied().and_then(hex_val);
                if let (Some(h), Some(l)) = (h, l) {
                    self.i += 2;
                    self.emit_byte((h << 4) | l);
                }
            }
            b'*' => self.cur.dest = Dest::Skip,
            b'~' => self.emit(" "),
            b'_' => self.emit("-"),
            b'{' => self.emit("{"),
            b'}' => self.emit("}"),
            b'\\' => self.emit("\\"),
            b'\n' | b'\r' => self.emit("\n"),
            _ => {}
        }
    }

    fn word(&mut self, word: &str, param: Option<i64>) {
        if word == "bin" {
            let n = usize::try_from(param.unwrap_or(0).max(0)).unwrap_or(usize::MAX);
            self.i = self.i.saturating_add(n).min(self.b.len());
            self.skip_chars = self.skip_chars.saturating_sub(1);
            return;
        }
        if self.skip_chars > 0 {
            self.skip_chars -= 1;
            return;
        }
        if self.cur.dest == Dest::Skip {
            return;
        }
        if RTF_SKIP_DESTS.contains(&word) {
            self.cur.dest = Dest::Skip;
            return;
        }
        let p = param.unwrap_or(0);
        match word {
            "info" => self.cur.dest = Dest::Info,
            "title" if self.cur.dest == Dest::Info => self.cur.dest = Dest::Title,
            "fonttbl" => {
                self.cur.dest = Dest::FontTbl;
                self.font_def = None;
            }
            "f" if self.cur.dest == Dest::FontTbl => {
                self.font_def = i32::try_from(p).ok();
            }
            "fcharset" if self.cur.dest == Dest::FontTbl => {
                if let Some(f) = self.font_def
                    && let Some(cp) = charset_cp(p)
                {
                    self.fonts.insert(f, cp);
                }
            }
            "f" => {
                self.cur.cp = i32::try_from(p)
                    .ok()
                    .and_then(|f| self.fonts.get(&f).copied());
            }
            "ansicpg" => {
                let cp = u16::try_from(p).unwrap_or(1252);
                self.ansi_cp = cp;
            }
            "uc" => self.cur.uc = usize::try_from(p.clamp(0, 16)).unwrap_or(1),
            "u" => {
                self.unicode(p);
                self.skip_chars = self.cur.uc;
            }
            "par" | "line" | "sect" | "page" | "row" => self.emit("\n"),
            "tab" => self.emit("\t"),
            "cell" => self.emit(" | "),
            "emdash" => self.emit("\u{2014}"),
            "endash" => self.emit("\u{2013}"),
            "bullet" => self.emit("\u{2022}"),
            "lquote" => self.emit("\u{2018}"),
            "rquote" => self.emit("\u{2019}"),
            "ldblquote" => self.emit("\u{201C}"),
            "rdblquote" => self.emit("\u{201D}"),
            "emspace" | "enspace" | "qmspace" => self.emit(" "),
            _ => {}
        }
    }

    fn unicode(&mut self, n: i64) {
        let v = (if n < 0 { n + 65536 } else { n }) as u32 & 0xFFFF;
        if (0xD800..0xDC00).contains(&v) {
            if self.high_surrogate.replace(v).is_some() {
                self.emit("\u{FFFD}");
            }
            return;
        }
        let ch = if (0xDC00..0xE000).contains(&v) {
            match self.high_surrogate.take() {
                Some(h) => char::from_u32(0x10000 + ((h - 0xD800) << 10) + (v - 0xDC00)),
                None => None,
            }
        } else {
            if self.high_surrogate.take().is_some() {
                self.emit("\u{FFFD}");
            }
            char::from_u32(v)
        };
        let mut buf = [0u8; 4];
        self.emit(ch.unwrap_or('\u{FFFD}').encode_utf8(&mut buf));
    }

    fn emit_byte(&mut self, b: u8) {
        if b < 0x80 {
            self.emit(char::from(b).encode_utf8(&mut [0u8; 4]));
            return;
        }
        let cp = self.cur.cp.unwrap_or(self.ansi_cp);
        let ch = match cp {
            1250 => decode_table(&CP1250, b),
            1252 => decode_cp1252(b),
            _ => {
                let w = format!("codepage {cp} is not supported; decoded as Windows-1252");
                if !self.warnings.contains(&w) {
                    self.warnings.push(w);
                }
                decode_cp1252(b)
            }
        };
        self.emit(ch.encode_utf8(&mut [0u8; 4]));
    }

    fn emit(&mut self, s: &str) {
        match self.cur.dest {
            Dest::Text => self.out.push_str(s),
            Dest::Title => self.title.push_str(s),
            _ => {}
        }
    }
}

/// Windows codepage for an RTF `\fcharsetN` (None = use the document codepage).
fn charset_cp(charset: i64) -> Option<u16> {
    match charset {
        238 => Some(1250),
        204 => Some(1251),
        161 => Some(1253),
        162 => Some(1254),
        177 => Some(1255),
        178 => Some(1256),
        186 => Some(1257),
        _ => None,
    }
}

fn decode_table(table: &[u16; 128], b: u8) -> char {
    char::from_u32(u32::from(table[usize::from(b - 0x80)])).unwrap_or('\u{FFFD}')
}

fn decode_cp1252(b: u8) -> char {
    if b >= 0xA0 {
        char::from(b)
    } else {
        char::from_u32(u32::from(CP1252_80_9F[usize::from(b - 0x80)])).unwrap_or('\u{FFFD}')
    }
}

/// Windows-1252 0x80..=0x9F (0xA0..=0xFF equals Latin-1).
const CP1252_80_9F: [u16; 32] = [
    0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0xFFFD, 0x017D, 0xFFFD, 0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFD, 0x017E, 0x0178,
];

/// Windows-1250 0x80..=0xFF.
const CP1250: [u16; 128] = [
    0x20AC, 0xFFFD, 0x201A, 0xFFFD, 0x201E, 0x2026, 0x2020, 0x2021, //
    0xFFFD, 0x2030, 0x0160, 0x2039, 0x015A, 0x0164, 0x017D, 0x0179, //
    0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, //
    0xFFFD, 0x2122, 0x0161, 0x203A, 0x015B, 0x0165, 0x017E, 0x017A, //
    0x00A0, 0x02C7, 0x02D8, 0x0141, 0x00A4, 0x0104, 0x00A6, 0x00A7, //
    0x00A8, 0x00A9, 0x015E, 0x00AB, 0x00AC, 0x00AD, 0x00AE, 0x017B, //
    0x00B0, 0x00B1, 0x02DB, 0x0142, 0x00B4, 0x00B5, 0x00B6, 0x00B7, //
    0x00B8, 0x0105, 0x015F, 0x00BB, 0x013D, 0x02DD, 0x013E, 0x017C, //
    0x0154, 0x00C1, 0x00C2, 0x0102, 0x00C4, 0x0139, 0x0106, 0x00C7, //
    0x010C, 0x00C9, 0x0118, 0x00CB, 0x011A, 0x00CD, 0x00CE, 0x010E, //
    0x0110, 0x0143, 0x0147, 0x00D3, 0x00D4, 0x0150, 0x00D6, 0x00D7, //
    0x0158, 0x016E, 0x00DA, 0x0170, 0x00DC, 0x00DD, 0x0162, 0x00DF, //
    0x0155, 0x00E1, 0x00E2, 0x0103, 0x00E4, 0x013A, 0x0107, 0x00E7, //
    0x010D, 0x00E9, 0x0119, 0x00EB, 0x011B, 0x00ED, 0x00EE, 0x010F, //
    0x0111, 0x0144, 0x0148, 0x00F3, 0x00F4, 0x0151, 0x00F6, 0x00F7, //
    0x0159, 0x016F, 0x00FA, 0x0171, 0x00FC, 0x00FD, 0x0163, 0x02D9, //
];

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::CompressionMethod;
    use zip::write::{SimpleFileOptions, ZipWriter};

    use super::*;

    fn build_zip(mimetype: &str, files: &[(&str, &str)]) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        w.start_file("mimetype", stored).unwrap();
        w.write_all(mimetype.as_bytes()).unwrap();
        let deflated = SimpleFileOptions::default();
        for (name, body) in files {
            w.start_file(*name, deflated).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    const ODT_MIME: &str = "application/vnd.oasis.opendocument.text";

    #[test]
    fn odt_text_table_and_title() {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="o" xmlns:text="t" xmlns:table="tb">
 <office:body><office:text>
  <text:h text:outline-level="1">Nagłówek</text:h>
  <text:p>Ala<text:s text:c="3"/>ma   kota<text:tab/>i &amp; psa<office:annotation><text:p>UWAGA</text:p></office:annotation></text:p>
  <table:table table:name="T">
   <table:table-row><table:table-cell><text:p>A1</text:p></table:table-cell><table:table-cell><text:p>B1</text:p></table:table-cell></table:table-row>
   <table:table-row><table:table-cell><text:p>A2</text:p></table:table-cell><table:table-cell/><table:table-cell><text:p>C2</text:p></table:table-cell></table:table-row>
  </table:table>
  <text:p>Linia<text:line-break/>druga</text:p>
 </office:text></office:body>
</office:document-content>"#;
        let meta = r#"<office:document-meta xmlns:office="o" xmlns:dc="d"><office:meta><dc:title>Mój tytuł</dc:title></office:meta></office:document-meta>"#;
        let bytes = build_zip(ODT_MIME, &[("content.xml", content), ("meta.xml", meta)]);
        assert_eq!(super::super::sniff(&bytes), Some(DocKind::Odt));
        let e = extract(DocKind::Odt, &bytes).unwrap();
        assert_eq!(e.title.as_deref(), Some("Mój tytuł"));
        assert_eq!(e.units.len(), 1);
        let t = &e.units[0].text;
        assert!(t.starts_with("Nagłówek\nAla   ma kota\ti & psa\n"), "{t}");
        assert!(t.contains("\nA1 | B1\nA2 |  | C2\n"), "{t}");
        assert!(t.ends_with("Linia\ndruga"), "{t}");
        assert!(!t.contains("UWAGA"), "{t}");
    }

    #[test]
    fn odt_encrypted_manifest() {
        let manifest = r#"<manifest:manifest xmlns:manifest="m">
 <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
 <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml" manifest:size="1234">
  <manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="x">
   <manifest:algorithm manifest:algorithm-name="Blowfish CFB" manifest:initialisation-vector="y"/>
  </manifest:encryption-data>
 </manifest:file-entry>
</manifest:manifest>"#;
        let bytes = build_zip(
            ODT_MIME,
            &[
                ("META-INF/manifest.xml", manifest),
                ("content.xml", "\u{1}garbage"),
            ],
        );
        assert!(matches!(
            extract(DocKind::Odt, &bytes),
            Err(DocError::Encrypted)
        ));
    }

    fn epub_files(encryption: Option<&str>) -> Vec<u8> {
        let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
 <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
        let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Książka</dc:title></metadata>
 <manifest>
  <item id="c1" href="./text/ch%201.xhtml" media-type="application/xhtml+xml"/>
  <item id="c2" href="text/../text/ch2.xhtml#start" media-type="application/xhtml+xml"/>
  <item id="gone" href="text/missing.xhtml" media-type="application/xhtml+xml"/>
 </manifest>
 <spine><itemref idref="c2"/><itemref idref="c1"/><itemref idref="gone"/></spine>
</package>"#;
        let ch1 = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Rozdział pierwszy</title><style>p { color: red }</style></head>
<body><h1>Jeden</h1><p>Pierwszy&nbsp;&nbsp;tekst
   z   łamaniem &unknown; &#x41;</p><script>alert(1)</script>
<table><tr><td>a</td><td>b</td></tr></table><pre>  x   y
z</pre></body></html>"#;
        let ch2 = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head></head>
<body><h2>Dwa</h2><p>Drugi<br/>wiersz</p></body></html>"#;
        let mut files = vec![
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/text/ch 1.xhtml", ch1),
            ("OEBPS/text/ch2.xhtml", ch2),
        ];
        if let Some(enc) = encryption {
            files.push(("META-INF/encryption.xml", enc));
        }
        build_zip("application/epub+zip", &files)
    }

    #[test]
    fn epub_spine_order_entities_and_paths() {
        let bytes = epub_files(None);
        assert_eq!(super::super::sniff(&bytes), Some(DocKind::Epub));
        let e = extract(DocKind::Epub, &bytes).unwrap();
        assert_eq!(e.title.as_deref(), Some("Książka"));
        assert_eq!(e.units.len(), 2);
        assert_eq!(e.units[0].label, "Dwa");
        assert_eq!(e.units[0].text, "Dwa\nDrugi\nwiersz");
        assert_eq!(e.units[1].label, "Rozdział pierwszy");
        let t = &e.units[1].text;
        assert!(
            t.starts_with("Jeden\nPierwszy  tekst z łamaniem &unknown; A\n"),
            "{t}"
        );
        assert!(t.contains("\na | b\n"), "{t}");
        assert!(t.contains("  x   y\nz"), "{t}");
        assert!(!t.contains("alert") && !t.contains("color"), "{t}");
        assert!(
            e.warnings.iter().any(|w| w.contains("missing.xhtml")),
            "{:?}",
            e.warnings
        );
    }

    #[test]
    fn epub_drm_vs_font_obfuscation() {
        let fonts = r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
 <enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/>
  <enc:CipherData><enc:CipherReference URI="OEBPS/fonts/a.otf"/></enc:CipherData></enc:EncryptedData>
</encryption>"#;
        assert!(extract(DocKind::Epub, &epub_files(Some(fonts))).is_ok());
        let drm = r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
 <enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/>
  <enc:CipherData><enc:CipherReference URI="OEBPS/text/ch%201.xhtml"/></enc:CipherData></enc:EncryptedData>
</encryption>"#;
        assert!(matches!(
            extract(DocKind::Epub, &epub_files(Some(drm))),
            Err(DocError::Encrypted)
        ));
    }

    #[test]
    fn path_helpers() {
        assert_eq!(
            normalize_path("OEBPS", "./a/../b/c.xhtml"),
            "OEBPS/b/c.xhtml"
        );
        assert_eq!(normalize_path("OEBPS", "../../x.xhtml"), "x.xhtml");
        assert_eq!(normalize_path("OEBPS", "/root.xhtml"), "root.xhtml");
        assert_eq!(percent_decode("a%20b%C5%82%zz%2"), "a bł%zz%2");
    }

    #[test]
    fn rtf_cp1250_unicode_and_destinations() {
        // \'9c is ś in Windows-1250.
        let src = "{\\rtf1\\ansi\\ansicpg1250{\\fonttbl{\\f0 Arial;}}{\\info{\\title Tytu\\'b3}{\\author Ktos}}{\\*\\generator Writer}Za\\'bf\\'f3\\'b3\\'e6 g\\u281?\\'9cl\\u261?\\par Druga\\tab x\\~y\\-z \\{\\}\\\\}";
        let e = extract(DocKind::Rtf, src.as_bytes()).unwrap();
        assert_eq!(e.title.as_deref(), Some("Tytuł"));
        let t = &e.units[0].text;
        assert!(t.contains("Zażółć gęślą"), "{t}");
        assert!(t.contains("\nDruga\tx y"), "{t}");
        assert!(t.ends_with("yz {}\\"), "{t}");
        assert!(!t.contains("Arial") && !t.contains("Ktos") && !t.contains("Writer"));
        assert!(!t.contains('?'), "{t}");
    }

    #[test]
    fn rtf_negative_unicode_uc_and_bin() {
        // \u-3913 = U+F0B7; \uc2 skips two fallback chars (one \'hh, one plain).
        let src = "{\\rtf1\\ansi \\u-3913?A{\\uc2\\u8212\\'97-B}{\\pict\\bin4 {}{}}C}";
        let e = extract(DocKind::Rtf, src.as_bytes()).unwrap();
        assert_eq!(e.units[0].text, "\u{F0B7}A\u{2014}BC");
    }

    #[test]
    fn rtf_deep_nesting_is_corrupt() {
        let mut src = String::from("{\\rtf1 ");
        src.push_str(&"{".repeat(2000));
        src.push_str(&"}".repeat(2001));
        assert!(matches!(
            extract(DocKind::Rtf, src.as_bytes()),
            Err(DocError::Corrupt(_))
        ));
    }

    #[test]
    fn rtf_cp1252_default() {
        let e = extract(DocKind::Rtf, b"{\\rtf1\\ansi caf\\'e9 \\'93q\\'94}").unwrap();
        assert_eq!(e.units[0].text, "caf\u{e9} \u{201C}q\u{201D}");
    }
}
