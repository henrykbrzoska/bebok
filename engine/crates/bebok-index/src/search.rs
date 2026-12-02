//! Tantivy full-text index over file paths and contents.

use std::path::{Path, PathBuf};

use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{IndexRecordOption, STORED, STRING, Schema, TEXT, Value};
use tantivy::{Index, IndexWriter, Term, doc};

use crate::backend::CODE_INDEX_SCHEMA_VERSION;

/// One search hit.
#[derive(Debug, Clone)]
pub struct Hit {
    pub path: String,
    pub score: f32,
}

/// Full-text code index stored under `<index_dir>/tantivy-v<schema>`.
pub struct CodeIndex {
    dir: PathBuf,
    index: Index,
    path_field: tantivy::schema::Field,
    content_field: tantivy::schema::Field,
    extension_field: tantivy::schema::Field,
}

impl CodeIndex {
    /// Directory the index lives under.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Schema: `path` is tokenized (so a file-name fragment matches) and stored,
/// `content` is tokenized only, `extension` is a raw lower-cased keyword so
/// the extension filter can run inside the query instead of after top-N.
fn build_schema() -> (
    Schema,
    tantivy::schema::Field,
    tantivy::schema::Field,
    tantivy::schema::Field,
) {
    let mut builder = Schema::builder();
    let path_field = builder.add_text_field("path", TEXT | STORED);
    let content_field = builder.add_text_field("content", TEXT);
    let extension_field = builder.add_text_field("extension", STRING | STORED);
    (builder.build(), path_field, content_field, extension_field)
}

fn extension_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => "",
    }
}

/// Normalised extension filter: no leading dot, lower-case.
fn normalize_extension(filter: &str) -> String {
    filter.trim().trim_start_matches('.').to_ascii_lowercase()
}

impl CodeIndex {
    /// Open (creating) the index under `index_dir/tantivy-v<schema>`. The
    /// schema version is part of the directory name, so a schema change
    /// starts a fresh index instead of opening an incompatible one.
    pub fn open(index_dir: &Path) -> Result<Self, String> {
        let dir = index_dir.join(format!("tantivy-v{CODE_INDEX_SCHEMA_VERSION}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let (schema, path_field, content_field, extension_field) = build_schema();
        let index = Index::create_in_dir(&dir, schema.clone())
            .or_else(|_| Index::open_in_dir(&dir))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            dir,
            index,
            path_field,
            content_field,
            extension_field,
        })
    }

    /// Delete everything and index `files` (path + content pairs) from scratch.
    pub fn rebuild(&self, files: &[(String, String)]) -> Result<(), String> {
        let mut writer: IndexWriter = self.index.writer(50_000_000).map_err(|e| e.to_string())?;
        writer.delete_all_documents().map_err(|e| e.to_string())?;
        for (path, content) in files {
            writer
                .add_document(doc!(
                    self.path_field => path.as_str(),
                    self.content_field => content.as_str(),
                    self.extension_field => extension_of(path).to_ascii_lowercase(),
                ))
                .map_err(|e| e.to_string())?;
        }
        writer.commit().map_err(|e| e.to_string())?;
        // Release the write lock before any reader touches the index.
        drop(writer);
        Ok(())
    }

    /// Full-text query over file paths and contents, optionally restricted
    /// to one extension. The extension filter is part of the query, so up to
    /// `limit` matching hits come back (not top-`limit` minus filtered ones).
    pub fn query(
        &self,
        q: &str,
        extension_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, String> {
        let reader = self.index.reader().map_err(|e| e.to_string())?;
        let searcher = reader.searcher();
        let parser = QueryParser::for_index(&self.index, vec![self.path_field, self.content_field]);
        let text_query = parser.parse_query(q).map_err(|e| e.to_string())?;
        let query: Box<dyn Query> = match extension_filter.map(normalize_extension) {
            Some(ext) if !ext.is_empty() => {
                let ext_query = TermQuery::new(
                    Term::from_field_text(self.extension_field, &ext),
                    IndexRecordOption::Basic,
                );
                Box::new(BooleanQuery::new(vec![
                    (Occur::Must, text_query),
                    (Occur::Must, Box::new(ext_query)),
                ]))
            }
            _ => text_query,
        };
        let top = searcher
            .search(&query, &TopDocs::with_limit(limit.max(1)))
            .map_err(|e| e.to_string())?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let doc: tantivy::TantivyDocument = searcher.doc(addr).map_err(|e| e.to_string())?;
            let path = doc
                .get_first(self.path_field)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            hits.push(Hit { path, score });
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bebok-search-{tag}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn extension_of_uses_the_file_name() {
        assert_eq!(extension_of("src/main.rs"), "rs");
        assert_eq!(extension_of("a.b/Makefile"), "");
        assert_eq!(extension_of(".gitignore"), "");
        assert_eq!(extension_of("x/types.d.ts"), "ts");
        assert_eq!(normalize_extension(".RS"), "rs");
    }

    #[test]
    fn file_name_fragment_matches_path() {
        let dir = tmp("path");
        let idx = CodeIndex::open(&dir).unwrap();
        idx.rebuild(&[
            (
                "src/agent/index_prompt.rs".to_string(),
                "nothing relevant here".to_string(),
            ),
            ("src/other.rs".to_string(), "unrelated body".to_string()),
        ])
        .unwrap();
        let hits = idx.query("index_prompt", None, 5).unwrap();
        assert_eq!(hits.len(), 1, "got {hits:?}");
        assert_eq!(hits[0].path, "src/agent/index_prompt.rs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extension_filter_runs_before_top_n() {
        let dir = tmp("ext");
        let idx = CodeIndex::open(&dir).unwrap();
        // Many strong `.ts` matches would fill the top-N before the single
        // `.rs` hit if the filter ran after the limit.
        let mut files: Vec<(String, String)> = (0..20)
            .map(|i| (format!("web/f{i}.ts"), "needle needle needle".to_string()))
            .collect();
        files.push(("src/lib.rs".to_string(), "needle".to_string()));
        files.push(("src/Up.RS".to_string(), "needle".to_string()));
        idx.rebuild(&files).unwrap();
        let hits = idx.query("needle", Some(".rs"), 2).unwrap();
        let mut paths: Vec<_> = hits.iter().map(|h| h.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, vec!["src/Up.RS", "src/lib.rs"]);
        let ts = idx.query("needle", Some("ts"), 5).unwrap();
        assert_eq!(ts.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
