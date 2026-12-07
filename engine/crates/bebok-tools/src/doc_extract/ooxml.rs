//! DOCX / PPTX / XLSX extraction.
//!
//! DOCX and PPTX parts are read through the bounded [`Zip`] reader and walked
//! with quick-xml. XLSX goes through calamine, which opens the archive itself,
//! so the archive is pre-checked first (entry count, declared and actually
//! inflated sizes) and calamine runs under `catch_unwind`: a panic becomes
//! [`DocError::Corrupt`], never a crashed request.
//!
//! An OLE/CFB container (password-protected OOXML or a legacy binary file) is
//! reported as [`DocError::Encrypted`] or [`DocError::Corrupt`].

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};

use calamine::{DataRef, ExcelDateTime, Reader as _, SheetType, Xlsx, XlsxError};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use super::{DocError, DocKind, DocResult, Extracted, MAX_UNPACKED_BYTES, MAX_ZIP_ENTRIES, Zip};

/// Rows kept per sheet; further rows are dropped with a warning.
const MAX_SHEET_ROWS: usize = 20_000;
/// Total rendered text kept per workbook (shared strings can repeat a long
/// string in every cell, so output can outgrow the unpacked size).
const MAX_WORKBOOK_TEXT: usize = MAX_UNPACKED_BYTES as usize;
const CFB_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

pub(super) fn extract(kind: DocKind, bytes: &[u8]) -> DocResult<Extracted> {
    if bytes.starts_with(CFB_MAGIC) {
        return Err(cfb_error(bytes));
    }
    match kind {
        DocKind::Docx => docx(bytes),
        DocKind::Pptx => pptx(bytes),
        DocKind::Xlsx => xlsx(bytes),
        _ => Err(DocError::Unsupported),
    }
}

/// Encrypted OOXML is an OLE container with an `EncryptedPackage` stream;
/// calamine's open performs exactly that check before touching the ZIP.
fn cfb_error(bytes: &[u8]) -> DocError {
    match catch_unwind(AssertUnwindSafe(|| Xlsx::new(Cursor::new(bytes)).err())) {
        Ok(Some(XlsxError::Password)) => DocError::Encrypted,
        _ => DocError::Corrupt(
            "OLE container, not an Office Open XML package (legacy .doc/.xls/.ppt?)".into(),
        ),
    }
}

// ---------------------------------------------------------------- XML helpers

fn xml_err(part: &str, e: impl std::fmt::Display) -> DocError {
    DocError::Corrupt(format!("{part}: {e}"))
}

/// Walk every event of `xml`, failing on malformed or truncated XML.
fn walk<'a>(
    part: &str,
    xml: &'a str,
    mut f: impl FnMut(Event<'a>) -> Result<(), quick_xml::Error>,
) -> DocResult<()> {
    let mut reader = Reader::from_str(xml.strip_prefix('\u{feff}').unwrap_or(xml));
    let mut depth = 0usize;
    let mut saw_root = false;
    loop {
        let ev = reader.read_event().map_err(|e| xml_err(part, e))?;
        match &ev {
            Event::Start(_) => {
                depth += 1;
                saw_root = true;
            }
            Event::Empty(_) => saw_root = true,
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Eof if depth != 0 => {
                return Err(xml_err(part, "unexpected end of document"));
            }
            Event::Eof if !saw_root => return Err(xml_err(part, "no root element")),
            Event::Eof => return Ok(()),
            _ => {}
        }
        f(ev).map_err(|e| xml_err(part, e))?;
    }
}

/// Append the character data carried by `ev` (text, CDATA, entity reference).
fn push_char_data(out: &mut String, ev: &Event<'_>) -> Result<(), quick_xml::Error> {
    match ev {
        Event::Text(t) => out.push_str(&t.xml10_content()),
        Event::CData(c) => out.push_str(&c.xml10_content()),
        Event::GeneralRef(r) => push_ref(out, r)?,
        _ => {}
    }
    Ok(())
}

fn push_ref(out: &mut String, r: &BytesRef<'_>) -> Result<(), quick_xml::Error> {
    if let Some(c) = r.resolve_char_ref()? {
        out.push(c);
    } else if let Some(s) = quick_xml::escape::resolve_predefined_entity(r) {
        out.push_str(s);
    } else {
        // OOXML has no DTD, so this cannot be resolved; keep it visible.
        out.push('&');
        out.push_str(r);
        out.push(';');
    }
    Ok(())
}

/// Value of the first attribute whose local name is `local`, optionally
/// requiring a namespace prefix (`r:id` vs. plain `id`).
fn attr(
    e: &BytesStart<'_>,
    local: &str,
    prefixed: bool,
) -> Result<Option<String>, quick_xml::Error> {
    for a in e.attributes().with_checks(false) {
        let a = a?;
        if a.key.local_name().as_ref() == local && a.key.prefix().is_some() == prefixed {
            return Ok(Some(
                a.normalized_value(XmlVersion::Implicit1_0)?.into_owned(),
            ));
        }
    }
    Ok(None)
}

/// Skips `mc:Fallback` subtrees: they duplicate the `mc:Choice` content.
#[derive(Default)]
struct Skipper {
    depth: usize,
}

impl Skipper {
    /// Returns true when `ev` must be ignored.
    fn skip(&mut self, ev: &Event<'_>) -> bool {
        if self.depth > 0 {
            match ev {
                Event::Start(_) => self.depth += 1,
                Event::End(_) => self.depth -= 1,
                _ => {}
            }
            return true;
        }
        if let Event::Start(e) = ev
            && e.local_name().as_ref() == "Fallback"
        {
            self.depth = 1;
            return true;
        }
        false
    }
}

/// `dc:title` from `docProps/core.xml`. A malformed core part is not fatal.
fn core_title(zip: &mut Zip<'_>) -> DocResult<Option<String>> {
    let Some(xml) = zip.read_string("docProps/core.xml")? else {
        return Ok(None);
    };
    let mut title = String::new();
    let mut inside = false;
    let mut done = false;
    let walked = walk("docProps/core.xml", &xml, |ev| {
        if done {
            return Ok(());
        }
        match &ev {
            Event::Start(e) if e.local_name().as_ref() == "title" => inside = true,
            Event::End(e) if inside && e.local_name().as_ref() == "title" => {
                inside = false;
                done = true;
            }
            _ if inside => push_char_data(&mut title, &ev)?,
            _ => {}
        }
        Ok(())
    });
    let title = title.trim();
    Ok((walked.is_ok() && !title.is_empty()).then(|| title.to_string()))
}

/// Trim line ends and collapse runs of blank lines to one.
fn normalise(lines: &[String]) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in lines.iter().flat_map(|l| l.split('\n')) {
        let line = line.trim_end();
        if line.is_empty() {
            if blank {
                continue;
            }
            blank = true;
        } else {
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_matches('\n').to_string()
}

// ----------------------------------------------------------------------- DOCX

fn docx(bytes: &[u8]) -> DocResult<Extracted> {
    let mut zip = Zip::open(bytes)?;
    let xml = zip
        .read_string("word/document.xml")?
        .ok_or_else(|| DocError::Corrupt("missing word/document.xml".into()))?;
    let text = docx_text(&xml)?;
    let mut out = Extracted::new(DocKind::Docx);
    out.title = core_title(&mut zip)?;
    out.push_unit("", text);
    Ok(out)
}

#[derive(Default)]
struct Table {
    rows: Vec<String>,
    cells: Vec<String>,
    cell: Vec<String>,
}

#[derive(Default)]
struct DocxWalk {
    lines: Vec<String>,
    /// Open paragraphs (text boxes nest paragraphs inside a run).
    paras: Vec<String>,
    tables: Vec<Table>,
    runs: usize,
    in_text: bool,
}

impl DocxWalk {
    /// A finished paragraph goes to the innermost open table cell, else to the body.
    fn emit(&mut self, line: String) {
        match self.tables.last_mut() {
            Some(t) => t.cell.push(line.replace('\n', " ")),
            None => self.lines.push(line),
        }
    }

    fn push_para(&mut self, s: &str) {
        if let Some(p) = self.paras.last_mut() {
            p.push_str(s);
        }
    }

    fn open(&mut self, name: &str, empty: bool) {
        match name {
            "p" if empty => self.emit(String::new()),
            "p" => self.paras.push(String::new()),
            "r" if !empty => self.runs += 1,
            "t" if !empty => self.in_text = true,
            "tab" if self.runs > 0 => self.push_para("\t"),
            "br" | "cr" if self.runs > 0 => self.push_para("\n"),
            "tbl" if !empty => self.tables.push(Table::default()),
            "tr" => {
                if let Some(t) = self.tables.last_mut() {
                    t.cells.clear();
                }
            }
            "tc" => {
                if let Some(t) = self.tables.last_mut() {
                    t.cell.clear();
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, name: &str) {
        match name {
            "p" => {
                if let Some(p) = self.paras.pop() {
                    self.emit(p);
                }
            }
            "r" => self.runs = self.runs.saturating_sub(1),
            "t" => self.in_text = false,
            "tc" => {
                if let Some(t) = self.tables.last_mut() {
                    let cell: Vec<&str> = t
                        .cell
                        .iter()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let cell = cell.join(" ");
                    t.cell.clear();
                    t.cells.push(cell);
                }
            }
            "tr" => {
                if let Some(t) = self.tables.last_mut() {
                    let row = t.cells.join(" | ");
                    t.cells.clear();
                    t.rows.push(row);
                }
            }
            "tbl" => {
                if let Some(t) = self.tables.pop() {
                    if self.tables.is_empty() {
                        self.lines.extend(t.rows);
                    } else {
                        // Nested table: one bracketed entry in the enclosing cell.
                        self.emit(format!("[{}]", t.rows.join("; ")));
                    }
                }
            }
            _ => {}
        }
    }
}

fn docx_text(xml: &str) -> DocResult<String> {
    let mut w = DocxWalk::default();
    let mut skipper = Skipper::default();
    walk("word/document.xml", xml, |ev| {
        if skipper.skip(&ev) {
            return Ok(());
        }
        match &ev {
            Event::Start(e) => w.open(e.local_name().as_ref(), false),
            Event::Empty(e) => w.open(e.local_name().as_ref(), true),
            Event::End(e) => w.close(e.local_name().as_ref()),
            _ if w.in_text => {
                if let Some(p) = w.paras.last_mut() {
                    push_char_data(p, &ev)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(normalise(&w.lines))
}

// ----------------------------------------------------------------------- PPTX

fn pptx(bytes: &[u8]) -> DocResult<Extracted> {
    const PRES: &str = "ppt/presentation.xml";
    const RELS: &str = "ppt/_rels/presentation.xml.rels";

    let mut zip = Zip::open(bytes)?;
    let pres = zip
        .read_string(PRES)?
        .ok_or_else(|| DocError::Corrupt(format!("missing {PRES}")))?;
    let ids = slide_rel_ids(&pres)?;
    let rels = match zip.read_string(RELS)? {
        Some(xml) => relationships(RELS, &xml)?,
        None => HashMap::new(),
    };

    let mut out = Extracted::new(DocKind::Pptx);
    out.title = core_title(&mut zip)?;
    if ids.is_empty() {
        out.warnings.push("presentation has no slides".into());
    }
    for (i, rid) in ids.iter().enumerate() {
        let n = i + 1;
        let Some(target) = rels.get(rid) else {
            out.warnings
                .push(format!("slide {n}: relationship '{rid}' not found"));
            out.push_unit("", "");
            continue;
        };
        let part = resolve_part("ppt", target);
        match zip.read_string(&part)? {
            None => {
                out.warnings
                    .push(format!("slide {n}: part '{part}' is missing"));
                out.push_unit("", "");
            }
            Some(xml) => match slide_text(&part, &xml) {
                Ok(text) => out.push_unit("", text),
                Err(e) => {
                    out.warnings.push(format!("slide {n}: {e}"));
                    out.push_unit("", "");
                }
            },
        }
    }
    Ok(out)
}

/// `r:id` of every `p:sldId`, in presentation order.
fn slide_rel_ids(xml: &str) -> DocResult<Vec<String>> {
    let mut ids = Vec::new();
    walk("ppt/presentation.xml", xml, |ev| {
        if let Event::Start(e) | Event::Empty(e) = &ev
            && e.local_name().as_ref() == "sldId"
            && let Some(id) = attr(e, "id", true)?
        {
            ids.push(id);
        }
        Ok(())
    })?;
    Ok(ids)
}

/// Internal relationships of a `.rels` part: `Id` -> `Target`.
fn relationships(part: &str, xml: &str) -> DocResult<HashMap<String, String>> {
    let mut map = HashMap::new();
    walk(part, xml, |ev| {
        if let Event::Start(e) | Event::Empty(e) = &ev
            && e.local_name().as_ref() == "Relationship"
            && attr(e, "TargetMode", false)?.as_deref() != Some("External")
            && let (Some(id), Some(target)) = (attr(e, "Id", false)?, attr(e, "Target", false)?)
        {
            map.insert(id, target);
        }
        Ok(())
    })?;
    Ok(map)
}

/// Resolve a relationship target against the source part's directory
/// (`base`, e.g. "ppt"). A leading "/" is package-absolute; "." and ".."
/// segments are normalised and cannot climb above the package root.
fn resolve_part(base: &str, target: &str) -> String {
    let target = target.replace('\\', "/");
    let (mut parts, rest): (Vec<&str>, &str) = match target.strip_prefix('/') {
        Some(abs) => (Vec::new(), abs),
        None => (base.split('/').filter(|s| !s.is_empty()).collect(), &target),
    };
    for seg in rest.split('/') {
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

/// Text of one slide: every `a:p` is a line, text from `a:t`.
fn slide_text(part: &str, xml: &str) -> DocResult<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut paras: Vec<String> = Vec::new();
    let mut in_text = false;
    let mut skipper = Skipper::default();
    walk(part, xml, |ev| {
        if skipper.skip(&ev) {
            return Ok(());
        }
        match &ev {
            Event::Start(e) => match e.local_name().as_ref() {
                "p" => paras.push(String::new()),
                "t" => in_text = true,
                "br" => {
                    if let Some(p) = paras.last_mut() {
                        p.push('\n');
                    }
                }
                _ => {}
            },
            Event::Empty(e) => match e.local_name().as_ref() {
                "p" => lines.push(String::new()),
                "br" => {
                    if let Some(p) = paras.last_mut() {
                        p.push('\n');
                    }
                }
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                "p" => {
                    if let Some(p) = paras.pop() {
                        lines.push(p);
                    }
                }
                "t" => in_text = false,
                _ => {}
            },
            _ if in_text => {
                if let Some(p) = paras.last_mut() {
                    push_char_data(p, &ev)?;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(normalise(&lines))
}

// ----------------------------------------------------------------------- XLSX

fn xlsx(bytes: &[u8]) -> DocResult<Extracted> {
    check_zip_budget(bytes, MAX_UNPACKED_BYTES)?;
    let title = core_title(&mut Zip::open(bytes)?)?;
    let mut out = match catch_unwind(AssertUnwindSafe(|| read_workbook(bytes))) {
        Ok(r) => r?,
        Err(p) => {
            return Err(DocError::Corrupt(format!(
                "xlsx: parser panicked: {}",
                panic_msg(&p)
            )));
        }
    };
    out.title = title;
    Ok(out)
}

fn too_large(budget: u64) -> DocError {
    DocError::TooLarge(format!(
        "unpacked content exceeds {} MB",
        budget / 1024 / 1024
    ))
}

/// calamine opens the archive itself, so enforce the [`Zip`] limits up front:
/// entry count, the sum of declared sizes, and the sum of actually inflated
/// sizes (a lying header cannot get past `budget`). Nothing is buffered.
fn check_zip_budget(bytes: &[u8], budget: u64) -> DocResult<()> {
    let corrupt = |e: &dyn std::fmt::Display| DocError::Corrupt(format!("zip: {e}"));
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| corrupt(&e))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(DocError::TooLarge(format!(
            "archive has {} entries",
            archive.len()
        )));
    }
    let mut declared = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i).map_err(|e| corrupt(&e))?;
        declared = declared.saturating_add(f.size());
    }
    if declared > budget {
        return Err(too_large(budget));
    }
    let mut remaining = budget;
    for i in 0..archive.len() {
        let f = match archive.by_index(i) {
            Ok(f) => f,
            // Encrypted entry or exotic method: calamine fails on it if it needs it.
            Err(zip::result::ZipError::UnsupportedArchive(_)) => continue,
            Err(e) => return Err(corrupt(&e)),
        };
        if f.is_dir() {
            continue;
        }
        let n = std::io::copy(&mut f.take(remaining + 1), &mut std::io::sink())
            .map_err(|e| corrupt(&e))?;
        if n > remaining {
            return Err(too_large(budget));
        }
        remaining -= n;
    }
    Ok(())
}

fn xlsx_err(e: XlsxError) -> DocError {
    match e {
        XlsxError::Password => DocError::Encrypted,
        e => DocError::Corrupt(format!("xlsx: {e}")),
    }
}

fn read_workbook(bytes: &[u8]) -> DocResult<Extracted> {
    let mut wb: Xlsx<Cursor<&[u8]>> = Xlsx::new(Cursor::new(bytes)).map_err(xlsx_err)?;
    let sheets: Vec<String> = wb
        .sheets_metadata()
        .iter()
        .filter(|s| matches!(s.typ, SheetType::WorkSheet))
        .map(|s| s.name.clone())
        .collect();

    let mut out = Extracted::new(DocKind::Xlsx);
    if sheets.is_empty() {
        out.warnings.push("workbook has no worksheets".into());
    }
    let mut budget = MAX_WORKBOOK_TEXT;
    for name in sheets {
        let text = if budget == 0 {
            String::new()
        } else {
            read_sheet(&mut wb, &name, &mut budget, &mut out.warnings)
        };
        out.push_unit(name, text);
    }
    Ok(out)
}

/// Rows as lines, cells joined by `\t` (column gaps kept, aligned to the
/// sheet's leftmost used column), empty rows skipped, trailing empties dropped.
/// Streams cells instead of building a dense range.
fn read_sheet(
    wb: &mut Xlsx<Cursor<&[u8]>>,
    name: &str,
    budget: &mut usize,
    warnings: &mut Vec<String>,
) -> String {
    let limit_note = || {
        format!(
            "workbook text truncated at {} MB",
            MAX_WORKBOOK_TEXT / 1024 / 1024
        )
    };
    let mut reader = match wb.worksheet_cells_reader(name) {
        Ok(r) => r,
        Err(e) => {
            warnings.push(format!("sheet '{name}': {e}"));
            return String::new();
        }
    };
    let mut rows: BTreeMap<u32, Vec<(u32, String)>> = BTreeMap::new();
    let mut min_col = u32::MAX;
    let mut collected = 0usize;
    loop {
        let cell = match reader.next_cell() {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => {
                warnings.push(format!("sheet '{name}': stopped reading: {e}"));
                break;
            }
        };
        let text = cell_text(cell.get_value());
        if text.is_empty() {
            continue;
        }
        let (row, col) = cell.get_position();
        if !rows.contains_key(&row) && rows.len() >= MAX_SHEET_ROWS {
            warnings.push(format!("sheet '{name}' truncated at {MAX_SHEET_ROWS} rows"));
            break;
        }
        collected += text.len();
        if collected > *budget {
            warnings.push(limit_note());
            break;
        }
        min_col = min_col.min(col);
        rows.entry(row).or_default().push((col, text));
    }

    let mut out = String::new();
    for cells in rows.values_mut() {
        cells.sort_by_key(|(c, _)| *c);
        let mut line = String::new();
        let mut prev: Option<u32> = None;
        for (col, text) in cells.iter() {
            let tabs = match prev {
                None => col - min_col,
                Some(p) => (col - p).max(1),
            };
            line.extend(std::iter::repeat_n('\t', tabs as usize));
            line.push_str(text);
            prev = Some(*col);
        }
        if out.len() + line.len() + 1 > *budget {
            warnings.push(limit_note());
            *budget = 0;
            return out;
        }
        out.push_str(&line);
        out.push('\n');
    }
    *budget -= out.len();
    out.pop();
    out
}

fn cell_text(v: &DataRef<'_>) -> String {
    match v {
        DataRef::Int(i) => i.to_string(),
        DataRef::Float(f) => fmt_number(*f),
        DataRef::String(s) => clean_cell(s),
        DataRef::SharedString(s) => clean_cell(s),
        DataRef::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        DataRef::DateTime(dt) => fmt_datetime(dt),
        DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.clone(),
        DataRef::Error(_) => "#ERR".into(),
        DataRef::Empty => String::new(),
    }
}

/// Cell text on one line: tabs and newlines would break the row layout.
fn clean_cell(s: &str) -> String {
    if s.trim().is_empty() {
        return String::new();
    }
    s.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ")
}

/// Integral floats without ".0" (`3`, not `3.0`).
fn fmt_number(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

/// ISO-like rendering without chrono: `2025-10-13`, `2025-10-13 12:00:00`,
/// `12:00:00` (time-only serial < 1), durations as `[h]:mm:ss`.
fn fmt_datetime(dt: &ExcelDateTime) -> String {
    let v = dt.as_f64();
    if !v.is_finite() {
        return format!("{v}");
    }
    if dt.is_duration() {
        let secs = (v * 86_400.0).round() as i64;
        let sign = if secs < 0 { "-" } else { "" };
        let secs = secs.unsigned_abs();
        return format!(
            "{sign}{}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        );
    }
    let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
    if (0.0..1.0).contains(&v) {
        format!("{h:02}:{mi:02}:{s:02}")
    } else if h == 0 && mi == 0 && s == 0 {
        format!("{y:04}-{mo:02}-{d:02}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    }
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
    use calamine::ExcelDateTimeType;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// Overwrite the uncompressed size of `name` in the central directory.
    fn patch_declared_size(bytes: &mut [u8], name: &str, size: u32) {
        let pos = bytes
            .windows(name.len())
            .rposition(|w| w == name.as_bytes())
            .unwrap();
        let header = pos - 46;
        assert_eq!(&bytes[header..header + 4], b"PK\x01\x02");
        bytes[header + 24..header + 28].copy_from_slice(&size.to_le_bytes());
    }

    const CORE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Doc &amp; Title</dc:title></cp:coreProperties>"#;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn docx_bytes(body: &str) -> Vec<u8> {
        let doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {W}><w:body>{body}</w:body></w:document>"#
        );
        build_zip(&[
            ("word/document.xml", doc.as_bytes()),
            ("docProps/core.xml", CORE.as_bytes()),
        ])
    }

    fn cell(t: &str) -> String {
        format!("<w:tc><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>")
    }

    #[test]
    fn docx_paragraphs_entities_and_table() {
        let body = format!(
            "<w:p><w:pPr><w:tabs><w:tab w:val=\"left\" w:pos=\"720\"/></w:tabs></w:pPr>\
             <w:r><w:t>Tom &amp; Jerry</w:t></w:r><w:r><w:tab/><w:t xml:space=\"preserve\">x&#65;</w:t></w:r></w:p>\
             <w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>\
             <w:p><w:r><w:t>end</w:t><w:br/><w:t>line2</w:t></w:r></w:p>",
            cell("a"),
            cell("b"),
            cell("c"),
            cell("d")
        );
        let e = extract(DocKind::Docx, &docx_bytes(&body)).unwrap();
        assert_eq!(e.units.len(), 1);
        assert_eq!(e.units[0].label, "");
        assert_eq!(e.units[0].text, "Tom & Jerry\txA\na | b\nc | d\nend\nline2");
        assert_eq!(e.title.as_deref(), Some("Doc & Title"));
    }

    #[test]
    fn docx_nested_table_is_flattened_into_its_cell() {
        let body = format!(
            "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p>\
             <w:tbl><w:tr>{}{}</w:tr></w:tbl></w:tc>{}</w:tr></w:tbl>",
            cell("p"),
            cell("q"),
            cell("y")
        );
        let e = extract(DocKind::Docx, &docx_bytes(&body)).unwrap();
        assert_eq!(e.units[0].text, "x [p | q] | y");
    }

    #[test]
    fn docx_malformed_xml_is_corrupt() {
        let bytes = build_zip(&[(
            "word/document.xml",
            format!("<w:document {W}><w:body><w:p></w:body></w:document>").as_bytes(),
        )]);
        let r = extract(DocKind::Docx, &bytes);
        assert!(matches!(r, Err(DocError::Corrupt(_))), "{r:?}");
        let bytes = build_zip(&[(
            "word/document.xml",
            format!("<w:document {W}><w:body><w:p>").as_bytes(),
        )]);
        let r = extract(DocKind::Docx, &bytes);
        assert!(matches!(r, Err(DocError::Corrupt(_))), "{r:?}");
    }

    #[test]
    fn docx_declared_size_over_budget_is_too_large() {
        let mut bytes = docx_bytes("<w:p><w:r><w:t>hi</w:t></w:r></w:p>");
        patch_declared_size(&mut bytes, "word/document.xml", 200 * 1024 * 1024);
        let r = extract(DocKind::Docx, &bytes);
        assert!(matches!(r, Err(DocError::TooLarge(_))), "{r:?}");
    }

    fn slide(text: &str) -> String {
        format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p><a:p><a:r><a:t>more</a:t></a:r><a:br/><a:r><a:t>x &lt; y</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    }

    #[test]
    fn pptx_slide_order_follows_sld_id_lst() {
        let pres = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/><p:sldId id="258" r:id="rId4"/></p:sldIdLst></p:presentation>"#;
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="../ppt/slides/slide1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="/ppt/slides/slide2.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide9.xml"/></Relationships>"#;
        let s1 = slide("from slide1");
        let s2 = slide("from slide2");
        let bytes = build_zip(&[
            ("ppt/presentation.xml", pres.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", rels.as_bytes()),
            ("ppt/slides/slide1.xml", s1.as_bytes()),
            ("ppt/slides/slide2.xml", s2.as_bytes()),
            ("docProps/core.xml", CORE.as_bytes()),
        ]);
        let e = extract(DocKind::Pptx, &bytes).unwrap();
        assert_eq!(e.units.len(), 3);
        assert_eq!(e.units[0].text, "from slide2\nmore\nx < y");
        assert_eq!(e.units[1].text, "from slide1\nmore\nx < y");
        assert_eq!(e.units[2].text, "");
        assert!(
            e.warnings.iter().any(|w| w.contains("slide 3")),
            "{:?}",
            e.warnings
        );
        assert_eq!(e.title.as_deref(), Some("Doc & Title"));
    }

    #[test]
    fn resolve_part_normalises() {
        assert_eq!(resolve_part("ppt", "slides/s1.xml"), "ppt/slides/s1.xml");
        assert_eq!(resolve_part("ppt", "../ppt/./s1.xml"), "ppt/s1.xml");
        assert_eq!(resolve_part("ppt", "/ppt/s1.xml"), "ppt/s1.xml");
        assert_eq!(resolve_part("ppt", "../../../x.xml"), "x.xml");
    }

    const SHEET_NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;
    const REL_TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn xlsx_entries() -> Vec<(String, String)> {
        let ct = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/></Types>"#;
        let root_rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_TYPE}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        );
        let workbook = format!(
            r#"<workbook {SHEET_NS} xmlns:r="{REL_TYPE}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/><sheet name="Other" sheetId="2" r:id="rId2"/></sheets></workbook>"#
        );
        let wb_rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_TYPE}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{REL_TYPE}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{REL_TYPE}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
        );
        let sst = format!(
            r#"<sst {SHEET_NS} count="2" uniqueCount="2"><si><t>Name</t></si><si><t>Qty</t></si></sst>"#
        );
        let sheet1 = format!(
            r#"<worksheet {SHEET_NS}><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>apple</t></is></c><c r="B2"><v>3</v></c><c r="C2"/></row><row r="4"><c r="A4"><v>2.5</v></c><c r="C4" t="b"><v>1</v></c></row></sheetData></worksheet>"#
        );
        let sheet2 = format!(
            r#"<worksheet {SHEET_NS}><sheetData><row r="1"><c r="B1" t="str"><v>hello</v></c><c r="C1" t="e"><v>#DIV/0!</v></c></row></sheetData></worksheet>"#
        );
        vec![
            ("[Content_Types].xml".into(), ct.into()),
            ("_rels/.rels".into(), root_rels),
            ("xl/workbook.xml".into(), workbook),
            ("xl/_rels/workbook.xml.rels".into(), wb_rels),
            ("xl/sharedStrings.xml".into(), sst),
            ("xl/worksheets/sheet1.xml".into(), sheet1),
            ("xl/worksheets/sheet2.xml".into(), sheet2),
            ("docProps/core.xml".into(), CORE.into()),
        ]
    }

    fn xlsx_bytes(extra: &[(&str, &[u8])]) -> Vec<u8> {
        let entries = xlsx_entries();
        let mut all: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_bytes()))
            .collect();
        all.extend_from_slice(extra);
        build_zip(&all)
    }

    #[test]
    fn xlsx_sheets_rows_and_cells() {
        let e = extract(DocKind::Xlsx, &xlsx_bytes(&[])).unwrap();
        assert_eq!(e.units.len(), 2);
        assert_eq!(e.units[0].label, "Data");
        assert_eq!(e.units[1].label, "Other");
        assert_eq!(e.units[0].text, "Name\tQty\napple\t3\n2.5\t\tTRUE");
        assert_eq!(e.units[1].text, "hello\t#ERR");
        assert_eq!(e.title.as_deref(), Some("Doc & Title"));
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
    }

    #[test]
    fn xlsx_declared_size_over_budget_is_too_large() {
        let mut bytes = xlsx_bytes(&[("xl/media/big.bin", b"0123456789")]);
        patch_declared_size(&mut bytes, "xl/media/big.bin", 200 * 1024 * 1024);
        let r = extract(DocKind::Xlsx, &bytes);
        assert!(matches!(r, Err(DocError::TooLarge(_))), "{r:?}");
    }

    #[test]
    fn inflated_size_is_checked_even_when_header_lies() {
        let zeros = vec![0u8; 64 * 1024];
        let mut bytes = build_zip(&[("bomb.bin", &zeros)]);
        patch_declared_size(&mut bytes, "bomb.bin", 10);
        let r = check_zip_budget(&bytes, 1024);
        assert!(matches!(r, Err(DocError::TooLarge(_))), "{r:?}");
        assert!(check_zip_budget(&bytes, 1024 * 1024).is_ok());
    }

    #[test]
    fn ole_container_is_not_parsed_as_ooxml() {
        let mut bytes = CFB_MAGIC.to_vec();
        bytes.extend_from_slice(&[0u8; 600]);
        let r = extract(DocKind::Docx, &bytes);
        assert!(matches!(r, Err(DocError::Corrupt(_))), "{r:?}");
    }

    #[test]
    fn number_and_date_formatting() {
        assert_eq!(fmt_number(3.0), "3");
        assert_eq!(fmt_number(-2.0), "-2");
        assert_eq!(fmt_number(2.5), "2.5");
        let dt = |v| ExcelDateTime::new(v, ExcelDateTimeType::DateTime, false);
        assert_eq!(fmt_datetime(&dt(45943.0)), "2025-10-13");
        assert_eq!(fmt_datetime(&dt(45943.5)), "2025-10-13 12:00:00");
        assert_eq!(fmt_datetime(&dt(0.75)), "18:00:00");
        let dur = ExcelDateTime::new(1.5, ExcelDateTimeType::TimeDelta, false);
        assert_eq!(fmt_datetime(&dur), "36:00:00");
    }
}
