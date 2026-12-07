//! Full-text name search backed by Tantivy.
//!
//! Every entry is indexed with only its *name* analysed four ways (exact, words, word
//! prefixes, trigrams) plus filters. Paths are resolved from SQLite after the search, so
//! renaming a folder only re-indexes that folder's own document.

use crate::db::Entry;
use crate::text;
use anyhow::Result;
use std::path::Path;
use std::time::{Duration, Instant};
use tantivy::collector::{Count, TopDocs};
use tantivy::directory::MmapDirectory;
use tantivy::query::{BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, Query, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, FAST, INDEXED,
    STORED, STRING,
};
use tantivy::tokenizer::{TextAnalyzer, WhitespaceTokenizer};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term};

/// Bump when the schema or analysis changes: the index is then rebuilt from SQLite.
const SCHEMA_VERSION: &str = "3";
const WRITER_HEAP: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct Fields {
    id: Field,
    root: Field,
    is_dir: Field,
    ext: Field,
    exact: Field,
    words: Field,
    prefix: Field,
    tri: Field,
}

fn build_schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let ws = |opt: IndexRecordOption| {
        TextOptions::default()
            .set_indexing_options(TextFieldIndexing::default().set_tokenizer("ws").set_index_option(opt))
    };
    let f = Fields {
        id: b.add_u64_field("id", INDEXED | STORED | FAST),
        root: b.add_u64_field("root", INDEXED),
        is_dir: b.add_u64_field("dir", INDEXED),
        ext: b.add_text_field("ext", STRING),
        exact: b.add_text_field("exact", STRING),
        words: b.add_text_field("words", ws(IndexRecordOption::WithFreqs)),
        prefix: b.add_text_field("prefix", ws(IndexRecordOption::Basic)),
        tri: b.add_text_field("tri", ws(IndexRecordOption::Basic)),
    };
    (b.build(), f)
}

fn register_tokenizers(index: &Index) {
    index
        .tokenizers()
        .register("ws", TextAnalyzer::builder(WhitespaceTokenizer::default()).build());
}

pub struct SearchIndex {
    pub index: Index,
    pub reader: IndexReader,
    pub fields: Fields,
    /// True when the index was (re)created and must be filled from SQLite.
    pub fresh: bool,
}

pub fn open(dir: &Path) -> Result<SearchIndex> {
    std::fs::create_dir_all(dir)?;
    let version_file = dir.join("SCHEMA_VERSION");
    let current = std::fs::read_to_string(&version_file).unwrap_or_default();
    let mut fresh = false;
    if current.trim() != SCHEMA_VERSION {
        // Wipe and recreate.
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            if p.is_dir() {
                std::fs::remove_dir_all(&p)?;
            } else {
                std::fs::remove_file(&p)?;
            }
        }
        fresh = true;
    }
    let (schema, fields) = build_schema();
    let index = match Index::open_or_create(MmapDirectory::open(dir)?, schema.clone()) {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!("search index unreadable ({e}); rebuilding");
            std::fs::remove_dir_all(dir)?;
            std::fs::create_dir_all(dir)?;
            fresh = true;
            Index::open_or_create(MmapDirectory::open(dir)?, schema)?
        }
    };
    std::fs::write(&version_file, SCHEMA_VERSION)?;
    register_tokenizers(&index);
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::OnCommitWithDelay)
        .try_into()?;
    Ok(SearchIndex { index, reader, fields, fresh })
}

impl SearchIndex {
    pub fn writer(&self) -> Result<SearchWriter> {
        let w: IndexWriter<TantivyDocument> = self.index.writer_with_num_threads(1, WRITER_HEAP)?;
        Ok(SearchWriter { w, f: self.fields, pending: 0, last_commit: Instant::now() })
    }

    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }
}

pub struct SearchWriter {
    w: IndexWriter<TantivyDocument>,
    f: Fields,
    pending: usize,
    last_commit: Instant,
}

impl SearchWriter {
    fn doc(&self, e: &Entry) -> TantivyDocument {
        let f = &self.f;
        let mut d = TantivyDocument::new();
        d.add_u64(f.id, e.id as u64);
        d.add_u64(f.root, e.root_id as u64);
        d.add_u64(f.is_dir, e.is_dir as u64);
        if !e.ext.is_empty() {
            d.add_text(f.ext, &e.ext);
        }
        d.add_text(f.exact, text::fold(&e.name));
        d.add_text(f.words, text::words(&e.name).join(" "));
        d.add_text(f.prefix, text::prefixes(&e.name));
        d.add_text(f.tri, text::trigrams_of(&e.name).join(" "));
        d
    }

    /// Insert or replace the document of an entry.
    pub fn upsert(&mut self, e: &Entry) -> Result<()> {
        self.w.delete_term(Term::from_field_u64(self.f.id, e.id as u64));
        self.w.add_document(self.doc(e))?;
        self.pending += 1;
        Ok(())
    }

    /// Add without deleting first: only for ids that are known to be new.
    pub fn add_new(&mut self, e: &Entry) -> Result<()> {
        self.w.add_document(self.doc(e))?;
        self.pending += 1;
        Ok(())
    }

    pub fn delete(&mut self, id: i64) {
        self.w.delete_term(Term::from_field_u64(self.f.id, id as u64));
        self.pending += 1;
    }

    pub fn delete_root(&mut self, root_id: i64) {
        self.w.delete_term(Term::from_field_u64(self.f.root, root_id as u64));
        self.pending += 1;
    }

    pub fn clear(&mut self) -> Result<()> {
        self.w.delete_all_documents()?;
        self.pending += 1;
        Ok(())
    }

    pub fn is_dirty(&self) -> bool {
        self.pending > 0
    }

    pub fn commit(&mut self) -> Result<()> {
        if self.pending > 0 {
            self.w.commit()?;
            self.pending = 0;
        }
        self.last_commit = Instant::now();
        Ok(())
    }

    /// Commit when enough changes piled up or they have waited long enough.
    pub fn maybe_commit(&mut self, max_ops: usize, max_age: Duration) -> Result<bool> {
        if self.pending > 0 && (self.pending >= max_ops || self.last_commit.elapsed() >= max_age) {
            self.commit()?;
            return Ok(true);
        }
        Ok(false)
    }
}

// ---------------- querying ----------------

#[derive(Debug, Default)]
pub struct ParsedQuery {
    /// Folded alphanumeric words from the free text.
    pub tokens: Vec<String>,
    /// Folded full query text (for exact-name match).
    pub full: String,
    pub ext: Vec<String>,
    pub dir: Option<bool>,
}

/// Supports filters `ext:pdf,docx` and `type:folder|file` next to free text.
pub fn parse_query(q: &str) -> ParsedQuery {
    let mut p = ParsedQuery::default();
    let mut free = Vec::new();
    for part in q.split_whitespace() {
        let lower = part.to_lowercase();
        if let Some(v) = lower.strip_prefix("ext:") {
            p.ext.extend(v.split(',').map(|s| s.trim_start_matches('.').to_string()).filter(|s| !s.is_empty()));
        } else if let Some(v) = lower.strip_prefix("type:").or_else(|| lower.strip_prefix("is:")) {
            p.dir = match v {
                "folder" | "dir" | "directory" => Some(true),
                "file" => Some(false),
                _ => p.dir,
            };
        } else {
            free.push(part);
        }
    }
    let free = free.join(" ");
    p.full = text::fold(free.trim());
    p.tokens = text::words(&free);
    p
}

#[derive(Debug)]
pub struct Hit {
    pub id: i64,
    pub score: f32,
}

pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub total: usize,
    pub tokens: Vec<String>,
}

fn term_q(field: Field, s: &str, boost: f32) -> Box<dyn Query> {
    let q: Box<dyn Query> = Box::new(TermQuery::new(
        Term::from_field_text(field, s),
        IndexRecordOption::WithFreqs,
    ));
    if (boost - 1.0).abs() < f32::EPSILON {
        q
    } else {
        Box::new(BoostQuery::new(q, boost))
    }
}

/// Query for one token: exact word > word prefix > fuzzy word > infix (trigrams).
fn token_query(f: &Fields, t: &str) -> Box<dyn Query> {
    let n = t.chars().count();
    let mut should: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Should, term_q(f.words, t, 6.0))];
    let pfx: String = t.chars().take(text::MAX_PREFIX).collect();
    should.push((Occur::Should, term_q(f.prefix, &pfx, 3.0)));
    if n >= 4 {
        let dist = if n >= 8 { 2 } else { 1 };
        let fz = FuzzyTermQuery::new(Term::from_field_text(f.words, t), dist, true);
        should.push((Occur::Should, Box::new(BoostQuery::new(Box::new(fz), 1.0))));
    }
    if n >= 3 {
        let tris = text::trigrams_of(t);
        if !tris.is_empty() {
            let must: Vec<(Occur, Box<dyn Query>)> = tris
                .iter()
                .map(|g| (Occur::Must, term_q(f.tri, g, 1.0)))
                .collect();
            should.push((Occur::Should, Box::new(BoostQuery::new(Box::new(BooleanQuery::new(must)), 0.3))));
        }
    }
    Box::new(BooleanQuery::new(should))
}

pub fn search(
    idx: &SearchIndex,
    q: &str,
    root: Option<i64>,
    limit: usize,
) -> Result<SearchResult> {
    let p = parse_query(q);
    let f = &idx.fields;
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();

    for t in &p.tokens {
        clauses.push((Occur::Must, token_query(f, t)));
    }
    if !p.full.is_empty() {
        clauses.push((Occur::Should, term_q(f.exact, &p.full, 20.0)));
    }
    let has_text = !p.tokens.is_empty();
    if !p.ext.is_empty() {
        let any: Vec<(Occur, Box<dyn Query>)> =
            p.ext.iter().map(|e| (Occur::Should, term_q(f.ext, e, 1.0))).collect();
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(any))));
    }
    if let Some(d) = p.dir {
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(Term::from_field_u64(f.is_dir, d as u64), IndexRecordOption::Basic)),
        ));
    }
    if let Some(r) = root {
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(Term::from_field_u64(f.root, r as u64), IndexRecordOption::Basic)),
        ));
    }
    if !has_text && p.ext.is_empty() && p.dir.is_none() {
        return Ok(SearchResult { hits: vec![], total: 0, tokens: vec![] });
    }

    let query = BooleanQuery::new(clauses);
    let searcher = idx.reader.searcher();
    let (top, total) = searcher.search(&query, &(TopDocs::with_limit(limit), Count))?;
    let mut hits = Vec::with_capacity(top.len());
    for (score, addr) in top {
        let doc: TantivyDocument = searcher.doc(addr)?;
        if let Some(id) = doc.get_first(f.id).and_then(|v| v.as_u64()) {
            hits.push(Hit { id: id as i64, score });
        }
    }
    Ok(SearchResult { hits, total, tokens: p.tokens })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, name: &str, is_dir: bool) -> Entry {
        Entry {
            id,
            root_id: 1,
            parent_id: Some(0),
            name: name.into(),
            is_dir,
            ext: crate::db::ext_of(name, is_dir),
            size: 0,
            mtime: 0,
            path: format!(r"C:\r\{name}"),
        }
    }

    fn setup() -> (tempfile::TempDir, SearchIndex) {
        let dir = tempfile::tempdir().unwrap();
        let idx = open(dir.path()).unwrap();
        let mut w = idx.writer().unwrap();
        for (i, (n, d)) in [
            ("report.pdf", false),
            ("Quarterly Report 2024.xlsx", false),
            ("reporting-tools", true),
            ("airport.jpg", false),
            ("Báo cáo tài chính.docx", false),
            ("MyHolidayPhotos", true),
            ("unrelated.txt", false),
        ]
        .iter()
        .enumerate()
        {
            w.add_new(&entry(i as i64 + 1, n, *d)).unwrap();
        }
        w.commit().unwrap();
        idx.reader.reload().unwrap();
        (dir, idx)
    }

    fn names(idx: &SearchIndex, q: &str) -> Vec<i64> {
        search(idx, q, None, 20).unwrap().hits.iter().map(|h| h.id).collect()
    }

    #[test]
    fn exact_ranks_first() {
        let (_d, idx) = setup();
        assert_eq!(names(&idx, "report.pdf")[0], 1);
    }

    #[test]
    fn prefix_and_fuzzy() {
        let (_d, idx) = setup();
        let r = names(&idx, "repo");
        assert!(r.contains(&1) && r.contains(&2) && r.contains(&3));
        assert!(names(&idx, "reprot").contains(&1), "typo should match");
        assert!(names(&idx, "port").contains(&4), "infix should match");
        assert!(!names(&idx, "repo").contains(&7));
    }

    #[test]
    fn diacritics_camel_and_filters() {
        let (_d, idx) = setup();
        assert!(names(&idx, "bao cao").contains(&5));
        assert!(names(&idx, "holiday").contains(&6));
        assert_eq!(names(&idx, "report type:folder"), vec![3]);
        assert_eq!(names(&idx, "ext:xlsx"), vec![2]);
    }
}
