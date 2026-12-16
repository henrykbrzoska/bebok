use std::path::{Path, PathBuf};

use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, STORED, STRING, Schema, TEXT, Value};
use tantivy::{Index, IndexWriter, ReloadPolicy, TantivyError, Term, doc};

use crate::backend::CODE_INDEX_SCHEMA_VERSION;

const WRITER_HEAP_BYTES: usize = 32_000_000;
const WRITER_THREADS: usize = 1;

/// One search hit.
#[derive(Debug, Clone)]
pub struct Hit {
    pub path: String,
    pub score: f32,
}

/// Why opening a writer / committing failed.
#[derive(Debug)]
pub enum IndexError {
    LockBusy,
    Other(String),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexError::LockBusy => f.write_str("index is locked by another writer"),
            IndexError::Other(e) => f.write_str(e),
        }
    }
}

impl From<TantivyError> for IndexError {
    fn from(e: TantivyError) -> Self {
        match e {
            TantivyError::LockFailure(..) => IndexError::LockBusy,
            other => IndexError::Other(other.to_string()),
        }
    }
}

fn other(e: impl std::fmt::Display) -> IndexError {
    IndexError::Other(e.to_string())
}

#[derive(Clone, Copy)]
struct Fields {
    path: Field,
    path_key: Field,
    content: Field,
    extension: Field,
}

/// Full-text code index stored under `<index_dir>/tantivy-v<schema>`.
pub struct CodeIndex {
    dir: PathBuf,
    index: Index,
    fields: Fields,
}

fn build_schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    let path = builder.add_text_field("path", TEXT | STORED);
    let path_key = builder.add_text_field("path_key", STRING);
    let content = builder.add_text_field("content", TEXT);
    let extension = builder.add_text_field("extension", STRING | STORED);
    (
        builder.build(),
        Fields {
            path,
            path_key,
            content,
            extension,
        },
    )
}

fn extension_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => "",
    }
}

fn normalize_extension(filter: &str) -> String {
    filter.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn tantivy_dir(index_dir: &Path) -> PathBuf {
    index_dir.join(format!("tantivy-v{CODE_INDEX_SCHEMA_VERSION}"))
}

impl CodeIndex {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn open(index_dir: &Path) -> Result<Self, String> {
        let dir = tantivy_dir(index_dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let (schema, fields) = build_schema();
        let index = match Index::open_in_dir(&dir) {
            Ok(index) => index,
            Err(_) => Index::create_in_dir(&dir, schema).map_err(|e| e.to_string())?,
        };
        Ok(Self { dir, index, fields })
    }

    pub fn open_existing(index_dir: &Path) -> Result<Self, String> {
        let dir = tantivy_dir(index_dir);
        let index = Index::open_in_dir(&dir).map_err(|_| "index not built".to_string())?;
        let (_, fields) = build_schema();
        Ok(Self { dir, index, fields })
    }

    pub fn num_docs(&self) -> u64 {
        self.index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map(|r: tantivy::IndexReader| r.searcher().num_docs())
            .unwrap_or(0)
    }

    pub fn batch(&self) -> Result<Batch<'_>, IndexError> {
        let writer = self
            .index
            .writer_with_num_threads(WRITER_THREADS, WRITER_HEAP_BYTES)?;
        Ok(Batch {
            fields: self.fields,
            writer,
            _index: self,
        })
    }

    pub fn rebuild(&self, files: &[(String, String)]) -> Result<(), IndexError> {
        let mut batch = self.batch()?;
        batch.delete_all()?;
        for (path, content) in files {
            batch.add(path, content)?;
        }
        batch.commit()
    }

    pub fn query(
        &self,
        q: &str,
        extension_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, String> {
        let reader = self.index.reader().map_err(|e| e.to_string())?;
        let searcher = reader.searcher();
        let parser =
            QueryParser::for_index(&self.index, vec![self.fields.path, self.fields.content]);
        let text_query = parser.parse_query(q).map_err(|e| e.to_string())?;
        let query: Box<dyn Query> = match extension_filter.map(normalize_extension) {
            Some(ext) if !ext.is_empty() => {
                let ext_query = TermQuery::new(
                    Term::from_field_text(self.fields.extension, &ext),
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
                .get_first(self.fields.path)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            hits.push(Hit { path, score });
        }
        Ok(hits)
    }
}

/// One write transaction: holds the index lock until commit / drop.
pub struct Batch<'a> {
    fields: Fields,
    writer: IndexWriter,
    _index: &'a CodeIndex,
}

impl Batch<'_> {
    pub fn delete_all(&mut self) -> Result<(), IndexError> {
        self.writer.delete_all_documents()?;
        Ok(())
    }

    pub fn add(&mut self, path: &str, content: &str) -> Result<(), IndexError> {
        let f = self.fields;
        self.writer
            .add_document(doc!(
                f.path => path,
                f.path_key => path,
                f.content => content,
                f.extension => extension_of(path).to_ascii_lowercase(),
            ))
            .map_err(other)?;
        Ok(())
    }

    pub fn upsert(&mut self, path: &str, content: &str) -> Result<(), IndexError> {
        self.remove(path);
        self.add(path, content)
    }

    pub fn remove(&mut self, path: &str) {
        self.writer
            .delete_term(Term::from_field_text(self.fields.path_key, path));
    }

    pub fn commit(mut self) -> Result<(), IndexError> {
        self.writer.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bebok-search-{tag}-{}", uuid::Uuid::new_v4()))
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

    #[test]
    fn upsert_and_remove_touch_one_document() {
        let dir = tmp("upsert");
        let idx = CodeIndex::open(&dir).unwrap();
        idx.rebuild(&[
            ("a.rs".to_string(), "alphaword".to_string()),
            ("b.rs".to_string(), "betaword".to_string()),
        ])
        .unwrap();
        let mut batch = idx.batch().unwrap();
        batch.upsert("a.rs", "gammaword").unwrap();
        batch.remove("b.rs");
        batch.commit().unwrap();
        assert_eq!(idx.num_docs(), 1);
        assert!(idx.query("alphaword", None, 5).unwrap().is_empty());
        assert!(idx.query("betaword", None, 5).unwrap().is_empty());
        assert_eq!(idx.query("gammaword", None, 5).unwrap()[0].path, "a.rs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_writer_reports_lock_busy() {
        let dir = tmp("lock");
        let idx = CodeIndex::open(&dir).unwrap();
        let _held = idx.batch().unwrap();
        let again = CodeIndex::open(&dir).unwrap();
        assert!(matches!(again.batch(), Err(IndexError::LockBusy)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
