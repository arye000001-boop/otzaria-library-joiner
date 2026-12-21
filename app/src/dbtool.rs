//! פקודות "ניהול מסד הנתונים" של האפליקציה. הליבה נמצאת ב-`seforim-db`.

use crate::AppState;
use seforim_db as sdb;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;
use tauri::{Emitter, State};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbFile {
    path: String,
    name: String,
    size: u64,
}

/// קובצי ‎.db‎ בתיקייה שבה התוכנה רצה (בלי תיקיות משנה)
#[tauri::command]
pub fn db_scan() -> Vec<DbFile> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(crate::exe_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            let ext = p
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if p.is_file() && (ext == "db" || ext == "sqlite") {
                v.push(DbFile {
                    path: p.to_string_lossy().to_string(),
                    name: e.file_name().to_string_lossy().to_string(),
                    size: e.metadata().map(|m| m.len()).unwrap_or(0),
                });
            }
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

#[tauri::command]
pub async fn db_pick_file(window: tauri::WebviewWindow) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("בחירת קובץ מסד הנתונים")
            .add_filter("מסד נתונים", &["db", "sqlite"])
            .set_directory(crate::exe_dir())
            .set_parent(&window)
            .pick_file()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

fn err(e: sdb::Error) -> String {
    e.to_string()
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, sdb::Error> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
pub async fn db_open(path: String) -> Result<sdb::DbInfo, String> {
    blocking(move || sdb::info(Path::new(&path))).await
}

#[tauri::command]
pub async fn db_tree(path: String, parent: Option<i64>) -> Result<sdb::Level, String> {
    blocking(move || sdb::tree(Path::new(&path), parent)).await
}

#[tauri::command]
pub async fn db_search(path: String, query: String) -> Result<Vec<sdb::BookHit>, String> {
    blocking(move || sdb::search(Path::new(&path), &query, 300)).await
}

#[tauri::command]
pub async fn db_summary(path: String, selection: sdb::Selection) -> Result<sdb::Summary, String> {
    blocking(move || sdb::summary(Path::new(&path), &selection)).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbSuggest {
    out_dir: String,
    out_name: String,
    export_dir: String,
}

/// ברירות מחדל: מסד חדש ליד המקור בשם `<שם>.custom.db` (ללא דריסה), ותיקיית חילוץ ליד המקור
#[tauri::command]
pub fn db_suggest(path: String) -> DbSuggest {
    let p = PathBuf::from(&path);
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "db".into());
    let mut name = format!("{stem}.custom.db");
    let mut i = 2;
    while dir.join(&name).exists() {
        name = format!("{stem}.custom{i}.db");
        i += 1;
    }
    DbSuggest {
        out_dir: dir.to_string_lossy().to_string(),
        out_name: name,
        export_dir: dir
            .join(format!("{stem}-books"))
            .to_string_lossy()
            .to_string(),
    }
}

#[tauri::command]
pub fn db_exists(dir: String, name: String) -> bool {
    PathBuf::from(dir).join(name).exists()
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct DbProgress {
    phase: &'static str,
    done: u64,
    total: u64,
    current: String,
    speed: f64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct DbDone {
    kind: &'static str,
    output: String,
    books: i64,
    files: u64,
    bytes: u64,
    skipped_existing: u64,
    categories_removed: i64,
    size_before: u64,
    size_after: u64,
    fk_violations: i64,
    seconds: f64,
}

#[derive(Serialize, Clone)]
struct DbFail {
    cancelled: bool,
    message: String,
}

fn begin(state: &State<AppState>) -> Result<std::sync::Arc<std::sync::atomic::AtomicBool>, String> {
    let mut busy = state.busy.lock().unwrap();
    if *busy {
        return Err("פעולה אחרת כבר רצה".into());
    }
    *busy = true;
    state.cancel.store(false, Ordering::Relaxed);
    Ok(state.cancel.clone())
}

fn reporter(app: tauri::AppHandle, started: Instant) -> impl FnMut(sdb::Progress) {
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    move |p: sdb::Progress| {
        if last.elapsed().as_millis() < 100 && p.done < p.total {
            return;
        }
        last = Instant::now();
        let secs = started.elapsed().as_secs_f64().max(0.001);
        let _ = app.emit(
            "db-progress",
            DbProgress {
                phase: p.phase,
                done: p.done,
                total: p.total,
                current: p.current,
                speed: p.done as f64 / secs,
            },
        );
    }
}

fn finish(app: &tauri::AppHandle, r: Result<DbDone, sdb::Error>) {
    use tauri::Manager;
    if let Some(s) = app.try_state::<AppState>() {
        *s.busy.lock().unwrap() = false;
    }
    match r {
        Ok(d) => {
            let _ = app.emit("db-finished", d);
        }
        Err(sdb::Error::Cancelled) => {
            let _ = app.emit(
                "db-failed",
                DbFail {
                    cancelled: true,
                    message: "הפעולה נעצרה. לא נשארו קבצים חלקיים, ומסד המקור לא השתנה.".into(),
                },
            );
        }
        Err(e) => {
            let _ = app.emit(
                "db-failed",
                DbFail {
                    cancelled: false,
                    message: e.to_string(),
                },
            );
        }
    }
}

/// ביטול: מסמן ומפסיק מיד שאילתה שרצה
#[tauri::command]
pub fn db_cancel(state: State<AppState>) {
    state.cancel.store(true, Ordering::Relaxed);
    sdb::interrupt();
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportIn {
    path: String,
    dest: String,
    selection: sdb::Selection,
    format: String,
    include_toc: bool,
    overwrite: bool,
}

#[tauri::command]
pub fn db_start_export(
    app: tauri::AppHandle,
    state: State<AppState>,
    opts: ExportIn,
) -> Result<(), String> {
    let format = sdb::ExportFormat::from_id(&opts.format).ok_or("פורמט לא מוכר")?;
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let o = sdb::ExportOpts {
            db: PathBuf::from(&opts.path),
            dest: PathBuf::from(&opts.dest),
            selection: opts.selection,
            format,
            include_toc: opts.include_toc,
            overwrite: opts.overwrite,
        };
        let mut rep = reporter(app.clone(), started);
        let r = sdb::export(&o, &cancel, &mut rep);
        finish(
            &app,
            r.map(|r| DbDone {
                kind: "export",
                output: opts.dest.clone(),
                books: r.books as i64,
                files: r.files,
                bytes: r.bytes,
                skipped_existing: r.skipped_existing,
                categories_removed: 0,
                size_before: 0,
                size_after: 0,
                fk_violations: 0,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveIn {
    path: String,
    out_dir: String,
    out_name: String,
    selection: sdb::Selection,
    remove_empty_categories: bool,
    overwrite: bool,
}

#[tauri::command]
pub fn db_start_remove(
    app: tauri::AppHandle,
    state: State<AppState>,
    opts: RemoveIn,
) -> Result<(), String> {
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let name = opts.out_name.trim().to_string();
        let o = sdb::RemoveOpts {
            db: PathBuf::from(&opts.path),
            out: PathBuf::from(&opts.out_dir).join(&name),
            selection: opts.selection,
            remove_empty_categories: opts.remove_empty_categories,
            overwrite: opts.overwrite,
        };
        let mut rep = reporter(app.clone(), started);
        let r = if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        {
            Err(sdb::Error::Msg("שם הקובץ אינו תקין".into()))
        } else {
            sdb::remove(&o, &cancel, &mut rep)
        };
        finish(
            &app,
            r.map(|r| DbDone {
                kind: "remove",
                output: r.output,
                books: r.books_removed,
                files: 0,
                bytes: 0,
                skipped_existing: 0,
                categories_removed: r.categories_removed,
                size_before: r.size_before,
                size_after: r.size_after,
                fk_violations: r.fk_violations,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreview {
    path: String,
    name: String,
    title: String,
    lines: usize,
    headings: usize,
    error: Option<String>,
}

#[tauri::command]
pub async fn db_pick_books(window: tauri::WebviewWindow) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("בחירת קבצי טקסט של ספרים")
            .add_filter("קבצי טקסט", &["txt"])
            .set_directory(crate::exe_dir())
            .set_parent(&window)
            .pick_files()
            .unwrap_or_default()
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// ניתוח מקדים של קבצי ספרים (שם, מספר שורות וכותרות), בלי לגעת במסד
#[tauri::command]
pub async fn db_preview_files(paths: Vec<String>) -> Vec<FilePreview> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .iter()
            .map(|p| {
                let name = Path::new(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                match sdb::preview(Path::new(p)) {
                    Ok(v) => FilePreview {
                        path: p.clone(),
                        name,
                        title: v.title,
                        lines: v.lines,
                        headings: v.headings,
                        error: None,
                    },
                    Err(e) => FilePreview {
                        path: p.clone(),
                        name,
                        title: String::new(),
                        lines: 0,
                        headings: 0,
                        error: Some(e.to_string()),
                    },
                }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn db_categories(path: String) -> Result<Vec<sdb::CategoryItem>, String> {
    blocking(move || sdb::categories(Path::new(&path))).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBookIn {
    file: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddIn {
    path: String,
    out_dir: String,
    out_name: String,
    category_id: i64,
    books: Vec<AddBookIn>,
    overwrite: bool,
}

#[tauri::command]
pub fn db_start_add(
    app: tauri::AppHandle,
    state: State<AppState>,
    opts: AddIn,
) -> Result<(), String> {
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let name = opts.out_name.trim().to_string();
        let o = sdb::AddOpts {
            db: PathBuf::from(&opts.path),
            out: PathBuf::from(&opts.out_dir).join(&name),
            category_id: opts.category_id,
            books: opts
                .books
                .into_iter()
                .map(|b| sdb::NewBook {
                    file: PathBuf::from(b.file),
                    title: b.title,
                })
                .collect(),
            overwrite: opts.overwrite,
        };
        let mut rep = reporter(app.clone(), started);
        let r = if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        {
            Err(sdb::Error::Msg("שם הקובץ אינו תקין".into()))
        } else {
            sdb::add(&o, &cancel, &mut rep)
        };
        finish(
            &app,
            r.map(|r| DbDone {
                kind: "add",
                output: r.output,
                books: r.books_added,
                files: r.lines_added as u64,
                bytes: 0,
                skipped_existing: 0,
                categories_removed: 0,
                size_before: r.size_before,
                size_after: r.size_after,
                fk_violations: r.fk_violations,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}
