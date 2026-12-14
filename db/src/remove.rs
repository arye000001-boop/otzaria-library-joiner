//! הסרת ספרים וקטגוריות. הכל נעשה על עותק, ורק בסוף, אחרי בדיקות, העותק המכווץ מקבל את שמו הסופי.
//! קובץ המקור לא משתנה לעולם.

use crate::{
    check_cancel, has_table, info, materialize_selection, msg, open_ro, Error, Progress,
    ProgressFn, Result, Selection, SUPPORTED_SCHEMAS,
};
use rusqlite::{Connection, InterruptHandle};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static HANDLE: Mutex<Option<InterruptHandle>> = Mutex::new(None);
/// הסרה אחת בכל רגע: הפניית קבצי העזר של SQLite נעשית במשתני סביבה, שהם גלובליים לתהליך
static REMOVE_LOCK: Mutex<()> = Mutex::new(());

/// מפסיק מיד שאילתה שרצה כרגע (לביטול באמצע מחיקה או כיווץ).
pub fn interrupt() {
    if let Some(h) = HANDLE.lock().unwrap().as_ref() {
        h.interrupt();
    }
}

#[derive(Debug, Clone)]
pub struct RemoveOpts {
    pub db: PathBuf,
    /// הקובץ שייווצר. חייב להיות שונה מהמקור
    pub out: PathBuf,
    pub selection: Selection,
    /// למחוק גם קטגוריות שהתרוקנו בעקבות ההסרה
    pub remove_empty_categories: bool,
    pub overwrite: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveReport {
    pub output: String,
    pub books_removed: i64,
    pub categories_removed: i64,
    pub size_before: u64,
    pub size_after: u64,
    /// שורות עם הפניה שבורה אחרי הפעולה (אמור להיות 0)
    pub fk_violations: i64,
}

/// מגדיר את SQLITE_TMPDIR/TMP/TEMP לתיקיית היעד, ומחזיר את הערכים המקוריים בסיום
struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl EnvGuard {
    fn set(dir: &Path) -> Self {
        let keys = ["SQLITE_TMPDIR", "TMP", "TEMP"];
        let saved = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in keys {
            std::env::set_var(k, dir);
        }
        EnvGuard(saved)
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.0.drain(..) {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}
struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct FileGuard(PathBuf, bool);
impl Drop for FileGuard {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn step(progress: &mut dyn FnMut(Progress), phase: &'static str, current: &str) {
    progress(Progress {
        phase,
        done: 0,
        total: 0,
        current: current.to_string(),
    });
}

fn copy_file(
    src: &Path,
    dst: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let total = fs::metadata(src)?.len();
    let mut r = File::open(src)?;
    let mut w = std::io::BufWriter::with_capacity(8 << 20, File::create(dst)?);
    let mut buf = vec![0u8; 8 << 20];
    let mut done = 0u64;
    loop {
        check_cancel(cancel)?;
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        done += n as u64;
        progress(Progress {
            phase: "copy",
            done,
            total,
            current: String::new(),
        });
    }
    w.flush()?;
    w.get_ref().sync_all()?;
    Ok(())
}

fn map_err(e: rusqlite::Error, cancel: &AtomicBool) -> Error {
    if cancel.load(Ordering::Relaxed) {
        Error::Cancelled
    } else {
        Error::Sql(e)
    }
}

fn tables(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    let mut v = Vec::new();
    for r in rows {
        v.push(r?);
    }
    Ok(v)
}
fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let rows = st.query_map([table], |r| r.get::<_, String>(0))?;
    let mut v = Vec::new();
    for r in rows {
        v.push(r?);
    }
    Ok(v)
}
fn fk_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT \"from\" FROM pragma_foreign_key_list(?1)")?;
    let rows = st.query_map([table], |r| r.get::<_, String>(0))?;
    let mut v = Vec::new();
    for r in rows {
        v.push(r?);
    }
    Ok(v)
}

/// מסיר ספרים וקטגוריות ויוצר מסד חדש (מכווץ) ב-`opts.out`.
pub fn remove(
    opts: &RemoveOpts,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<RemoveReport> {
    let _lock = REMOVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = info(&opts.db)?;
    match before.schema_version {
        Some(v) if SUPPORTED_SCHEMAS.contains(&v) => {}
        Some(v) => return msg(format!("גרסת הסכמה {v} עוד לא נבדקה בכלי, ולכן אפשר רק לעיין ולחלץ. הסרה זמינה לגרסאות: {SUPPORTED_SCHEMAS:?}")),
        None => return msg("לא נמצאה גרסת סכמה בקובץ, ולכן ההסרה חסומה"),
    }
    if opts.selection.categories.is_empty() && opts.selection.books.is_empty() {
        return msg("לא נבחר דבר להסרה");
    }
    let same = match (fs::canonicalize(&opts.db), fs::canonicalize(&opts.out)) {
        (Ok(a), Ok(b)) => a == b,
        _ => opts.db == opts.out,
    };
    if same {
        return msg("קובץ היעד חייב להיות שונה ממסד המקור. המקור לא משתנה לעולם");
    }
    if opts.out.exists() && !opts.overwrite {
        return msg("קובץ היעד כבר קיים");
    }
    let out_dir = opts
        .out
        .parent()
        .map(|p| p.to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&out_dir)?;
    // עותק עבודה + התוצר הסופי (במקרה הגרוע אותו גודל)
    let need = before.size.saturating_mul(2) + (256 << 20);
    if let Ok(free) = fs2::available_space(&out_dir) {
        if free < need {
            return msg(format!(
                "אין מספיק מקום פנוי בתיקיית היעד: נדרשים כ-{} ופנויים {}. ההסרה עובדת על עותק ולכן צריך מקום לשניים",
                crate::human(need),
                crate::human(free)
            ));
        }
    }

    // קבצי העזר של SQLite (מיון, מידע זמני) נכתבים לתיקיית היעד ולא לתיקיית המערכת
    let tmp_dir = out_dir.join(".otzaria-db-tmp");
    fs::create_dir_all(&tmp_dir)?;
    let _tmp_guard = TempDirGuard(tmp_dir.clone());
    let _env_guard = EnvGuard::set(&tmp_dir);

    let name = opts
        .out
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".into());
    let work = out_dir.join(format!("{name}.work"));
    let compact = out_dir.join(format!("{name}.compact"));
    let mut work_guard = FileGuard(work.clone(), false);
    let mut compact_guard = FileGuard(compact.clone(), false);
    let _ = fs::remove_file(&work);
    let _ = fs::remove_file(&compact);

    // כמה ייפגע, לפני כל שינוי
    let (books_removed, cats_in_selection) = {
        let ro = open_ro(&opts.db)?;
        materialize_selection(&ro, &opts.selection)?;
        let b: i64 = ro.query_row("SELECT COUNT(*) FROM temp.sel_book", [], |r| r.get(0))?;
        let c: i64 = ro.query_row("SELECT COUNT(*) FROM temp.sel_cat", [], |r| r.get(0))?;
        (b, c)
    };

    copy_file(&opts.db, &work, cancel, progress)?;
    check_cancel(cancel)?;

    let conn = Connection::open(&work)?;
    *HANDLE.lock().unwrap() = Some(conn.get_interrupt_handle());
    struct HandleGuard;
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            *HANDLE.lock().unwrap() = None;
        }
    }
    let _hg = HandleGuard;
    let ce = |e: rusqlite::Error| map_err(e, cancel);

    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA cache_size=-262144;").map_err(ce)?;
    materialize_selection(&conn, &opts.selection)?;
    conn.execute_batch(
        "DROP TABLE IF EXISTS temp.anc_cat; DROP TABLE IF EXISTS temp.affected;
         CREATE TEMP TABLE anc_cat(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE affected(id INTEGER PRIMARY KEY);
         WITH RECURSIVE up(id) AS (
             SELECT parentId FROM category WHERE id IN (SELECT id FROM temp.sel_cat_root) AND parentId IS NOT NULL
             UNION SELECT categoryId FROM book WHERE id IN (SELECT id FROM temp.sel_book)
             UNION SELECT c.parentId FROM category c JOIN up u ON c.id = u.id WHERE c.parentId IS NOT NULL)
         INSERT OR IGNORE INTO temp.anc_cat(id) SELECT id FROM up WHERE id IS NOT NULL AND id NOT IN (SELECT id FROM temp.sel_cat);",
    )
    .map_err(ce)?;
    let has_link = has_table(&conn, "link");
    if has_link {
        // הספרים שהיו מקושרים לספרים שיוסרו: רק להם צריך לעדכן דגלים
        conn.execute_batch(
            "INSERT OR IGNORE INTO temp.affected(id) SELECT DISTINCT targetBookId FROM link WHERE sourceBookId IN (SELECT id FROM temp.sel_book);
             INSERT OR IGNORE INTO temp.affected(id) SELECT DISTINCT sourceBookId FROM link WHERE targetBookId IN (SELECT id FROM temp.sel_book);
             DELETE FROM temp.affected WHERE id IN (SELECT id FROM temp.sel_book);",
        )
        .map_err(ce)?;
    }
    check_cancel(cancel)?;

    // --- מחיקה (המחיקה המדורגת נעשית על ידי המפתחות הזרים של הסכמה) ---
    step(progress, "delete", "מוחק ספרים וקטגוריות");
    conn.execute_batch("BEGIN").map_err(ce)?;
    let mut run = || -> Result<()> {
        conn.execute(
            "DELETE FROM category WHERE id IN (SELECT id FROM temp.sel_cat_root)",
            [],
        )
        .map_err(ce)?;
        conn.execute(
            "DELETE FROM book WHERE id IN (SELECT id FROM temp.sel_book)",
            [],
        )
        .map_err(ce)?;
        check_cancel(cancel)?;

        step(progress, "fix", "מנקה נתונים נלווים");
        // טבלאות ללא מפתח זר לספר שיש בהן bookId (למשל line_ref): המחיקה המדורגת לא מגיעה אליהן
        for t in tables(&conn)? {
            let cols = columns(&conn, &t)?;
            if cols.iter().any(|c| c == "bookId")
                && !fk_columns(&conn, &t)?.iter().any(|c| c == "bookId")
            {
                conn.execute(
                    &format!("DELETE FROM \"{t}\" WHERE bookId IN (SELECT id FROM temp.sel_book)"),
                    [],
                )
                .map_err(ce)?;
            }
        }
        if has_table(&conn, "alt_toc_entry_number") && has_table(&conn, "alt_toc_entry") {
            conn.execute("DELETE FROM alt_toc_entry_number WHERE altTocEntryId NOT IN (SELECT id FROM alt_toc_entry)", []).map_err(ce)?;
        }
        if has_table(&conn, "tocText") && has_table(&conn, "tocEntry") {
            let alt = if has_table(&conn, "alt_toc_entry") {
                " AND NOT EXISTS (SELECT 1 FROM alt_toc_entry a WHERE a.textId = tocText.id)"
            } else {
                ""
            };
            conn.execute(&format!("DELETE FROM tocText WHERE NOT EXISTS (SELECT 1 FROM tocEntry e WHERE e.textId = tocText.id){alt}"), []).map_err(ce)?;
        }
        check_cancel(cancel)?;

        // דגלי קישורים של הספרים שנשארו: מנקים רק דגל שאין לו יותר שום קישור שתומך בו
        if has_link && has_table(&conn, "book_has_links") {
            conn.execute_batch(
                "UPDATE book_has_links SET hasSourceLinks = EXISTS(SELECT 1 FROM link WHERE sourceBookId = book_has_links.bookId),
                                         hasTargetLinks = EXISTS(SELECT 1 FROM link WHERE targetBookId = book_has_links.bookId)
                 WHERE bookId IN (SELECT id FROM temp.affected);",
            )
            .map_err(ce)?;
        }
        if has_link && has_table(&conn, "connection_type") {
            for (ty, col) in [
                ("TARGUM", "hasTargumConnection"),
                ("REFERENCE", "hasReferenceConnection"),
                ("COMMENTARY", "hasCommentaryConnection"),
                ("OTHER", "hasOtherConnection"),
            ] {
                conn.execute(
                    &format!(
                        "UPDATE book SET {col} = 0 WHERE id IN (SELECT id FROM temp.affected) AND {col} = 1 AND NOT EXISTS (
                            SELECT 1 FROM link l JOIN connection_type ct ON ct.id = l.connectionTypeId
                            WHERE ct.name = '{ty}' AND (l.sourceBookId = book.id OR l.targetBookId = book.id))"
                    ),
                    [],
                )
                .map_err(ce)?;
            }
            conn.execute(
                "UPDATE book SET hasSourceConnection = 0 WHERE id IN (SELECT id FROM temp.affected) AND hasSourceConnection = 1 AND NOT EXISTS (
                    SELECT 1 FROM link l JOIN connection_type ct ON ct.id = l.connectionTypeId
                    WHERE l.targetBookId = book.id AND l.sourceBookId != l.targetBookId
                      AND ct.name IN ('COMMENTARY','SUPER_COMMENTARY','TARGUM','MIDRASH','PARSHANUT','DIBUR_HAMATCHIL','EIN_MISHPAT','ELUCIDATION','FOOTNOTES'))",
                [],
            )
            .map_err(ce)?;
        }
        // קטגוריות שהתרוקנו בעקבות ההסרה (רק אלו שהיו מעל מה שהוסר)
        if opts.remove_empty_categories {
            for _ in 0..64 {
                let n = conn
                    .execute(
                        "DELETE FROM category WHERE id IN (SELECT id FROM temp.anc_cat)
                         AND NOT EXISTS (SELECT 1 FROM book b WHERE b.categoryId = category.id)
                         AND NOT EXISTS (SELECT 1 FROM category c WHERE c.parentId = category.id)",
                        [],
                    )
                    .map_err(ce)?;
                if n == 0 {
                    break;
                }
            }
        }
        Ok(())
    };
    run()?;
    conn.execute_batch("COMMIT").map_err(ce)?;
    check_cancel(cancel)?;

    // --- בדיקות ---
    step(progress, "check", "בודק תקינות");
    let quick: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(ce)?;
    if quick != "ok" {
        return msg(format!(
            "בדיקת התקינות נכשלה: {quick}. הקובץ המקורי לא נפגע"
        ));
    }
    let fk_violations: i64 = {
        let mut st = conn.prepare("PRAGMA foreign_key_check").map_err(ce)?;
        let mut rows = st.query([]).map_err(ce)?;
        let mut n = 0i64;
        while rows.next().map_err(ce)?.is_some() {
            n += 1;
            if n >= 100_000 {
                break;
            }
        }
        n
    };
    check_cancel(cancel)?;
    let cats_after: i64 = conn
        .query_row("SELECT COUNT(*) FROM category", [], |r| r.get(0))
        .map_err(ce)?;
    conn.execute_batch("DROP TABLE IF EXISTS temp.anc_cat; DROP TABLE IF EXISTS temp.affected; DROP TABLE IF EXISTS temp.sel_cat_root; DROP TABLE IF EXISTS temp.sel_cat; DROP TABLE IF EXISTS temp.sel_book; DROP TABLE IF EXISTS temp.sel_book_explicit;").map_err(ce)?;

    // --- כיווץ לקובץ חדש ---
    step(progress, "compact", "מכווץ את הקובץ");
    conn.execute("VACUUM INTO ?1", [compact.to_string_lossy().to_string()])
        .map_err(ce)?;
    drop(conn);
    check_cancel(cancel)?;
    if opts.out.exists() {
        fs::remove_file(&opts.out)?;
    }
    fs::rename(&compact, &opts.out)?;
    compact_guard.1 = true;
    let _ = fs::remove_file(&work);
    work_guard.1 = true;
    let size_after = fs::metadata(&opts.out)?.len();
    let _ = cats_in_selection;
    Ok(RemoveReport {
        output: opts.out.to_string_lossy().to_string(),
        books_removed,
        categories_removed: before.categories - cats_after,
        size_before: before.size,
        size_after,
        fk_violations,
    })
}
