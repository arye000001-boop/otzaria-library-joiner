//! הוספת ספרים מקובצי טקסט בפורמט של ספריית אוצריא (otzaria-library).
//!
//! הפורמט: UTF-8, כל שורה היא פסקה (HTML), ושורה שמתחילה ב-`<h1>`..`<h6>` היא כותרת שנכנסת לתוכן העניינים.
//! הלוגיקה משוכפלת מהמחולל של SeforimLibrary (`Generator.processLinesWithTocEntries`) ומהאפליקציה של אוצריא:
//! שורות דחוסות באותו מילון (zstd רמה 19), `heRef` ל"שם N", ישויות תוכן עניינים עם parent/isLastChild/hasChildren, ו-`line_toc`.
//! הכתיבה נעשית לעותק של המסד, ורק אחרי בדיקות העותק מקבל את שמו הסופי. מסד המקור לא משתנה.

use crate::remove::{copy_file, HANDLE};
use crate::{
    check_cancel, has_table, info, msg, Error, Progress, ProgressFn, Result, SUPPORTED_SCHEMAS,
};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const SOURCE_NAME: &str = "קבצים מקומיים";

#[derive(Debug, Clone)]
pub struct NewBook {
    pub file: PathBuf,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct AddOpts {
    pub db: PathBuf,
    pub out: PathBuf,
    pub category_id: i64,
    pub books: Vec<NewBook>,
    pub overwrite: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddReport {
    pub output: String,
    pub books_added: i64,
    pub lines_added: i64,
    pub size_before: u64,
    pub size_after: u64,
    pub fk_violations: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookPreview {
    pub title: String,
    pub lines: usize,
    pub headings: usize,
    pub has_nekudot: bool,
    pub has_teamim: bool,
}

struct ParsedLine {
    index: usize,
    content: String,
    level: u8,
    toc_text: String,
}
struct Parsed {
    lines: Vec<ParsedLine>,
    total_lines: usize,
    has_nekudot: bool,
    has_teamim: bool,
}

fn header_level(line: &str) -> u8 {
    let b = line.as_bytes();
    if b.len() >= 3 && b[0] == b'<' && (b[1] | 0x20) == b'h' && (b'1'..=b'6').contains(&b[2]) {
        b[2] - b'0'
    } else {
        0
    }
}

fn is_nikud(c: char) -> bool {
    matches!(c as u32, 0x05B0..=0x05BD | 0x05C1 | 0x05C2 | 0x05C7)
}
fn is_teamim(c: char) -> bool {
    matches!(c as u32, 0x0591..=0x05AF)
}

/// כמו `countVisibleChars` של המחולל: תגיות לא נספרות, וכל ישות (`&...;`) נספרת כתו אחד. נספר ביחידות UTF-16.
fn count_visible_chars(html: &str) -> i64 {
    let u: Vec<u16> = html.encode_utf16().collect();
    let (mut count, mut in_tag, mut i) = (0i64, false, 0usize);
    while i < u.len() {
        let c = u[i];
        if in_tag {
            if c == b'>' as u16 {
                in_tag = false;
            }
        } else if c == b'<' as u16 {
            in_tag = true;
        } else if c == b'&' as u16 {
            let end = u.len().min(i + 10);
            let mut j = i + 1;
            let mut terminated = false;
            while j < end {
                if u[j] == b';' as u16 {
                    terminated = true;
                    break;
                }
                j += 1;
            }
            count += 1;
            if terminated {
                i = j;
            }
        } else {
            count += 1;
        }
        i += 1;
    }
    count
}

/// כמו `cleanHtml` של המחולל: ניקוי תגיות (Jsoup Safelist.none), כיווץ רווחים, מקף עליון לרווח והסרת ניקוד וטעמים.
fn clean_heading(html: &str) -> String {
    // 1. הסרת תגיות ופענוח ישויות לטקסט
    let mut text = String::new();
    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                for t in chars.by_ref() {
                    if t == '>' {
                        break;
                    }
                }
            }
            '&' => {
                let mut ent = String::new();
                let mut closed = false;
                while let Some(&n) = chars.peek() {
                    if n == ';' {
                        chars.next();
                        closed = true;
                        break;
                    }
                    if ent.len() > 8 || !(n.is_ascii_alphanumeric() || n == '#') {
                        break;
                    }
                    ent.push(n);
                    chars.next();
                }
                let rep = if closed {
                    match ent.as_str() {
                        "nbsp" => Some('\u{a0}'),
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        e if e.starts_with("#x") || e.starts_with("#X") => {
                            u32::from_str_radix(&e[2..], 16)
                                .ok()
                                .and_then(char::from_u32)
                        }
                        e if e.starts_with('#') => {
                            e[1..].parse::<u32>().ok().and_then(char::from_u32)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                match rep {
                    Some(r) => text.push(r),
                    None => {
                        text.push('&');
                        text.push_str(&ent);
                        if closed {
                            text.push(';');
                        }
                    }
                }
            }
            c => text.push(c),
        }
    }
    // 2. כפי ש-Jsoup מוציא טקסט: & < > ורווח קשיח כישויות
    let escaped: String = text
        .chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '\u{a0}' => "&nbsp;".to_string(),
            c => c.to_string(),
        })
        .collect();
    // 3. trim + כיווץ רווחים (\s של Kotlin: רווח, טאב, שורה חדשה, VT, FF, CR)
    let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r');
    let mut out = String::new();
    let mut prev_ws = false;
    for c in escaped.trim_matches(ws).chars() {
        if ws(c) {
            if !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(c);
            prev_ws = false;
        }
    }
    // 4. מקף עליון לרווח, והסרת ניקוד וטעמים
    out.chars()
        .map(|c| if c == '\u{05BE}' { ' ' } else { c })
        .filter(|c| !is_nikud(*c) && !is_teamim(*c))
        .collect()
}

fn parse_file(path: &Path) -> Result<Parsed> {
    let bytes = fs::read(path)?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Msg(format!("הקובץ {} אינו בקידוד UTF-8", path.display())))?;
    // כמו readLine: \r\n, \n ו-\r הם סוף שורה, ושורה אחרונה בלי סוף שורה נספרת
    let mut raw: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let b = text.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\n' || b[i] == b'\r' {
            raw.push(&text[start..i]);
            if b[i] == b'\r' && i + 1 < b.len() && b[i + 1] == b'\n' {
                i += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < b.len() {
        raw.push(&text[start..]);
    }
    let mut lines = Vec::with_capacity(raw.len());
    let (mut nek, mut tea) = (false, false);
    for (index, line) in raw.iter().enumerate() {
        if !nek || !tea {
            for c in line.chars() {
                nek |= is_nikud(c);
                tea |= is_teamim(c);
            }
        }
        let level = header_level(line);
        let mut toc_text = String::new();
        if level > 0 {
            toc_text = clean_heading(line);
            if toc_text.trim().is_empty() {
                continue; // כותרת ריקה לא נכנסת, בדיוק כמו במחולל
            }
        }
        lines.push(ParsedLine {
            index,
            content: (*line).to_string(),
            level,
            toc_text,
        });
    }
    Ok(Parsed {
        lines,
        total_lines: raw.len(),
        has_nekudot: nek,
        has_teamim: tea,
    })
}

/// ניתוח מקדים של קובץ לתצוגה בממשק (בלי לגעת במסד).
pub fn preview(path: &Path) -> Result<BookPreview> {
    let p = parse_file(path)?;
    let title = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(BookPreview {
        title,
        lines: p.total_lines,
        headings: p.lines.iter().filter(|l| l.level > 0).count(),
        has_nekudot: p.has_nekudot,
        has_teamim: p.has_teamim,
    })
}

/// כל הקטגוריות עם מסלול מלא, לבחירת יעד ההוספה.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryItem {
    pub id: i64,
    pub path: String,
}
pub fn categories(path: &Path) -> Result<Vec<CategoryItem>> {
    let conn = crate::open_ro(path)?;
    let map = crate::category_map(&conn)?;
    let mut v: Vec<CategoryItem> = map
        .keys()
        .map(|id| CategoryItem {
            id: *id,
            path: crate::category_path(&map, *id).join(" ‹ "),
        })
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(v)
}

struct Compress {
    comp: Option<zstd::bulk::Compressor<'static>>,
}
impl Compress {
    /// בוחר את המילון שבו דחוסות השורות הקיימות, ומכין דוחס ברמה 19 בלי checksum (כמו במחולל)
    fn new(conn: &Connection) -> Result<Self> {
        if !has_table(conn, "zstd_dict") {
            return Ok(Compress { comp: None });
        }
        let used: Option<u32> = conn
            .query_row(
                "SELECT content FROM line WHERE typeof(content)='blob' LIMIT 1",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .ok()
            .and_then(|b| zstd::zstd_safe::get_dict_id_from_frame(&b).map(|n| n.get()));
        let mut chosen: Option<Vec<u8>> = None;
        let mut st = conn.prepare("SELECT dict FROM zstd_dict ORDER BY id")?;
        let rows = st.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        for r in rows {
            let d = r?;
            let id = zstd::zstd_safe::get_dict_id_from_dict(&d).map(|n| n.get());
            if chosen.is_none() || (used.is_some() && id == used) {
                chosen = Some(d);
                if used.is_some() && id == used {
                    break;
                }
            }
        }
        let Some(dict) = chosen else {
            return Ok(Compress { comp: None });
        };
        let mut c = zstd::bulk::Compressor::with_dictionary(19, &dict)?;
        c.include_checksum(false)?;
        c.include_contentsize(true)?;
        Ok(Compress { comp: Some(c) })
    }
    fn pack(&mut self, s: &str) -> Result<rusqlite::types::Value> {
        use rusqlite::types::Value;
        match &mut self.comp {
            Some(c) => {
                Ok(Value::Blob(c.compress(s.as_bytes()).map_err(|e| {
                    Error::Msg(format!("דחיסת שורה נכשלה: {e}"))
                })?))
            }
            None => Ok(Value::Text(s.to_string())),
        }
    }
}

fn next_id(conn: &Connection, table: &str) -> Result<i64> {
    Ok(conn.query_row(
        &format!("SELECT COALESCE(MAX(id),0)+1 FROM {table}"),
        [],
        |r| r.get(0),
    )?)
}

pub fn add(opts: &AddOpts, cancel: &AtomicBool, progress: ProgressFn) -> Result<AddReport> {
    let before = info(&opts.db)?;
    match before.schema_version {
        Some(v) if SUPPORTED_SCHEMAS.contains(&v) => {}
        Some(v) => {
            return msg(format!(
                "גרסת הסכמה {v} עוד לא נבדקה בכלי, ולכן הוספת ספרים חסומה"
            ))
        }
        None => return msg("לא נמצאה גרסת סכמה בקובץ, ולכן ההוספה חסומה"),
    }
    if opts.books.is_empty() {
        return msg("לא נבחרו ספרים להוספה");
    }
    let mut seen = HashSet::new();
    for b in &opts.books {
        let t = b.title.trim();
        if t.is_empty() {
            return msg("לכל ספר חייב להיות שם");
        }
        if !seen.insert(t.to_string()) {
            return msg(format!("השם \"{t}\" מופיע יותר מפעם אחת ברשימה"));
        }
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
    // ניתוח כל הקבצים לפני שנוגעים בדבר
    let mut parsed = Vec::new();
    for b in &opts.books {
        parsed.push(parse_file(&b.file)?);
    }
    let total_lines: u64 = parsed.iter().map(|p| p.lines.len() as u64).sum();

    let out_dir = opts
        .out
        .parent()
        .map(|p| p.to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&out_dir)?;
    if let Ok(free) = fs2::available_space(&out_dir) {
        let need = before.size + (256 << 20);
        if free < need {
            return msg(format!(
                "אין מספיק מקום פנוי בתיקיית היעד: נדרשים כ-{} ופנויים {}",
                crate::human(need),
                crate::human(free)
            ));
        }
    }
    let name = opts
        .out
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".into());
    let work = out_dir.join(format!("{name}.work"));
    let _ = fs::remove_file(&work);
    struct Guard(PathBuf, bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.1 {
                let _ = fs::remove_file(&self.0);
            }
        }
    }
    let mut guard = Guard(work.clone(), false);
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
    let ce = |e: rusqlite::Error| {
        if cancel.load(Ordering::Relaxed) {
            Error::Cancelled
        } else {
            Error::Sql(e)
        }
    };
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA cache_size=-262144;").map_err(ce)?;
    let cat_ok: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM category WHERE id=?1)",
            [opts.category_id],
            |r| r.get(0),
        )
        .map_err(ce)?;
    if !cat_ok {
        return msg("קטגוריית היעד לא נמצאה במסד");
    }
    for b in &opts.books {
        let dup: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM book WHERE categoryId=?1 AND title=?2)",
                params![opts.category_id, b.title.trim()],
                |r| r.get(0),
            )
            .map_err(ce)?;
        if dup {
            return msg(format!(
                "כבר קיים ספר בשם \"{}\" בקטגוריה הזו",
                b.title.trim()
            ));
        }
    }
    let mut packer = Compress::new(&conn)?;
    conn.execute_batch("BEGIN").map_err(ce)?;
    conn.execute("INSERT OR IGNORE INTO source(id, name) VALUES ((SELECT COALESCE(MAX(id),0)+1 FROM source), ?1)", [SOURCE_NAME]).map_err(ce)?;
    let source_id: i64 = conn
        .query_row("SELECT id FROM source WHERE name=?1", [SOURCE_NAME], |r| {
            r.get(0)
        })
        .map_err(ce)?;
    let first_book = next_id(&conn, "book")?;
    let mut next_line = next_id(&conn, "line")?;
    let mut next_toc = next_id(&conn, "tocEntry")?;
    let mut next_text = next_id(&conn, "tocText")?;
    let mut order: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(orderIndex),0) FROM book WHERE categoryId=?1",
            [opts.category_id],
            |r| r.get(0),
        )
        .map_err(ce)?;
    let mut done: u64 = 0;
    let mut books_added = 0i64;
    let mut lines_added = 0i64;

    for (k, (nb, p)) in opts.books.iter().zip(&parsed).enumerate() {
        check_cancel(cancel)?;
        let title = nb.title.trim().to_string();
        order += 1;
        let book_id = first_book + k as i64;
        conn.execute(
            "INSERT INTO book(id, categoryId, sourceId, title, orderIndex, totalLines, hasTeamim, hasNekudot, contentHash) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)",
            params![book_id, opts.category_id, source_id, title, order, p.total_lines as i64, p.has_teamim as i64, p.has_nekudot as i64],
        )
        .map_err(ce)?;
        let mut texts: HashMap<String, i64> = HashMap::new();
        let mut stack: HashMap<u8, i64> = HashMap::new();
        let mut toc_line: Vec<(i64, i64)> = Vec::new(); // (tocEntryId, lineId)
        let mut parents: HashSet<i64> = HashSet::new();
        let mut last_child: HashMap<Option<i64>, i64> = HashMap::new();
        let mut owner: Option<i64> = None;
        for l in &p.lines {
            let line_id = next_line;
            next_line += 1;
            let (heref, toc_id) = if l.level > 0 {
                stack.retain(|k, _| *k < l.level);
                let parent = (1..l.level).rev().find_map(|k| stack.get(&k).copied());
                let text_id = match texts.get(&l.toc_text) {
                    Some(id) => *id,
                    None => {
                        let found: Option<i64> = conn
                            .query_row("SELECT id FROM tocText WHERE text=?1", [&l.toc_text], |r| {
                                r.get(0)
                            })
                            .ok();
                        let id = match found {
                            Some(id) => id,
                            None => {
                                let id = next_text;
                                next_text += 1;
                                conn.execute(
                                    "INSERT INTO tocText(id, text) VALUES (?1, ?2)",
                                    params![id, l.toc_text],
                                )
                                .map_err(ce)?;
                                id
                            }
                        };
                        texts.insert(l.toc_text.clone(), id);
                        id
                    }
                };
                let toc_id = next_toc;
                next_toc += 1;
                conn.execute(
                    "INSERT INTO tocEntry(id, bookId, parentId, textId, level, lineId, isLastChild, hasChildren) VALUES (?1,?2,?3,?4,?5,NULL,0,0)",
                    params![toc_id, book_id, parent, text_id, l.level as i64],
                )
                .map_err(ce)?;
                stack.insert(l.level, toc_id);
                last_child.insert(parent, toc_id);
                if let Some(pp) = parent {
                    parents.insert(pp);
                }
                owner = Some(toc_id);
                toc_line.push((toc_id, line_id));
                (None, Some(toc_id))
            } else {
                (Some(format!("{} {}", title, l.index + 1)), None)
            };
            let content = packer.pack(&l.content)?;
            conn.execute(
                "INSERT INTO line(id, bookId, lineIndex, content, heRef, tocEntryId, charCount) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![line_id, book_id, l.index as i64, content, heref, toc_id, count_visible_chars(&l.content)],
            )
            .map_err(ce)?;
            if let Some(o) = owner {
                conn.execute(
                    "INSERT INTO line_toc(lineId, tocEntryId) VALUES (?1, ?2)",
                    params![line_id, o],
                )
                .map_err(ce)?;
            }
            lines_added += 1;
            done += 1;
            if done.is_multiple_of(400) {
                check_cancel(cancel)?;
                progress(Progress {
                    phase: "add",
                    done,
                    total: total_lines,
                    current: title.clone(),
                });
            }
        }
        for (toc_id, line_id) in &toc_line {
            conn.execute(
                "UPDATE tocEntry SET lineId=?2 WHERE id=?1",
                params![toc_id, line_id],
            )
            .map_err(ce)?;
        }
        for p_id in &parents {
            conn.execute("UPDATE tocEntry SET hasChildren=1 WHERE id=?1", [p_id])
                .map_err(ce)?;
        }
        for c_id in last_child.values() {
            conn.execute("UPDATE tocEntry SET isLastChild=1 WHERE id=?1", [c_id])
                .map_err(ce)?;
        }
        if has_table(&conn, "book_has_links") {
            conn.execute("INSERT OR IGNORE INTO book_has_links(bookId, hasSourceLinks, hasTargetLinks) VALUES (?1,0,0)", [book_id]).map_err(ce)?;
        }
        books_added += 1;
        progress(Progress {
            phase: "add",
            done,
            total: total_lines,
            current: title,
        });
    }
    conn.execute_batch("COMMIT").map_err(ce)?;
    check_cancel(cancel)?;

    progress(Progress {
        phase: "check",
        done: 0,
        total: 0,
        current: "בודק תקינות".into(),
    });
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
    drop(conn);
    check_cancel(cancel)?;
    if opts.out.exists() {
        fs::remove_file(&opts.out)?;
    }
    fs::rename(&work, &opts.out)?;
    guard.1 = true;
    Ok(AddReport {
        output: opts.out.to_string_lossy().to_string(),
        books_added,
        lines_added,
        size_before: before.size,
        size_after: fs::metadata(&opts.out)?.len(),
        fk_violations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_cleaning_matches_generator_rules() {
        assert_eq!(clean_heading("<h2>פֶּרֶק  א׳ &amp; ב</h2>"), "פרק א׳ &amp; ב");
        assert_eq!(clean_heading("<h1>א־ב</h1>"), "א ב");
        assert_eq!(clean_heading("  <h3> </h3> ").trim(), "");
        assert_eq!(clean_heading("<h2>x&nbsp;y</h2>"), "x&nbsp;y");
    }
    #[test]
    fn visible_chars_and_levels() {
        assert_eq!(count_visible_chars("<b>אב</b>&amp;ג"), 4);
        assert_eq!(header_level("<H3 class=x>"), 3);
        assert_eq!(header_level("<hr>"), 0);
        assert_eq!(header_level("<h7>"), 0);
    }
}
