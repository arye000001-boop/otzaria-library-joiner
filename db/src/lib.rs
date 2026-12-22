//! ניהול מסד הנתונים של ספריית אוצריא (SeforimLibrary): עיון, חילוץ ספרים והסרת ספרים וקטגוריות.
//!
//! הסכמה נקראת מתוך הקובץ עצמו. שינוי נעשה אך ורק מול גרסאות סכמה ש"נבדקו" (`SUPPORTED_SCHEMAS`),
//! וכל שינוי נכתב לעותק, אף פעם לא לקובץ המקור.

mod add;
mod decode;
mod export;
mod remove;

pub use add::{add, categories, preview, AddOpts, AddReport, BookPreview, CategoryItem, NewBook};
pub use export::{export, ExportFormat, ExportOpts, ExportReport};
pub use remove::{interrupt, remove, RemoveOpts, RemoveReport};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// גרסאות הסכמה שהכלי נבדק מולן ומורשה לשנות. כל השאר: קריאה וחילוץ בלבד.
pub const SUPPORTED_SCHEMAS: &[i64] = &[7];

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Cancelled,
    Msg(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Sql(e) => write!(f, "שגיאת מסד נתונים: {e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Cancelled => write!(f, "בוטל"),
            Error::Msg(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sql(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn msg<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Msg(s.into()))
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub phase: &'static str,
    pub done: u64,
    pub total: u64,
    pub current: String,
}
pub type ProgressFn<'a> = &'a mut dyn FnMut(Progress);

pub(crate) fn check_cancel(c: &AtomicBool) -> Result<()> {
    if c.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// כתובת URI בטוחה לקובץ (תווים לא לועזיים, רווחים, אות כונן ב-Windows).
fn file_uri(path: &Path, query: &str) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let mut enc = String::new();
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    if enc.starts_with('/') {
        format!("file://{enc}?{query}")
    } else {
        format!("file:///{enc}?{query}")
    }
}

/// פתיחה לקריאה בלבד ובלי שום כתיבה לצד הקובץ (immutable: אין קובצי -wal/-shm/-journal).
pub fn open_ro(path: &Path) -> Result<Connection> {
    if !path.is_file() {
        return msg("הקובץ לא נמצא");
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(file_uri(path, "immutable=1"), flags)?;
    conn.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA cache_size=-65536;")?;
    Ok(conn)
}

pub(crate) fn human(n: u64) -> String {
    let u = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < u.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", u[i])
    }
}

pub(crate) fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbInfo {
    pub path: String,
    pub size: u64,
    pub schema_version: Option<i64>,
    /// true אם מותר לשנות (הסרה). אחרת: עיון וחילוץ בלבד
    pub can_modify: bool,
    pub compressed: bool,
    pub books: i64,
    pub categories: i64,
    pub lines: i64,
}

pub fn info(path: &Path) -> Result<DbInfo> {
    let conn = open_ro(path)?;
    for t in ["book", "category", "line"] {
        if !has_table(&conn, t) {
            return msg("זה לא מסד הנתונים של ספריית אוצריא (חסרות הטבלאות הצפויות)");
        }
    }
    let schema_version = if has_table(&conn, "schema_meta") {
        conn.query_row(
            "SELECT value FROM schema_meta WHERE key='db_schema_version'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
    } else {
        None
    };
    let books: i64 = conn.query_row("SELECT COUNT(*) FROM book", [], |r| r.get(0))?;
    let categories: i64 = conn.query_row("SELECT COUNT(*) FROM category", [], |r| r.get(0))?;
    let lines: i64 = conn.query_row("SELECT COALESCE(SUM(totalLines),0) FROM book", [], |r| {
        r.get(0)
    })?;
    Ok(DbInfo {
        path: path.to_string_lossy().to_string(),
        size: std::fs::metadata(path)?.len(),
        schema_version,
        can_modify: schema_version
            .map(|v| SUPPORTED_SCHEMAS.contains(&v))
            .unwrap_or(false),
        compressed: has_table(&conn, "zstd_dict"),
        books,
        categories,
        lines,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatNode {
    pub id: i64,
    pub title: String,
    /// מספר הספרים בכל עץ המשנה
    pub books: i64,
    pub has_children: bool,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookNode {
    pub id: i64,
    pub title: String,
    pub lines: i64,
}
#[derive(Debug, Clone, Serialize)]
pub struct Level {
    pub categories: Vec<CatNode>,
    pub books: Vec<BookNode>,
}

/// רמה אחת בעץ: הקטגוריות והספרים שישירות תחת `parent` (None = שורש).
pub fn tree(path: &Path, parent: Option<i64>) -> Result<Level> {
    let conn = open_ro(path)?;
    let mut counts: HashMap<i64, i64> = HashMap::new();
    {
        let mut st = conn.prepare(
            "WITH RECURSIVE sub(root, id) AS (
                SELECT id, id FROM category WHERE parentId IS ?1
                UNION ALL
                SELECT s.root, c.id FROM category c JOIN sub s ON c.parentId = s.id)
             SELECT s.root, COUNT(b.id) FROM sub s LEFT JOIN book b ON b.categoryId = s.id GROUP BY s.root",
        )?;
        let rows = st.query_map([parent], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        for r in rows {
            let (k, v) = r?;
            counts.insert(k, v);
        }
    }
    let mut categories = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT c.id, c.title, EXISTS(SELECT 1 FROM category x WHERE x.parentId = c.id) OR EXISTS(SELECT 1 FROM book b WHERE b.categoryId = c.id)
             FROM category c WHERE c.parentId IS ?1 ORDER BY c.orderIndex, c.title",
        )?;
        let rows = st.query_map([parent], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        for r in rows {
            let (id, title, has_children) = r?;
            categories.push(CatNode {
                id,
                title,
                books: counts.get(&id).copied().unwrap_or(0),
                has_children,
            });
        }
    }
    let mut books = Vec::new();
    if let Some(p) = parent {
        let mut st = conn.prepare("SELECT id, title, totalLines FROM book WHERE categoryId = ?1 ORDER BY orderIndex, title")?;
        let rows = st.query_map([p], |r| {
            Ok(BookNode {
                id: r.get(0)?,
                title: r.get(1)?,
                lines: r.get(2)?,
            })
        })?;
        for r in rows {
            books.push(r?);
        }
    }
    Ok(Level { categories, books })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookHit {
    pub id: i64,
    pub title: String,
    pub lines: i64,
    /// מסלול הקטגוריות, מהשורש אל הספר
    pub path: String,
    /// מזהי הקטגוריות לאורך המסלול, מהשורש אל הספר
    pub cat_ids: Vec<i64>,
}

pub(crate) fn category_map(conn: &Connection) -> Result<HashMap<i64, (Option<i64>, String)>> {
    let mut m = HashMap::new();
    let mut st = conn.prepare("SELECT id, parentId, title FROM category")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for r in rows {
        let (id, p, t) = r?;
        m.insert(id, (p, t));
    }
    Ok(m)
}
pub(crate) fn category_chain(map: &HashMap<i64, (Option<i64>, String)>, mut id: i64) -> Vec<i64> {
    let mut out = vec![id];
    let mut guard = 0;
    while let Some((Some(p), _)) = map.get(&id) {
        out.push(*p);
        id = *p;
        guard += 1;
        if guard > 64 {
            break;
        }
    }
    out.reverse();
    out
}
pub(crate) fn category_path(map: &HashMap<i64, (Option<i64>, String)>, mut id: i64) -> Vec<String> {
    let mut out = Vec::new();
    let mut guard = 0;
    while let Some((p, t)) = map.get(&id) {
        out.push(t.clone());
        guard += 1;
        match p {
            Some(pp) if guard < 64 => id = *pp,
            _ => break,
        }
    }
    out.reverse();
    out
}

/// חיפוש ספרים לפי חלק משם (מוגבל ל-`limit` תוצאות).
pub fn search(path: &Path, query: &str, limit: usize) -> Result<Vec<BookHit>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let conn = open_ro(path)?;
    let cats = category_map(&conn)?;
    let like = format!(
        "%{}%",
        q.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut st = conn.prepare("SELECT id, title, totalLines, categoryId FROM book WHERE title LIKE ?1 ESCAPE '\\' ORDER BY title LIMIT ?2")?;
    let rows = st.query_map(rusqlite::params![like, limit as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, title, lines, cat) = r?;
        out.push(BookHit {
            id,
            title,
            lines,
            path: category_path(&cats, cat).join(" ‹ "),
            cat_ids: category_chain(&cats, cat),
        });
    }
    Ok(out)
}

/// מה נבחר: קטגוריות (על כל מה שתחתן) וספרים בודדים.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Selection {
    pub categories: Vec<i64>,
    pub books: Vec<i64>,
}

/// יוצר בחיבור הטבלאות הזמניות `sel_cat_root`, `sel_cat` (כל הקטגוריות בעצים הנבחרים) ו-`sel_book` (כל הספרים שייפגעו).
pub(crate) fn materialize_selection(conn: &Connection, sel: &Selection) -> Result<()> {
    conn.execute_batch(
        "DROP TABLE IF EXISTS temp.sel_cat_root; DROP TABLE IF EXISTS temp.sel_cat; DROP TABLE IF EXISTS temp.sel_book; DROP TABLE IF EXISTS temp.sel_book_explicit;
         CREATE TEMP TABLE sel_cat_root(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE sel_cat(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE sel_book_explicit(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE sel_book(id INTEGER PRIMARY KEY);",
    )?;
    {
        let mut st = conn.prepare(
            "INSERT OR IGNORE INTO temp.sel_cat_root(id) SELECT id FROM category WHERE id = ?1",
        )?;
        for c in &sel.categories {
            st.execute([c])?;
        }
        let mut st = conn.prepare(
            "INSERT OR IGNORE INTO temp.sel_book_explicit(id) SELECT id FROM book WHERE id = ?1",
        )?;
        for b in &sel.books {
            st.execute([b])?;
        }
    }
    conn.execute_batch(
        "WITH RECURSIVE sub(id) AS (
            SELECT id FROM temp.sel_cat_root
            UNION SELECT c.id FROM category c JOIN sub s ON c.parentId = s.id)
         INSERT OR IGNORE INTO temp.sel_cat(id) SELECT id FROM sub;
         INSERT OR IGNORE INTO temp.sel_book(id) SELECT id FROM book WHERE categoryId IN (SELECT id FROM temp.sel_cat);
         INSERT OR IGNORE INTO temp.sel_book(id) SELECT id FROM temp.sel_book_explicit;",
    )?;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub books: i64,
    pub categories: i64,
    pub lines: i64,
    pub links: i64,
}

/// סיכום הבחירה: כמה ספרים, קטגוריות, שורות וקישורים ייפגעו.
pub fn summary(path: &Path, sel: &Selection) -> Result<Summary> {
    let conn = open_ro(path)?;
    materialize_selection(&conn, sel)?;
    let books: i64 = conn.query_row("SELECT COUNT(*) FROM temp.sel_book", [], |r| r.get(0))?;
    let categories: i64 = conn.query_row("SELECT COUNT(*) FROM temp.sel_cat", [], |r| r.get(0))?;
    let lines: i64 = conn.query_row(
        "SELECT COALESCE(SUM(totalLines),0) FROM book WHERE id IN (SELECT id FROM temp.sel_book)",
        [],
        |r| r.get(0),
    )?;
    let links: i64 = if has_table(&conn, "link") {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM link WHERE sourceBookId IN (SELECT id FROM temp.sel_book)) +
                    (SELECT COUNT(*) FROM link WHERE targetBookId IN (SELECT id FROM temp.sel_book) AND sourceBookId NOT IN (SELECT id FROM temp.sel_book))",
            [],
            |r| r.get(0),
        )?
    } else {
        0
    };
    Ok(Summary {
        books,
        categories,
        lines,
        links,
    })
}
