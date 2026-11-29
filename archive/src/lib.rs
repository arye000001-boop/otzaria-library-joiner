//! ליבת הדחיסה והפתיחה של הכלי: zip, 7z, tar.gz, tar.zst ו-zst.
//! כל הפעולות מקבלות דגל ביטול ומדווחות התקדמות, וכותבות לקבצים זמניים שנמחקים בכשל.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod multi;
mod names;
pub use multi::MultiFile;
pub use names::decode_legacy_name;

const BUF: usize = 1 << 20;

// ---------------------------------------------------------------- שגיאות
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Cancelled,
    PasswordRequired,
    WrongPassword,
    Msg(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Cancelled => write!(f, "בוטל"),
            Error::PasswordRequired => write!(f, "הארכיון מוצפן ונדרשת סיסמה"),
            Error::WrongPassword => write!(f, "הסיסמה שגויה"),
            Error::Msg(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn msg<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Msg(s.into()))
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub current: String,
}
pub type ProgressFn<'a> = &'a mut dyn FnMut(Progress);

// ---------------------------------------------------------------- פורמטים ורמות
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Format {
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "7z")]
    SevenZ,
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "tar.zst")]
    TarZst,
    #[serde(rename = "zst")]
    Zst,
    #[serde(rename = "tar")]
    Tar,
}
impl Format {
    pub fn from_id(s: &str) -> Option<Format> {
        Some(match s {
            "zip" => Format::Zip,
            "7z" => Format::SevenZ,
            "tar.gz" => Format::TarGz,
            "tar.zst" => Format::TarZst,
            "zst" => Format::Zst,
            _ => return None,
        })
    }
    pub fn id(&self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::TarGz => "tar.gz",
            Format::TarZst => "tar.zst",
            Format::Zst => "zst",
            Format::Tar => "tar",
        }
    }
    pub fn ext(&self) -> &'static str {
        self.id()
    }
    pub fn supports_password(&self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Level {
    pub level: i32,
    /// "מהיר" / "מאוזן" / "הכי קטן" וכד', רק היכן שמתאים
    pub label: Option<&'static str>,
    pub note: Option<&'static str>,
}
pub fn levels(f: Format) -> (Vec<Level>, i32) {
    let l = |level, label, note| Level { level, label, note };
    match f {
        Format::Zip => {
            let mut v = vec![l(0, Some("ללא דחיסה"), None)];
            for i in 1..=9 {
                v.push(match i {
                    1 => l(1, Some("מהיר"), None),
                    6 => l(6, Some("מאוזן"), None),
                    9 => l(9, Some("הכי קטן"), None),
                    _ => l(i, None, None),
                });
            }
            (v, 6)
        }
        Format::TarGz => {
            let v = (1..=9)
                .map(|i| match i {
                    1 => l(1, Some("מהיר"), None),
                    6 => l(6, Some("מאוזן"), None),
                    9 => l(9, Some("הכי קטן"), None),
                    _ => l(i, None, None),
                })
                .collect();
            (v, 6)
        }
        Format::SevenZ => {
            let v = (0..=9)
                .map(|i| match i {
                    0 => l(0, Some("ללא דחיסה"), None),
                    1 => l(1, Some("מהיר"), None),
                    5 => l(5, Some("מאוזן"), None),
                    9 => l(9, Some("הכי קטן"), Some("איטי, צורך זיכרון")),
                    _ => l(i, None, None),
                })
                .collect();
            (v, 5)
        }
        Format::TarZst | Format::Zst => {
            let v = (1..=22)
                .map(|i| match i {
                    1 => l(1, Some("מהיר"), None),
                    3 => l(3, Some("מאוזן"), None),
                    19 => l(19, Some("רמת הספרייה"), Some("איטי")),
                    20..=21 => l(i, None, Some("איטי מאוד, צורך הרבה זיכרון")),
                    22 => l(22, Some("הכי קטן"), Some("איטי מאוד, צורך הרבה זיכרון")),
                    _ => l(i, None, None),
                })
                .collect();
            (v, 3)
        }
        Format::Tar => (vec![], 0),
    }
}

// ---------------------------------------------------------------- מקור קריאה (קובץ או חלקים)
pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

fn part_base(name: &str) -> Option<String> {
    let idx = name.rfind(".part-")?;
    let num = &name[idx + 6..];
    if idx > 0 && num.len() >= 3 && num.bytes().all(|b| b.is_ascii_digit()) {
        Some(name[..idx].to_string())
    } else {
        None
    }
}

/// פותח קובץ ארכיון, או קבוצת חלקים של אוצריא (`name.zst.part-000` ...) כקובץ אחד.
/// מחזיר את הקורא ואת שם הארכיון הלוגי (בלי `.part-NNN`).
pub fn open_source(path: &Path) -> Result<(Box<dyn ReadSeek>, String)> {
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Some(base) = part_base(&fname) {
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut parts = Vec::new();
        for i in 0u32.. {
            let p = dir.join(format!("{base}.part-{i:03}"));
            if p.is_file() {
                parts.push(p);
            } else {
                break;
            }
        }
        if parts.is_empty() {
            return msg("לא נמצאו חלקי הארכיון");
        }
        return Ok((Box::new(MultiFile::open(&parts)?), base));
    }
    Ok((
        Box::new(BufReader::with_capacity(BUF, File::open(path)?)),
        fname,
    ))
}

pub fn detect(path: &Path) -> Result<Format> {
    let (mut r, name) = open_source(path)?;
    let mut head = [0u8; 8];
    let n = r.read(&mut head)?;
    let head = &head[..n];
    let lower = name.to_lowercase();
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        return Ok(Format::Zip);
    }
    if head.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]) {
        return Ok(Format::SevenZ);
    }
    if head.starts_with(&[0x1f, 0x8b]) {
        return Ok(Format::TarGz);
    }
    if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Ok(if lower.ends_with(".tar.zst") || lower.ends_with(".tzst") {
            Format::TarZst
        } else {
            Format::Zst
        });
    }
    if head.starts_with(b"Rar!") {
        return msg("ארכיוני RAR עדיין לא נתמכים בכלי הזה");
    }
    if lower.ends_with(".tar") {
        return Ok(Format::Tar);
    }
    msg("סוג הקובץ אינו מוכר. נתמכים: zip, 7z, tar.gz, tar.zst, zst")
}

// ---------------------------------------------------------------- שמות בטוחים
fn clean_component(c: &str) -> String {
    let mut s: String = c
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (ch as u32) < 32 {
                '_'
            } else {
                ch
            }
        })
        .collect();
    s = s.trim_end_matches(['.', ' ']).to_string();
    let stem = s.split('.').next().unwrap_or("").to_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved.contains(&stem.as_str()) {
        s = format!("_{s}");
    }
    s
}

/// מצרף שם מתוך ארכיון ליעד בצורה בטוחה. מחזיר None אם הנתיב מנסה לצאת מהיעד.
pub fn safe_join(dest: &Path, name: &str) -> Option<PathBuf> {
    let norm = name.replace('\\', "/");
    let mut out = dest.to_path_buf();
    let mut any = false;
    for part in norm.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\0') {
            return None;
        }
        // אות כונן או נתיב מוחלט מהצורה C:
        if part.len() == 2
            && part.as_bytes()[1] == b':'
            && part.as_bytes()[0].is_ascii_alphabetic()
            && !any
        {
            return None;
        }
        let c = clean_component(part);
        if c.is_empty() {
            continue;
        }
        out.push(c);
        any = true;
    }
    if !any || out.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- רשימה
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub packed: u64,
    pub is_dir: bool,
    pub encrypted: bool,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub format: Format,
    pub entries: Vec<Entry>,
    pub total: u64,
    pub encrypted: bool,
    pub names_fixed: bool,
    pub archive_size: u64,
}

fn check_cancel(c: &AtomicBool) -> Result<()> {
    if c.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn map_zip_err(e: zip::result::ZipError) -> Error {
    use zip::result::ZipError as Z;
    match e {
        Z::InvalidPassword => Error::WrongPassword,
        Z::UnsupportedArchive(m) if m.to_lowercase().contains("password") => {
            Error::PasswordRequired
        }
        Z::Io(e) => Error::Io(e),
        other => Error::Msg(format!("קובץ ה-zip פגום או לא נתמך: {other}")),
    }
}
fn map_7z_err(e: sevenz_rust2::Error) -> Error {
    use sevenz_rust2::Error as S;
    match e {
        S::PasswordRequired => Error::PasswordRequired,
        S::MaybeBadPassword(_) => Error::WrongPassword,
        S::ChecksumVerificationFailed => Error::Msg("בדיקת הצ'קסאם נכשלה: הארכיון פגום".into()),
        other => Error::Msg(format!("קובץ ה-7z פגום או לא נתמך: {other}")),
    }
}

pub fn list(path: &Path, password: Option<&str>, cancel: &AtomicBool) -> Result<Listing> {
    let fmt = detect(path)?;
    let archive_size = {
        let (mut r, _) = open_source(path)?;
        r.seek(SeekFrom::End(0))?
    };
    let mut entries = Vec::new();
    let mut names_fixed = false;
    let mut encrypted = false;
    match fmt {
        Format::Zip => {
            let (r, _) = open_source(path)?;
            let mut z = zip::ZipArchive::new(r).map_err(map_zip_err)?;
            for i in 0..z.len() {
                check_cancel(cancel)?;
                let f = z.by_index_raw(i).map_err(map_zip_err)?;
                let (name, fixed) = decode_legacy_name(f.name_raw());
                names_fixed |= fixed;
                encrypted |= f.encrypted();
                entries.push(Entry {
                    name,
                    size: f.size(),
                    packed: f.compressed_size(),
                    is_dir: f.is_dir(),
                    encrypted: f.encrypted(),
                });
            }
            let _ = password;
        }
        Format::SevenZ => {
            let (r, _) = open_source(path)?;
            let pw = sevenz_rust2::Password::from(password.unwrap_or(""));
            let rd = sevenz_rust2::SevenZReader::new(r, pw).map_err(|e| match map_7z_err(e) {
                // ארכיון עם כותרת מוצפנת בלי סיסמה
                Error::Msg(m) if password.is_none() && m.contains("password") => {
                    Error::PasswordRequired
                }
                other => other,
            })?;
            for f in rd.archive().files.iter() {
                entries.push(Entry {
                    name: f.name().to_string(),
                    size: f.size(),
                    packed: f.compressed_size,
                    is_dir: f.is_directory(),
                    encrypted: false,
                });
            }
            encrypted = password.is_some();
        }
        Format::TarGz | Format::TarZst | Format::Tar => {
            let (r, _) = open_source(path)?;
            let rd: Box<dyn Read> = match fmt {
                Format::TarGz => Box::new(flate2::read::GzDecoder::new(r)),
                Format::TarZst => Box::new(zstd::stream::read::Decoder::new(r)?),
                _ => Box::new(r),
            };
            let mut ar = tar::Archive::new(rd);
            for e in ar
                .entries()
                .map_err(|e| Error::Msg(format!("הארכיון פגום: {e}")))?
            {
                check_cancel(cancel)?;
                let e = e.map_err(|e| Error::Msg(format!("הארכיון פגום: {e}")))?;
                let t = e.header().entry_type();
                if !(t.is_file() || t.is_dir()) {
                    continue;
                }
                let name = String::from_utf8_lossy(&e.path_bytes()).to_string();
                entries.push(Entry {
                    name,
                    size: e.header().size().unwrap_or(0),
                    packed: 0,
                    is_dir: t.is_dir(),
                    encrypted: false,
                });
            }
        }
        Format::Zst => {
            let (mut r, name) = open_source(path)?;
            let mut head = [0u8; 32];
            let n = r.read(&mut head)?;
            let size = zstd::zstd_safe::get_frame_content_size(&head[..n])
                .ok()
                .flatten()
                .unwrap_or(0);
            let out = name.strip_suffix(".zst").unwrap_or(&name).to_string();
            entries.push(Entry {
                name: out,
                size,
                packed: archive_size,
                is_dir: false,
                encrypted: false,
            });
        }
    }
    let total = entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    Ok(Listing {
        format: fmt,
        entries,
        total,
        encrypted,
        names_fixed,
        archive_size,
    })
}

// ---------------------------------------------------------------- חילוץ ובדיקה
#[derive(Debug, Clone)]
pub struct ExtractOpts {
    pub archive: PathBuf,
    pub dest: PathBuf,
    /// שמות הרשומות לחילוץ; None = הכל
    pub selected: Option<HashSet<String>>,
    pub password: Option<String>,
    pub overwrite: bool,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractReport {
    pub files: u64,
    pub bytes: u64,
    pub skipped_existing: u64,
    pub skipped_unsafe: u64,
}

struct Sink<'a> {
    dest: &'a Path,
    selected: Option<&'a HashSet<String>>,
    overwrite: bool,
    test_only: bool,
    cancel: &'a AtomicBool,
    report: ExtractReport,
    done: u64,
    total: u64,
}
impl<'a> Sink<'a> {
    fn wanted(&self, name: &str) -> bool {
        self.selected.map(|s| s.contains(name)).unwrap_or(true)
    }
    /// כותב רשומה אחת. `data` יכול להיות None לתיקייה.
    fn put(
        &mut self,
        name: &str,
        is_dir: bool,
        data: Option<&mut dyn Read>,
        progress: ProgressFn,
    ) -> Result<()> {
        check_cancel(self.cancel)?;
        let mut sink_only: Box<dyn Write> = Box::new(io::sink());
        if self.test_only {
            if let Some(d) = data {
                self.copy(d, &mut *sink_only, name, progress)?;
            }
            self.report.files += 1;
            return Ok(());
        }
        let Some(target) = safe_join(self.dest, name) else {
            self.report.skipped_unsafe += 1;
            if let Some(d) = data {
                io::copy(d, &mut io::sink())?;
            }
            return Ok(());
        };
        if is_dir {
            fs::create_dir_all(&target)?;
            return Ok(());
        }
        let Some(d) = data else { return Ok(()) };
        if target.exists() && !self.overwrite {
            self.report.skipped_existing += 1;
            io::copy(d, &mut io::sink())?;
            return Ok(());
        }
        if let Some(p) = target.parent() {
            fs::create_dir_all(p)?;
        }
        let tmp = target.with_file_name(format!(
            "{}.otzaria-tmp",
            target.file_name().unwrap().to_string_lossy()
        ));
        struct G(PathBuf, bool);
        impl Drop for G {
            fn drop(&mut self) {
                if !self.1 {
                    let _ = fs::remove_file(&self.0);
                }
            }
        }
        let mut g = G(tmp.clone(), false);
        let mut out = BufWriter::with_capacity(BUF, File::create(&tmp)?);
        let n = self.copy(d, &mut out, name, progress)?;
        out.flush()?;
        drop(out);
        if target.exists() {
            fs::remove_file(&target)?;
        }
        fs::rename(&tmp, &target)?;
        g.1 = true;
        self.report.files += 1;
        self.report.bytes += n;
        Ok(())
    }
    fn copy(
        &mut self,
        r: &mut dyn Read,
        w: &mut dyn Write,
        name: &str,
        progress: ProgressFn,
    ) -> Result<u64> {
        let mut buf = vec![0u8; BUF];
        let mut n = 0u64;
        loop {
            check_cancel(self.cancel)?;
            let k = r.read(&mut buf).map_err(|e| Error::Msg(format!("{e}")))?;
            if k == 0 {
                break;
            }
            w.write_all(&buf[..k])?;
            n += k as u64;
            self.done += k as u64;
            progress(Progress {
                done: self.done,
                total: self.total,
                current: name.to_string(),
            });
        }
        Ok(n)
    }
}

fn run_extract(
    opts: &ExtractOpts,
    test_only: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ExtractReport> {
    let listing = list(&opts.archive, opts.password.as_deref(), cancel)?;
    let fmt = listing.format;
    let total: u64 = listing
        .entries
        .iter()
        .filter(|e| {
            !e.is_dir
                && opts
                    .selected
                    .as_ref()
                    .map(|s| s.contains(&e.name))
                    .unwrap_or(true)
        })
        .map(|e| e.size)
        .sum();
    if !test_only {
        fs::create_dir_all(&opts.dest)?;
        if let Ok(free) = fs2::available_space(&opts.dest) {
            if free < total + (32 << 20) {
                return msg(format!(
                    "אין מספיק מקום פנוי ביעד: נדרשים {} ופנויים {}",
                    human(total),
                    human(free)
                ));
            }
        }
    }
    let mut sink = Sink {
        dest: &opts.dest,
        selected: opts.selected.as_ref(),
        overwrite: opts.overwrite,
        test_only,
        cancel,
        report: ExtractReport::default(),
        done: 0,
        total,
    };
    match fmt {
        Format::Zip => {
            let (r, _) = open_source(&opts.archive)?;
            let mut z = zip::ZipArchive::new(r).map_err(map_zip_err)?;
            for i in 0..z.len() {
                let (name, is_dir, want) = {
                    let f = z.by_index_raw(i).map_err(map_zip_err)?;
                    let (name, _) = decode_legacy_name(f.name_raw());
                    let want = sink.wanted(&name);
                    (name, f.is_dir(), want)
                };
                if !want {
                    continue;
                }
                // בלי סיסמה: by_index מחזיר "נדרשת סיסמה" אם הרשומה מוצפנת
                let mut f = match opts.password.as_deref() {
                    Some(pw) => z.by_index_decrypt(i, pw.as_bytes()),
                    None => z.by_index(i),
                }
                .map_err(map_zip_err)?;
                if is_dir {
                    sink.put(&name, true, None, progress)?;
                } else {
                    sink.put(&name, false, Some(&mut f), progress)?;
                }
            }
        }
        Format::SevenZ => {
            let (r, _) = open_source(&opts.archive)?;
            let pw = sevenz_rust2::Password::from(opts.password.as_deref().unwrap_or(""));
            let mut rd = sevenz_rust2::SevenZReader::new(r, pw).map_err(map_7z_err)?;
            let mut err: Option<Error> = None;
            let res = rd.for_each_entries(|entry, reader| {
                let name = entry.name().to_string();
                if !sink.wanted(&name) {
                    io::copy(reader, &mut io::sink())?;
                    return Ok(true);
                }
                let r = if entry.is_directory() {
                    sink.put(&name, true, None, progress)
                } else {
                    sink.put(&name, false, Some(reader), progress)
                };
                match r {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        err = Some(e);
                        Ok(false)
                    }
                }
            });
            if let Some(e) = err {
                return Err(e);
            }
            res.map_err(map_7z_err)?;
        }
        Format::TarGz | Format::TarZst | Format::Tar => {
            let (r, _) = open_source(&opts.archive)?;
            let rd: Box<dyn Read> = match fmt {
                Format::TarGz => Box::new(flate2::read::GzDecoder::new(r)),
                Format::TarZst => Box::new(zstd::stream::read::Decoder::new(r)?),
                _ => Box::new(r),
            };
            let mut ar = tar::Archive::new(rd);
            for e in ar
                .entries()
                .map_err(|e| Error::Msg(format!("הארכיון פגום: {e}")))?
            {
                let mut e = e.map_err(|e| Error::Msg(format!("הארכיון פגום: {e}")))?;
                let t = e.header().entry_type();
                if !(t.is_file() || t.is_dir()) {
                    continue; // קישורים סימבוליים וקשיחים לא נוצרים, משיקולי אבטחה
                }
                let name = String::from_utf8_lossy(&e.path_bytes()).to_string();
                if !sink.wanted(&name) {
                    continue;
                }
                if t.is_dir() {
                    sink.put(&name, true, None, progress)?;
                } else {
                    sink.put(&name, false, Some(&mut e), progress)?;
                }
            }
        }
        Format::Zst => {
            let (r, name) = open_source(&opts.archive)?;
            let mut dec = zstd::stream::read::Decoder::new(r)?;
            let out = listing.entries[0].name.clone();
            let _ = name;
            sink.put(&out, false, Some(&mut dec), progress)?;
        }
    }
    Ok(sink.report)
}

pub fn extract(
    opts: &ExtractOpts,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ExtractReport> {
    run_extract(opts, false, cancel, progress)
}
/// קורא את כל הארכיון ומאמת סכומי ביקורת, בלי לכתוב קבצים.
pub fn test(
    archive: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ExtractReport> {
    let o = ExtractOpts {
        archive: archive.to_path_buf(),
        dest: PathBuf::new(),
        selected: None,
        password: password.map(|s| s.to_string()),
        overwrite: true,
    };
    run_extract(&o, true, cancel, progress)
}

pub fn human(n: u64) -> String {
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

// ---------------------------------------------------------------- יצירה
#[derive(Debug, Clone)]
pub struct CreateOpts {
    pub inputs: Vec<PathBuf>,
    /// התיקייה שבה ייווצר הארכיון
    pub out_dir: PathBuf,
    /// שם הארכיון בלי סיומת
    pub name: String,
    pub format: Format,
    pub level: i32,
    pub password: Option<String>,
    /// פיצול לחלקים (בבייטים), None = קובץ אחד
    pub split: Option<u64>,
    pub overwrite: bool,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateReport {
    pub output: PathBuf,
    pub parts: usize,
    pub input_size: u64,
    pub output_size: u64,
    pub files: u64,
}

struct Item {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
}

fn collect(inputs: &[PathBuf], exclude: &[PathBuf]) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for input in inputs {
        let base = input.parent().unwrap_or(Path::new(""));
        let meta =
            fs::metadata(input).map_err(|e| Error::Msg(format!("{}: {e}", input.display())))?;
        if meta.is_file() {
            let name = input.file_name().unwrap().to_string_lossy().to_string();
            items.push(Item {
                path: input.clone(),
                name,
                is_dir: false,
                size: meta.len(),
            });
            continue;
        }
        for e in walkdir::WalkDir::new(input)
            .follow_links(false)
            .sort_by_file_name()
        {
            let e = e.map_err(|e| Error::Msg(e.to_string()))?;
            let p = e.path();
            if exclude.iter().any(|x| x == p) {
                continue;
            }
            let ft = e.file_type();
            if ft.is_symlink() {
                continue;
            }
            let rel = p.strip_prefix(base).unwrap_or(p);
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            if ft.is_dir() {
                items.push(Item {
                    path: p.to_path_buf(),
                    name: format!("{name}/"),
                    is_dir: true,
                    size: 0,
                });
            } else if ft.is_file() {
                items.push(Item {
                    path: p.to_path_buf(),
                    name,
                    is_dir: false,
                    size: e.metadata().map(|m| m.len()).unwrap_or(0),
                });
            }
        }
    }
    Ok(items)
}

struct Counting<'a, R> {
    inner: R,
    done: &'a mut u64,
    total: u64,
    name: &'a str,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(Progress),
}
impl<'a, R: Read> Read for Counting<'a, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        (self.progress)(Progress {
            done: *self.done,
            total: self.total,
            current: self.name.to_string(),
        });
        Ok(n)
    }
}

struct TempGuard(PathBuf, bool);
impl Drop for TempGuard {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn io_or_cancel(e: io::Error, cancel: &AtomicBool) -> Error {
    if cancel.load(Ordering::Relaxed) {
        Error::Cancelled
    } else {
        Error::Io(e)
    }
}

pub fn create(
    opts: &CreateOpts,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<CreateReport> {
    if opts.inputs.is_empty() {
        return msg("לא נבחרו קבצים");
    }
    if opts.name.trim().is_empty()
        || opts
            .name
            .contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return msg("שם הארכיון אינו תקין");
    }
    if opts
        .password
        .as_deref()
        .map(|p| !p.is_empty())
        .unwrap_or(false)
        && !opts.format.supports_password()
    {
        return msg("הפורמט הזה אינו תומך בסיסמה");
    }
    fs::create_dir_all(&opts.out_dir)?;
    let final_name = format!("{}.{}", opts.name, opts.format.ext());
    let final_path = opts.out_dir.join(&final_name);
    let tmp_path = opts.out_dir.join(format!("{final_name}.creating"));
    let exists = final_path.exists()
        || opts.split.is_some() && opts.out_dir.join(format!("{final_name}.part-000")).exists();
    if exists && !opts.overwrite {
        return msg(format!("הקובץ {final_name} כבר קיים ביעד"));
    }
    let exclude = vec![final_path.clone(), tmp_path.clone()];
    let items = collect(&opts.inputs, &exclude)?;
    let files = items.iter().filter(|i| !i.is_dir).count() as u64;
    let total: u64 = items.iter().map(|i| i.size).sum();
    if opts.format == Format::Zst && (items.len() != 1 || items[0].is_dir) {
        return msg("הפורמט zst מיועד לקובץ בודד. לדחיסת כמה קבצים בחר tar.zst, zip או 7z");
    }
    if let Ok(free) = fs2::available_space(&opts.out_dir) {
        // הערכה שמרנית: גודל הדחוס לא עולה על המקור (ועם פיצול נדרש מקום כפול רגעית)
        let need = if opts.split.is_some() {
            total.saturating_mul(2)
        } else {
            total
        };
        if free < need / 2 + (32 << 20) && free < need {
            return msg(format!(
                "ייתכן שאין מספיק מקום ביעד: גודל המקור {} ופנוי {}",
                human(total),
                human(free)
            ));
        }
    }
    let mut guard = TempGuard(tmp_path.clone(), false);
    let mut done = 0u64;
    let level = opts.level;
    let pw = opts.password.as_deref().filter(|p| !p.is_empty());

    let outfile = File::create(&tmp_path)?;
    match opts.format {
        Format::Zip => {
            let mut zw = zip::ZipWriter::new(BufWriter::with_capacity(BUF, outfile));
            for it in &items {
                check_cancel(cancel)?;
                let mut o = zip::write::SimpleFileOptions::default()
                    .compression_method(if level == 0 {
                        zip::CompressionMethod::Stored
                    } else {
                        zip::CompressionMethod::Deflated
                    })
                    .compression_level(if level == 0 { None } else { Some(level as i64) })
                    .large_file(it.size >= 0xFFFF_FFFF);
                if let Ok(m) = fs::metadata(&it.path).and_then(|m| m.modified()) {
                    if let Ok(dt) = zip::DateTime::try_from(time::OffsetDateTime::from(m)) {
                        o = o.last_modified_time(dt);
                    }
                }
                let o = match pw {
                    Some(p) => o.with_aes_encryption(zip::AesMode::Aes256, p),
                    None => o,
                };
                if it.is_dir {
                    zw.add_directory(it.name.clone(), o).map_err(map_zip_err)?;
                } else {
                    zw.start_file(it.name.clone(), o).map_err(map_zip_err)?;
                    let f = File::open(&it.path)?;
                    let mut c = Counting {
                        inner: f,
                        done: &mut done,
                        total,
                        name: &it.name,
                        cancel,
                        progress,
                    };
                    io::copy(&mut c, &mut zw).map_err(|e| io_or_cancel(e, cancel))?;
                }
            }
            let mut w = zw.finish().map_err(map_zip_err)?;
            w.flush()?;
        }
        Format::SevenZ => {
            let mut sz = sevenz_rust2::SevenZWriter::new(outfile).map_err(map_7z_err)?;
            let compress: sevenz_rust2::SevenZMethodConfiguration = if level == 0 {
                sevenz_rust2::SevenZMethodConfiguration::new(sevenz_rust2::SevenZMethod::COPY)
            } else {
                sevenz_rust2::lzma::LZMA2Options::with_preset(level as u32).into()
            };
            let methods = match pw {
                Some(p) => vec![
                    sevenz_rust2::AesEncoderOptions::new(sevenz_rust2::Password::from(p)).into(),
                    compress,
                ],
                None => vec![compress],
            };
            sz.set_content_methods(methods);
            for it in &items {
                check_cancel(cancel)?;
                let mut entry = sevenz_rust2::SevenZArchiveEntry::from_path(
                    &it.path,
                    it.name.trim_end_matches('/').to_string(),
                );
                if it.is_dir || it.size == 0 {
                    // עקיפה לבאג בספרייה sevenz-rust2 0.13.2: ב-write_file_anti_items התנאי הפוך, והיא מסמנת כ"אנטי-פריט"
                    // (מחיקה) בדיוק את הרשומות ש-is_anti_item שלהן false. לכן 7-Zip מדלג על קבצים ותיקיות ריקים.
                    // הגרסה מקובעת ב-Cargo.toml, ובדיקת interop מוודאת שהרשומות הריקות אכן מחולצות ב-7-Zip אמיתי.
                    entry.is_anti_item = true;
                    // תיקיות וקבצים ריקים אינם מכילים זרם נתונים
                    sz.push_archive_entry::<File>(entry, None)
                        .map_err(map_7z_err)?;
                } else {
                    let f = File::open(&it.path)?;
                    let c = Counting {
                        inner: f,
                        done: &mut done,
                        total,
                        name: &it.name,
                        cancel,
                        progress,
                    };
                    sz.push_archive_entry(entry, Some(c)).map_err(|e| {
                        if cancel.load(Ordering::Relaxed) {
                            Error::Cancelled
                        } else {
                            map_7z_err(e)
                        }
                    })?;
                }
            }
            sz.finish()?;
        }
        Format::TarGz | Format::TarZst => {
            let w = BufWriter::with_capacity(BUF, outfile);
            let enc: Box<dyn Write> = if opts.format == Format::TarGz {
                Box::new(flate2::write::GzEncoder::new(
                    w,
                    flate2::Compression::new(level.clamp(1, 9) as u32),
                ))
            } else {
                let mut e = zstd::stream::write::Encoder::new(w, level.clamp(1, 22))?;
                e.include_checksum(true)?;
                let workers = std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(1)
                    .clamp(1, 16);
                e.multithread(workers)?;
                Box::new(e.auto_finish())
            };
            let mut tb = tar::Builder::new(enc);
            tb.follow_symlinks(false);
            for it in &items {
                check_cancel(cancel)?;
                let meta = fs::metadata(&it.path)?;
                let mut h = tar::Header::new_gnu();
                h.set_metadata(&meta);
                if it.is_dir {
                    h.set_size(0);
                    tb.append_data(&mut h, it.name.trim_end_matches('/'), io::empty())?;
                } else {
                    let f = File::open(&it.path)?;
                    let c = Counting {
                        inner: f,
                        done: &mut done,
                        total,
                        name: &it.name,
                        cancel,
                        progress,
                    };
                    tb.append_data(&mut h, &it.name, c)
                        .map_err(|e| io_or_cancel(e, cancel))?;
                }
            }
            let mut inner = tb.into_inner()?;
            inner.flush()?;
            drop(inner);
        }
        Format::Zst => {
            let it = &items[0];
            let w = BufWriter::with_capacity(BUF, outfile);
            let mut e = zstd::stream::write::Encoder::new(w, level.clamp(1, 22))?;
            e.include_checksum(true)?;
            e.include_contentsize(true)?;
            e.set_pledged_src_size(Some(it.size))?;
            let workers = std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1)
                .clamp(1, 16);
            e.multithread(workers)?;
            let f = File::open(&it.path)?;
            let mut c = Counting {
                inner: f,
                done: &mut done,
                total,
                name: &it.name,
                cancel,
                progress,
            };
            io::copy(&mut c, &mut e).map_err(|e| io_or_cancel(e, cancel))?;
            let mut w = e.finish()?;
            w.flush()?;
        }
        Format::Tar => return msg("יצירת tar רגיל אינה נתמכת"),
    }
    check_cancel(cancel)?;
    let size = fs::metadata(&tmp_path)?.len();

    // פיצול לחלקים בפורמט של אוצריא, או שינוי שם סופי
    let report = if let Some(part) = opts.split.filter(|p| *p > 0 && *p < size) {
        let n = split_file(
            &tmp_path,
            &opts.out_dir,
            &final_name,
            part,
            opts.overwrite,
            cancel,
        )?;
        fs::remove_file(&tmp_path)?;
        guard.1 = true;
        CreateReport {
            output: opts.out_dir.join(format!("{final_name}.part-000")),
            parts: n,
            input_size: total,
            output_size: size,
            files,
        }
    } else {
        if final_path.exists() {
            fs::remove_file(&final_path)?;
        }
        fs::rename(&tmp_path, &final_path)?;
        guard.1 = true;
        CreateReport {
            output: final_path,
            parts: 1,
            input_size: total,
            output_size: size,
            files,
        }
    };
    Ok(report)
}

// ---------------------------------------------------------------- פיצול (אותו פורמט כמו ב-SeforimLibrary)
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestOut {
    schema_version: u32,
    archive: String,
    size: u64,
    sha256: String,
    part_size_limit: u64,
    parts: Vec<PartOut>,
}
#[derive(Serialize)]
struct PartOut {
    name: String,
    size: u64,
    sha256: String,
}

pub fn split_file(
    src: &Path,
    out_dir: &Path,
    archive_name: &str,
    part_size: u64,
    overwrite: bool,
    cancel: &AtomicBool,
) -> Result<usize> {
    let mut input = BufReader::with_capacity(BUF, File::open(src)?);
    let total = fs::metadata(src)?.len();
    let mut whole = Sha256::new();
    let mut parts = Vec::new();
    let mut written: Vec<PathBuf> = Vec::new();
    let result: Result<()> = (|| {
        let mut remaining = total;
        let mut idx = 0usize;
        let mut buf = vec![0u8; BUF];
        while remaining > 0 {
            let name = format!("{archive_name}.part-{idx:03}");
            let path = out_dir.join(&name);
            if path.exists() && !overwrite {
                return msg(format!("הקובץ {name} כבר קיים ביעד"));
            }
            let mut out = BufWriter::with_capacity(BUF, File::create(&path)?);
            written.push(path);
            let mut h = Sha256::new();
            let mut size = 0u64;
            while size < part_size && remaining > 0 {
                check_cancel(cancel)?;
                let want = ((part_size - size).min(remaining) as usize).min(buf.len());
                let n = input.read(&mut buf[..want])?;
                if n == 0 {
                    return msg("הקובץ נקטע במהלך הפיצול");
                }
                h.update(&buf[..n]);
                whole.update(&buf[..n]);
                out.write_all(&buf[..n])?;
                size += n as u64;
                remaining -= n as u64;
            }
            out.flush()?;
            parts.push(PartOut {
                name,
                size,
                sha256: hex(&h.finalize()),
            });
            idx += 1;
        }
        Ok(())
    })();
    if let Err(e) = result {
        for p in &written {
            let _ = fs::remove_file(p);
        }
        return Err(e);
    }
    let m = ManifestOut {
        schema_version: 1,
        archive: archive_name.to_string(),
        size: total,
        sha256: hex(&whole.finalize()),
        part_size_limit: part_size,
        parts,
    };
    fs::write(
        out_dir.join(format!("{archive_name}.manifest.json")),
        serde_json::to_vec_pretty(&m).unwrap(),
    )?;
    Ok(m.parts.len())
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_serializes_to_the_same_id_the_ui_uses() {
        for f in [
            Format::Zip,
            Format::SevenZ,
            Format::TarGz,
            Format::TarZst,
            Format::Zst,
            Format::Tar,
        ] {
            assert_eq!(
                serde_json::to_string(&f).unwrap(),
                format!("\"{}\"", f.id())
            );
            if f != Format::Tar {
                assert_eq!(Format::from_id(f.id()), Some(f));
            }
        }
    }
}
