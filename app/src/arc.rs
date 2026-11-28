//! פקודות החלק "דחיסה ופתיחה" של האפליקציה. הליבה נמצאת ב-`archive-core`.

use crate::AppState;
use archive_core as ac;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;
use tauri::{Emitter, State};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathInfo {
    path: String,
    name: String,
    size: u64,
    is_dir: bool,
    files: u64,
}

fn describe(p: &Path) -> Option<PathInfo> {
    let meta = std::fs::metadata(p).ok()?;
    let name = p.file_name()?.to_string_lossy().to_string();
    let (size, files) = if meta.is_dir() {
        let mut s = 0;
        let mut n = 0;
        for e in walkdir::WalkDir::new(p)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if e.file_type().is_file() {
                s += e.metadata().map(|m| m.len()).unwrap_or(0);
                n += 1;
            }
        }
        (s, n)
    } else {
        (meta.len(), 1)
    };
    Some(PathInfo {
        path: p.to_string_lossy().to_string(),
        name,
        size,
        is_dir: meta.is_dir(),
        files,
    })
}

#[tauri::command]
pub async fn describe_paths(paths: Vec<String>) -> Vec<PathInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .iter()
            .filter_map(|p| describe(Path::new(p)))
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn pick_files(window: tauri::WebviewWindow) -> Vec<PathInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("בחירת קבצים לדחיסה")
            .set_directory(crate::exe_dir())
            .set_parent(&window)
            .pick_files()
            .unwrap_or_default()
            .iter()
            .filter_map(|p| describe(p))
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn pick_dirs(window: tauri::WebviewWindow) -> Vec<PathInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("בחירת תיקיות לדחיסה")
            .set_directory(crate::exe_dir())
            .set_parent(&window)
            .pick_folders()
            .unwrap_or_default()
            .iter()
            .filter_map(|p| describe(p))
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn pick_archive(window: tauri::WebviewWindow) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("בחירת ארכיון לפתיחה")
            .set_directory(crate::exe_dir())
            .set_parent(&window)
            .pick_file()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn arc_pick_dest(window: tauri::WebviewWindow, start: Option<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut d = rfd::FileDialog::new()
            .set_title("בחירת תיקיית יעד")
            .set_parent(&window);
        if let Some(s) = start.filter(|s| Path::new(s).is_dir()) {
            d = d.set_directory(s);
        }
        d.pick_folder().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[derive(Serialize)]
pub struct LevelsOut {
    levels: Vec<ac::Level>,
    default: i32,
    password: bool,
}

#[tauri::command]
pub fn arc_levels(format: String) -> Result<LevelsOut, String> {
    let f = ac::Format::from_id(&format).ok_or("פורמט לא מוכר")?;
    let (levels, default) = ac::levels(f);
    Ok(LevelsOut {
        levels,
        default,
        password: f.supports_password(),
    })
}

#[derive(Serialize)]
pub struct Suggest {
    dir: String,
    name: String,
}

/// ברירת מחדל ליצירה: התיקייה של הפריט הראשון, ושם לפי הפריט (או "ארכיון" אם יש כמה)
#[tauri::command]
pub fn suggest_create(paths: Vec<String>) -> Suggest {
    let first = paths.first().map(PathBuf::from).unwrap_or_default();
    let dir = first
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = if paths.len() == 1 {
        first
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ארכיון".into())
    } else {
        "ארכיון".into()
    };
    Suggest { dir, name }
}

/// ברירת מחדל לחילוץ: תיקייה חדשה ליד הארכיון על שם הארכיון (בלי סיומות ובלי .part-000)
#[tauri::command]
pub fn suggest_extract(archive: String) -> Suggest {
    let p = PathBuf::from(&archive);
    let mut n = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Some(i) = n.rfind(".part-") {
        n.truncate(i);
    }
    for ext in [
        ".tar.gz", ".tar.zst", ".tgz", ".tzst", ".zip", ".7z", ".zst", ".tar", ".gz",
    ] {
        if n.to_lowercase().ends_with(ext) {
            n.truncate(n.len() - ext.len());
            break;
        }
    }
    let base = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    Suggest {
        dir: base.join(&n).to_string_lossy().to_string(),
        name: n,
    }
}

#[tauri::command]
pub fn arc_exists(out_dir: String, name: String, format: String, split: bool) -> bool {
    let Some(f) = ac::Format::from_id(&format) else {
        return false;
    };
    let file = format!("{name}.{}", f.ext());
    let d = PathBuf::from(out_dir);
    if split {
        d.join(format!("{file}.part-000")).exists() || d.join(&file).exists()
    } else {
        d.join(file).exists()
    }
}

#[derive(Serialize)]
pub struct ErrOut {
    code: &'static str,
    message: String,
}
impl From<ac::Error> for ErrOut {
    fn from(e: ac::Error) -> Self {
        let code = match &e {
            ac::Error::PasswordRequired => "password",
            ac::Error::WrongPassword => "wrong_password",
            ac::Error::Cancelled => "cancelled",
            _ => "error",
        };
        ErrOut {
            code,
            message: e.to_string(),
        }
    }
}

#[tauri::command]
pub async fn list_archive(
    state: State<'_, AppState>,
    path: String,
    password: Option<String>,
) -> Result<ac::Listing, ErrOut> {
    let cancel = state.cancel.clone();
    cancel.store(false, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        ac::list(
            Path::new(&path),
            password.as_deref().filter(|p| !p.is_empty()),
            &cancel,
        )
    })
    .await
    .map_err(|e| ErrOut {
        code: "error",
        message: e.to_string(),
    })?
    .map_err(ErrOut::from)
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ArcProgress {
    done: u64,
    total: u64,
    current: String,
    speed: f64,
}
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ArcDone {
    kind: &'static str,
    output: String,
    name: String,
    size: u64,
    input_size: u64,
    files: u64,
    parts: usize,
    skipped_existing: u64,
    skipped_unsafe: u64,
    seconds: f64,
}
#[derive(Serialize, Clone)]
struct ArcFail {
    cancelled: bool,
    code: &'static str,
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

fn reporter(app: tauri::AppHandle, started: Instant) -> impl FnMut(ac::Progress) {
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    move |p: ac::Progress| {
        if last.elapsed().as_millis() < 100 && p.done < p.total {
            return;
        }
        last = Instant::now();
        let secs = started.elapsed().as_secs_f64().max(0.001);
        let _ = app.emit(
            "arc-progress",
            ArcProgress {
                done: p.done,
                total: p.total,
                current: p.current,
                speed: p.done as f64 / secs,
            },
        );
    }
}

fn finish(app: &tauri::AppHandle, r: Result<ArcDone, ac::Error>) {
    use tauri::Manager;
    if let Some(s) = app.try_state::<AppState>() {
        *s.busy.lock().unwrap() = false;
    }
    match r {
        Ok(d) => {
            let _ = app.emit("arc-finished", d);
        }
        Err(e) => {
            let o = ErrOut::from(e);
            let msg = if o.code == "cancelled" {
                "הפעולה נעצרה. לא נשארו קבצים חלקיים.".to_string()
            } else {
                o.message
            };
            let _ = app.emit(
                "arc-failed",
                ArcFail {
                    cancelled: o.code == "cancelled",
                    code: o.code,
                    message: msg,
                },
            );
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIn {
    inputs: Vec<String>,
    out_dir: String,
    name: String,
    format: String,
    level: i32,
    password: Option<String>,
    split_bytes: Option<u64>,
    overwrite: bool,
}

#[tauri::command]
pub fn start_create(
    app: tauri::AppHandle,
    state: State<AppState>,
    opts: CreateIn,
) -> Result<(), String> {
    let format = ac::Format::from_id(&opts.format).ok_or("פורמט לא מוכר")?;
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let o = ac::CreateOpts {
            inputs: opts.inputs.iter().map(PathBuf::from).collect(),
            out_dir: PathBuf::from(&opts.out_dir),
            name: opts.name.trim().to_string(),
            format,
            level: opts.level,
            password: opts.password.filter(|p| !p.is_empty()),
            split: opts.split_bytes,
            overwrite: opts.overwrite,
        };
        let mut rep = reporter(app.clone(), started);
        let r = ac::create(&o, &cancel, &mut rep);
        finish(
            &app,
            r.map(|r| ArcDone {
                kind: "create",
                name: r
                    .output
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                output: r.output.to_string_lossy().to_string(),
                size: r.output_size,
                input_size: r.input_size,
                files: r.files,
                parts: r.parts,
                skipped_existing: 0,
                skipped_unsafe: 0,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractIn {
    archive: String,
    dest: String,
    selected: Option<Vec<String>>,
    password: Option<String>,
    overwrite: bool,
}

#[tauri::command]
pub fn start_extract(
    app: tauri::AppHandle,
    state: State<AppState>,
    opts: ExtractIn,
) -> Result<(), String> {
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let o = ac::ExtractOpts {
            archive: PathBuf::from(&opts.archive),
            dest: PathBuf::from(&opts.dest),
            selected: opts.selected.map(|v| v.into_iter().collect::<HashSet<_>>()),
            password: opts.password.filter(|p| !p.is_empty()),
            overwrite: opts.overwrite,
        };
        let mut rep = reporter(app.clone(), started);
        let r = ac::extract(&o, &cancel, &mut rep);
        finish(
            &app,
            r.map(|r| ArcDone {
                kind: "extract",
                name: Path::new(&opts.dest)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                output: opts.dest.clone(),
                size: r.bytes,
                input_size: 0,
                files: r.files,
                parts: 0,
                skipped_existing: r.skipped_existing,
                skipped_unsafe: r.skipped_unsafe,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}

#[tauri::command]
pub fn start_test(
    app: tauri::AppHandle,
    state: State<AppState>,
    archive: String,
    password: Option<String>,
) -> Result<(), String> {
    let cancel = begin(&state)?;
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut rep = reporter(app.clone(), started);
        let r = ac::test(
            Path::new(&archive),
            password.as_deref().filter(|p| !p.is_empty()),
            &cancel,
            &mut rep,
        );
        finish(
            &app,
            r.map(|r| ArcDone {
                kind: "test",
                name: Path::new(&archive)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                output: archive.clone(),
                size: r.bytes,
                input_size: 0,
                files: r.files,
                parts: 0,
                skipped_existing: 0,
                skipped_unsafe: 0,
                seconds: started.elapsed().as_secs_f64(),
            }),
        );
    });
    Ok(())
}

/// מקום פנוי בתיקייה, או באב-קדמון הקיים הקרוב ביותר אם התיקייה עוד לא קיימת
#[tauri::command]
pub fn arc_free(dir: String) -> Option<u64> {
    let mut p = PathBuf::from(dir);
    while !p.exists() {
        if !p.pop() {
            return None;
        }
    }
    crate::core::free_space(&p)
}
