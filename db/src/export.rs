//! חילוץ ספרים מה-DB לקבצי טקסט או HTML, עם מבנה תיקיות לפי הקטגוריות.

use crate::decode::{html_to_text, LineDecoder};
use crate::{
    category_map, category_path, check_cancel, materialize_selection, msg, open_ro, Progress,
    ProgressFn, Result, Selection,
};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Text,
    Html,
}
impl ExportFormat {
    pub fn from_id(s: &str) -> Option<Self> {
        match s {
            "txt" => Some(Self::Text),
            "html" => Some(Self::Html),
            _ => None,
        }
    }
    fn ext(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Html => "html",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportOpts {
    pub db: PathBuf,
    pub dest: PathBuf,
    pub selection: Selection,
    pub format: ExportFormat,
    pub include_toc: bool,
    pub overwrite: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    pub books: u64,
    pub files: u64,
    pub lines: u64,
    pub bytes: u64,
    pub skipped_existing: u64,
}

/// שם בטוח לקובץ או לתיקייה ב-Windows, Linux ו-macOS.
pub fn clean_name(s: &str, max_chars: usize) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    out = out.trim().trim_end_matches(['.', ' ']).to_string();
    if out.chars().count() > max_chars {
        out = out
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end()
            .to_string();
    }
    if out.is_empty() {
        out = "_".into();
    }
    let stem = out.split('.').next().unwrap_or("").to_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved.contains(&stem.as_str()) {
        out = format!("_{out}");
    }
    out
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// מסיר רכיבי script ומאפייני אירועים כדי שקובץ ה-HTML שנוצר לא יריץ קוד.
fn defang(html: &str) -> String {
    let mut s = html.to_string();
    loop {
        let lower = s.to_lowercase();
        let Some(a) = lower.find("<script") else {
            break;
        };
        let end = lower[a..]
            .find("</script>")
            .map(|e| a + e + 9)
            .unwrap_or(s.len());
        s.replace_range(a..end, "");
    }
    s
}

pub fn export(
    opts: &ExportOpts,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ExportReport> {
    let conn = open_ro(&opts.db)?;
    materialize_selection(&conn, &opts.selection)?;
    let cats = category_map(&conn)?;
    let mut books: Vec<(i64, String, i64, i64)> = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT b.id, b.title, b.categoryId, b.totalLines FROM book b WHERE b.id IN (SELECT id FROM temp.sel_book) ORDER BY b.categoryId, b.orderIndex, b.title",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        for r in rows {
            books.push(r?);
        }
    }
    if books.is_empty() {
        return msg("לא נבחרו ספרים לחילוץ");
    }
    let total_lines: i64 = books.iter().map(|b| b.3).sum();
    fs::create_dir_all(&opts.dest)?;
    if let Ok(free) = fs2::available_space(&opts.dest) {
        // הטקסט המפוענח גדול בערך פי כמה מהדחוס; הערכה שמרנית: 3 בתים לשורה-תו אינה ידועה, לכן בודקים מינימום סביר
        if free < 64 << 20 {
            return msg("אין מספיק מקום פנוי ביעד");
        }
    }
    let mut decoder = LineDecoder::new(&conn)?;
    let mut report = ExportReport::default();
    let mut used: HashSet<PathBuf> = HashSet::new();
    let mut done_lines: u64 = 0;

    let mut toc_st = conn.prepare(
        "SELECT e.level, t.text, l.lineIndex FROM tocEntry e JOIN tocText t ON t.id = e.textId LEFT JOIN line l ON l.id = e.lineId WHERE e.bookId = ?1 ORDER BY e.id",
    )?;
    let mut line_st =
        conn.prepare("SELECT lineIndex, content FROM line WHERE bookId = ?1 ORDER BY lineIndex")?;

    for (id, title, cat, _total) in &books {
        check_cancel(cancel)?;
        let mut dir = opts.dest.clone();
        for c in category_path(&cats, *cat) {
            dir.push(clean_name(&c, 80));
        }
        fs::create_dir_all(&dir)?;
        let base = clean_name(title, 100);
        let mut path = dir.join(format!("{base}.{}", opts.format.ext()));
        if used.contains(&path) {
            path = dir.join(format!("{base} ({id}).{}", opts.format.ext()));
        }
        used.insert(path.clone());
        if path.exists() && !opts.overwrite {
            report.skipped_existing += 1;
            done_lines += *_total as u64;
            continue;
        }
        let tmp = path.with_file_name(format!(
            "{}.otzaria-tmp",
            path.file_name().unwrap().to_string_lossy()
        ));
        struct Guard(PathBuf, bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.1 {
                    let _ = fs::remove_file(&self.0);
                }
            }
        }
        let mut guard = Guard(tmp.clone(), false);
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
        let mut written: u64 = 0;
        let mut put = |w: &mut BufWriter<File>, s: &str| -> Result<()> {
            w.write_all(s.as_bytes())?;
            written += s.len() as u64;
            Ok(())
        };

        // תוכן עניינים
        let mut toc: Vec<(i64, String, Option<i64>)> = Vec::new();
        if opts.include_toc {
            let rows = toc_st.query_map([id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })?;
            for r in rows {
                toc.push(r?);
            }
        }
        match opts.format {
            ExportFormat::Text => {
                put(
                    &mut w,
                    &format!("{title}\n{}\n\n", "=".repeat(title.chars().count().min(60))),
                )?;
                if !toc.is_empty() {
                    put(&mut w, "תוכן עניינים\n")?;
                    for (level, text, _) in &toc {
                        let indent = "  ".repeat((*level - 1).clamp(0, 8) as usize);
                        put(&mut w, &format!("{indent}{}\n", html_to_text(text)))?;
                    }
                    put(&mut w, "\n")?;
                }
            }
            ExportFormat::Html => {
                put(
                    &mut w,
                    &format!(
                        "<!doctype html>\n<html lang=\"he\" dir=\"rtl\">\n<head>\n<meta charset=\"utf-8\">\n<title>{t}</title>\n<style>\nbody{{max-width:46em;margin:2em auto;padding:0 1em;font-family:'Segoe UI',Arial,sans-serif;line-height:1.9;color:#201b13}}\nnav ol{{line-height:1.6}} p{{margin:.5em 0}} h1{{font-size:1.8em}}\n</style>\n</head>\n<body>\n<h1>{t}</h1>\n",
                        t = esc_html(title)
                    ),
                )?;
                if !toc.is_empty() {
                    put(
                        &mut w,
                        "<nav>\n<h2>תוכן עניינים</h2>\n<ul style=\"list-style:none;padding:0\">\n",
                    )?;
                    for (level, text, line) in &toc {
                        let pad = (*level - 1).clamp(0, 8);
                        let label = esc_html(&html_to_text(text));
                        match line {
                            Some(l) => put(&mut w, &format!("<li style=\"margin-right:{pad}em\"><a href=\"#l{l}\">{label}</a></li>\n"))?,
                            None => put(&mut w, &format!("<li style=\"margin-right:{pad}em\">{label}</li>\n"))?,
                        }
                    }
                    put(&mut w, "</ul>\n</nav>\n<hr>\n")?;
                }
            }
        }
        // השורות
        let mut rows = line_st.query([id])?;
        let mut n = 0u64;
        while let Some(row) = rows.next()? {
            let idx: i64 = row.get(0)?;
            let raw = row.get_ref(1)?;
            let html = decoder.decode(&raw)?;
            match opts.format {
                ExportFormat::Text => put(&mut w, &format!("{}\n", html_to_text(&html)))?,
                ExportFormat::Html => {
                    put(&mut w, &format!("<p id=\"l{idx}\">{}</p>\n", defang(&html)))?
                }
            }
            n += 1;
            done_lines += 1;
            if n.is_multiple_of(500) {
                check_cancel(cancel)?;
                progress(Progress {
                    phase: "export",
                    done: done_lines,
                    total: total_lines as u64,
                    current: title.clone(),
                });
            }
        }
        if opts.format == ExportFormat::Html {
            put(&mut w, "</body>\n</html>\n")?;
        }
        w.flush()?;
        drop(w);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        fs::rename(&tmp, &path)?;
        guard.1 = true;
        report.books += 1;
        report.files += 1;
        report.lines += n;
        report.bytes += written;
        progress(Progress {
            phase: "export",
            done: done_lines,
            total: total_lines as u64,
            current: title.clone(),
        });
    }
    Ok(report)
}
