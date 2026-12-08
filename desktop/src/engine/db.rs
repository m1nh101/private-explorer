//! SQLite storage. One writer connection (owned by the sync thread) plus a small pool
//! of read connections for the UI's queries. WAL mode lets readers run during writes.

use crate::engine::config::dir_prefix;
use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS roots(
    id        INTEGER PRIMARY KEY,
    path      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    entry_id  INTEGER,
    last_scan INTEGER
);
CREATE TABLE IF NOT EXISTS entries(
    id        INTEGER PRIMARY KEY,
    root_id   INTEGER NOT NULL,
    parent_id INTEGER,
    name      TEXT NOT NULL,
    is_dir    INTEGER NOT NULL,
    ext       TEXT NOT NULL DEFAULT '',
    size      INTEGER NOT NULL DEFAULT 0,
    mtime     INTEGER NOT NULL DEFAULT 0,
    path      TEXT NOT NULL COLLATE NOCASE
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_entries_path ON entries(path);
CREATE INDEX IF NOT EXISTS ix_entries_parent ON entries(parent_id);
CREATE INDEX IF NOT EXISTS ix_entries_root ON entries(root_id);
CREATE TABLE IF NOT EXISTS settings(
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

fn configure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA temp_store=MEMORY;
         PRAGMA cache_size=-16000;
         PRAGMA mmap_size=268435456;
         PRAGMA busy_timeout=10000;",
    )?;
    Ok(())
}

pub fn open_writer(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    configure(&conn)?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

/// Read-only connection pool. Connections are created lazily and returned after use.
#[derive(Clone)]
pub struct ReadPool {
    path: PathBuf,
    free: Arc<Mutex<Vec<Connection>>>,
}

impl ReadPool {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), free: Arc::new(Mutex::new(Vec::new())) }
    }

    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = match self.free.lock().pop() {
            Some(c) => c,
            None => {
                let c = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                configure(&c)?;
                c
            }
        };
        let r = f(&conn);
        let mut free = self.free.lock();
        if free.len() < 4 {
            free.push(conn);
        }
        r
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i64,
    pub root_id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub is_dir: bool,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
    pub path: String,
}

const ENTRY_COLS: &str = "id, root_id, parent_id, name, is_dir, ext, size, mtime, path";

fn row_to_entry(r: &rusqlite::Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        root_id: r.get(1)?,
        parent_id: r.get(2)?,
        name: r.get(3)?,
        is_dir: r.get::<_, i64>(4)? != 0,
        ext: r.get(5)?,
        size: r.get(6)?,
        mtime: r.get(7)?,
        path: r.get(8)?,
    })
}

/// Compact listing row (the client already knows the parent).
#[derive(Debug, Clone)]
pub struct Child {
    pub id: i64,
    pub name: String,
    pub is_dir: bool,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct Root {
    pub id: i64,
    pub path: String,
    pub entry_id: Option<i64>,
    pub last_scan: Option<i64>,
}

pub fn ext_of(name: &str, is_dir: bool) -> String {
    if is_dir {
        return String::new();
    }
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// Bounds of a subtree in `path` order: `[prefix, upper)` where prefix ends with `\`.
/// `\` (0x5C) + 1 = `]`, so every descendant sorts inside the range.
pub fn subtree_range(path: &str) -> (String, String) {
    let lo = dir_prefix(path);
    let mut hi = lo.clone();
    hi.pop();
    hi.push(']');
    (lo, hi)
}

// ---------- reads ----------

pub fn get(conn: &Connection, id: i64) -> Result<Option<Entry>> {
    Ok(conn
        .query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id=?1"), [id], row_to_entry)
        .optional()?)
}

pub fn get_by_path(conn: &Connection, path: &str) -> Result<Option<Entry>> {
    Ok(conn
        .query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE path=?1"), [path], row_to_entry)
        .optional()?)
}

pub fn get_many(conn: &Connection, ids: &[i64]) -> Result<Vec<Entry>> {
    let mut stmt =
        conn.prepare_cached(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id=?1"))?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(e) = stmt.query_row([id], row_to_entry).optional()? {
            out.push(e);
        }
    }
    Ok(out)
}

pub fn children(conn: &Connection, parent_id: i64) -> Result<Vec<Child>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, is_dir, ext, size, mtime FROM entries WHERE parent_id=?1",
    )?;
    let mut v: Vec<Child> = stmt
        .query_map([parent_id], |r| {
            Ok(Child {
                id: r.get(0)?,
                name: r.get(1)?,
                is_dir: r.get::<_, i64>(2)? != 0,
                ext: r.get(3)?,
                size: r.get(4)?,
                mtime: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| crate::engine::text::natural_cmp(&a.name, &b.name)));
    Ok(v)
}

/// Ancestors from the root down to (excluding) `id`.
pub fn ancestors(conn: &Connection, id: i64) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut cur = get(conn, id)?.and_then(|e| e.parent_id);
    let mut guard = 0;
    while let Some(pid) = cur {
        guard += 1;
        if guard > 4096 {
            break;
        }
        match get(conn, pid)? {
            Some(e) => {
                cur = e.parent_id;
                out.push(e);
            }
            None => break,
        }
    }
    out.reverse();
    Ok(out)
}

pub fn roots(conn: &Connection) -> Result<Vec<Root>> {
    let mut stmt = conn.prepare_cached("SELECT id, path, entry_id, last_scan FROM roots ORDER BY path")?;
    let v = stmt
        .query_map([], |r| {
            Ok(Root { id: r.get(0)?, path: r.get(1)?, entry_id: r.get(2)?, last_scan: r.get(3)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

pub fn count_entries(conn: &Connection) -> Result<u64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get::<_, i64>(0))? as u64)
}

pub fn count_root_entries(conn: &Connection, root_id: i64) -> Result<u64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM entries WHERE root_id=?1", [root_id], |r| {
        r.get::<_, i64>(0)
    })? as u64)
}

// ---------- writes ----------

pub fn insert_root(conn: &Connection, path: &str) -> Result<i64> {
    conn.execute("INSERT OR IGNORE INTO roots(path) VALUES(?1)", [path])?;
    Ok(conn.query_row("SELECT id FROM roots WHERE path=?1", [path], |r| r.get(0))?)
}

pub fn set_root_entry(conn: &Connection, root_id: i64, entry_id: i64) -> Result<()> {
    conn.execute("UPDATE roots SET entry_id=?2 WHERE id=?1", params![root_id, entry_id])?;
    Ok(())
}

pub fn set_root_scanned(conn: &Connection, root_id: i64, ts: i64) -> Result<()> {
    conn.execute("UPDATE roots SET last_scan=?2 WHERE id=?1", params![root_id, ts])?;
    Ok(())
}

pub fn delete_root(conn: &Connection, root_id: i64) -> Result<()> {
    conn.execute("DELETE FROM entries WHERE root_id=?1", [root_id])?;
    conn.execute("DELETE FROM roots WHERE id=?1", [root_id])?;
    Ok(())
}

pub struct NewEntry<'a> {
    pub root_id: i64,
    pub parent_id: Option<i64>,
    pub name: &'a str,
    pub is_dir: bool,
    pub size: i64,
    pub mtime: i64,
    pub path: &'a str,
}

pub fn insert(conn: &Connection, e: &NewEntry) -> Result<i64> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO entries(root_id, parent_id, name, is_dir, ext, size, mtime, path)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    stmt.execute(params![
        e.root_id,
        e.parent_id,
        e.name,
        e.is_dir as i64,
        ext_of(e.name, e.is_dir),
        e.size,
        e.mtime,
        e.path
    ])?;
    Ok(conn.last_insert_rowid())
}

pub fn update_meta(conn: &Connection, id: i64, name: &str, size: i64, mtime: i64) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "UPDATE entries SET name=?2, ext=?3, size=?4, mtime=?5 WHERE id=?1",
    )?;
    let is_dir: bool = conn.query_row("SELECT is_dir FROM entries WHERE id=?1", [id], |r| {
        r.get::<_, i64>(0).map(|v| v != 0)
    })?;
    stmt.execute(params![id, name, ext_of(name, is_dir), size, mtime])?;
    Ok(())
}

/// Ids of an entry and all its descendants.
pub fn subtree_ids(conn: &Connection, id: i64, path: &str) -> Result<Vec<i64>> {
    let (lo, hi) = subtree_range(path);
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM entries WHERE id=?1 OR (path>=?2 AND path<?3)",
    )?;
    let v = stmt
        .query_map(params![id, lo, hi], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

pub fn delete_subtree(conn: &Connection, id: i64, path: &str) -> Result<()> {
    let (lo, hi) = subtree_range(path);
    conn.prepare_cached("DELETE FROM entries WHERE id=?1 OR (path>=?2 AND path<?3)")?
        .execute(params![id, lo, hi])?;
    Ok(())
}

/// Move/rename an entry; descendants get their path prefix rewritten in one statement.
pub fn move_entry(
    conn: &Connection,
    e: &Entry,
    new_parent: i64,
    new_name: &str,
    new_path: &str,
) -> Result<()> {
    conn.prepare_cached("UPDATE entries SET parent_id=?2, name=?3, ext=?4, path=?5 WHERE id=?1")?
        .execute(params![e.id, new_parent, new_name, ext_of(new_name, e.is_dir), new_path])?;
    if e.is_dir {
        let (lo, hi) = subtree_range(&e.path);
        let new_lo = dir_prefix(new_path);
        conn.prepare_cached(
            "UPDATE entries SET path = ?3 || substr(path, ?4) WHERE path>=?1 AND path<?2",
        )?
        .execute(params![lo, hi, new_lo, lo.chars().count() as i64 + 1])?;
    }
    Ok(())
}

/// Visit every entry (used to rebuild the search index).
pub fn for_each_entry(conn: &Connection, mut f: impl FnMut(&Entry) -> Result<()>) -> Result<()> {
    let mut stmt = conn.prepare(&format!("SELECT {ENTRY_COLS} FROM entries"))?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        f(&row_to_entry(r)?)?;
    }
    Ok(())
}

/// Visit every entry of a root in path order (parents before their descendants).
pub fn for_each_root_entry(
    conn: &Connection,
    root_id: i64,
    mut f: impl FnMut(&Entry) -> Result<()>,
) -> Result<()> {
    let mut stmt =
        conn.prepare(&format!("SELECT {ENTRY_COLS} FROM entries WHERE root_id=?1 ORDER BY path"))?;
    let mut rows = stmt.query([root_id])?;
    while let Some(r) = rows.next()? {
        f(&row_to_entry(r)?)?;
    }
    Ok(())
}

/// Recursive totals below a folder: (files, folders, total file size in bytes).
pub fn subtree_stats(conn: &Connection, path: &str) -> Result<(u64, u64, i64)> {
    let (lo, hi) = subtree_range(path);
    let (n, dirs, size): (i64, i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(is_dir),0), COALESCE(SUM(size),0)
         FROM entries WHERE path>=?1 AND path<?2",
        params![lo, hi],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(((n - dirs) as u64, dirs as u64, size))
}

// ---------------- settings ----------------

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn delete_setting(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c
    }

    fn add(c: &Connection, parent: Option<i64>, name: &str, dir: bool, path: &str) -> i64 {
        insert(c, &NewEntry { root_id: 1, parent_id: parent, name, is_dir: dir, size: 0, mtime: 0, path })
            .unwrap()
    }

    #[test]
    fn rename_subtree_rewrites_paths() {
        let c = mem();
        let r = add(&c, None, "root", true, r"C:\root");
        let a = add(&c, Some(r), "a_b", true, r"C:\root\a_b");
        let f = add(&c, Some(a), "f.txt", false, r"C:\root\a_b\f.txt");
        let _sib = add(&c, Some(r), "a_bc", true, r"C:\root\a_bc");
        let e = get(&c, a).unwrap().unwrap();
        move_entry(&c, &e, r, "Renamed", r"C:\root\Renamed").unwrap();
        assert_eq!(get(&c, f).unwrap().unwrap().path, r"C:\root\Renamed\f.txt");
        // sibling with a shared name prefix must not be touched
        assert!(get_by_path(&c, r"C:\root\a_bc").unwrap().is_some());
        // case-insensitive lookup
        assert!(get_by_path(&c, r"c:\ROOT\renamed\F.TXT").unwrap().is_some());
        assert_eq!(subtree_ids(&c, a, r"C:\root\Renamed").unwrap().len(), 2);
        delete_subtree(&c, a, r"C:\root\Renamed").unwrap();
        assert!(get(&c, f).unwrap().is_none());
        assert_eq!(count_entries(&c).unwrap(), 2);
    }

    #[test]
    fn subtree_totals() {
        let c = mem();
        let r = add(&c, None, "root", true, r"C:\root");
        let a = add(&c, Some(r), "a", true, r"C:\root\a");
        insert(&c, &NewEntry { root_id: 1, parent_id: Some(a), name: "x.mp4", is_dir: false, size: 100, mtime: 0, path: r"C:\root\a\x.mp4" }).unwrap();
        insert(&c, &NewEntry { root_id: 1, parent_id: Some(r), name: "y.jpg", is_dir: false, size: 5, mtime: 0, path: r"C:\root\y.jpg" }).unwrap();
        add(&c, None, "rootx", true, r"C:\rootx");
        assert_eq!(subtree_stats(&c, r"C:\root").unwrap(), (2, 1, 105));
        assert_eq!(subtree_stats(&c, r"C:\root\a").unwrap(), (1, 0, 100));
        let mut n = 0;
        for_each_root_entry(&c, 1, |_| { n += 1; Ok(()) }).unwrap();
        assert_eq!(n, 5);
    }

    #[test]
    fn drive_root_range() {
        let (lo, hi) = subtree_range(r"D:\");
        assert_eq!(lo, r"D:\");
        assert_eq!(hi, "D:]");
    }
}

