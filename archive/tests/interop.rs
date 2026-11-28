use archive_core::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--help").output().is_ok() || Command::new(tool).output().is_ok()
}
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("arc-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .collect()
}
/// עץ בדיקה עם עברית, תיקיות מקוננות, תיקייה ריקה, קובץ דחיס ואחד אקראי
fn make_tree(root: &Path) -> PathBuf {
    let t = root.join("תיקיית בדיקה");
    fs::create_dir_all(t.join("תת תיקייה/עמוק")).unwrap();
    fs::create_dir_all(t.join("ריקה")).unwrap();
    fs::write(t.join("ספר בדיקה.txt"), "שלום עולם\n".repeat(50_000)).unwrap();
    fs::write(t.join("תת תיקייה/data.bin"), noise(200_000, 7)).unwrap();
    fs::write(t.join("תת תיקייה/עמוק/a.txt"), "abc").unwrap();
    fs::write(t.join("empty.txt"), "").unwrap();
    t
}
/// נתיב -> (גודל, SHA-256) או None לתיקייה; כדי שכשל יציג הבדל קריא ולא את תוכן הקבצים
fn snapshot(root: &Path) -> BTreeMap<String, Option<(usize, String)>> {
    use sha2::{Digest, Sha256};
    let mut m = BTreeMap::new();
    for e in walk(root) {
        let rel = e
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        m.insert(
            rel,
            if e.is_dir() {
                None
            } else {
                let b = fs::read(&e).unwrap();
                let h: String = Sha256::digest(&b)
                    .iter()
                    .take(6)
                    .map(|x| format!("{x:02x}"))
                    .collect();
                Some((b.len(), h))
            },
        );
    }
    m
}
fn walk(p: &Path) -> Vec<PathBuf> {
    let mut v = vec![];
    for e in fs::read_dir(p).unwrap() {
        let e = e.unwrap().path();
        v.push(e.clone());
        if e.is_dir() {
            v.extend(walk(&e));
        }
    }
    v
}
fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}
fn mk(
    inputs: Vec<PathBuf>,
    out: &Path,
    name: &str,
    format: Format,
    level: i32,
    password: Option<&str>,
) -> CreateOpts {
    CreateOpts {
        inputs,
        out_dir: out.to_path_buf(),
        name: name.into(),
        format,
        level,
        password: password.map(|s| s.into()),
        split: None,
        overwrite: true,
    }
}
fn extract_all(archive: &Path, dest: &Path, pw: Option<&str>) -> Result<ExtractReport> {
    extract(
        &ExtractOpts {
            archive: archive.into(),
            dest: dest.into(),
            selected: None,
            password: pw.map(|s| s.into()),
            overwrite: true,
        },
        &no_cancel(),
        &mut |_| {},
    )
}

#[test]
fn our_archives_open_in_real_tools_and_back() {
    if !have("7z") {
        eprintln!("skip: no 7z");
        return;
    }
    let root = tmp("rt");
    let tree = make_tree(&root);
    let want = snapshot(&root);
    for (fmt, level) in [
        (Format::Zip, 0),
        (Format::Zip, 6),
        (Format::Zip, 9),
        (Format::SevenZ, 0),
        (Format::SevenZ, 5),
        (Format::TarGz, 6),
    ] {
        let out = tmp(&format!("o-{}-{level}", fmt.id()));
        let r = create(
            &mk(vec![tree.clone()], &out, "arch", fmt, level, None),
            &no_cancel(),
            &mut |_| {},
        )
        .unwrap();
        // 1. כלי חיצוני בודק ומחלץ
        let ex = tmp(&format!("x-{}-{level}", fmt.id()));
        let st = Command::new("7z")
            .args(["x", "-y"])
            .arg(format!("-o{}", ex.display()))
            .arg(&r.output)
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "7z failed on {} L{level}: {}",
            fmt.id(),
            String::from_utf8_lossy(&st.stdout)
        );
        let mut got = snapshot(&ex);
        if matches!(fmt, Format::TarGz) {
            // 7z מחלץ שכבה אחת: gz -> tar. מחלצים גם את ה-tar
            let tarf = fs::read_dir(&ex).unwrap().next().unwrap().unwrap().path();
            let ex2 = tmp(&format!("x2-{}-{level}", fmt.id()));
            assert!(Command::new("7z")
                .args(["x", "-y"])
                .arg(format!("-o{}", ex2.display()))
                .arg(&tarf)
                .status()
                .unwrap()
                .success());
            got = snapshot(&ex2);
        }
        assert_eq!(
            got,
            want,
            "external extract mismatch for {} L{level}",
            fmt.id()
        );
        // 2. החילוץ שלנו
        let ours = tmp(&format!("ours-{}-{level}", fmt.id()));
        let rep = extract_all(&r.output, &ours, None).unwrap();
        assert_eq!(
            snapshot(&ours),
            want,
            "our extract mismatch for {} L{level}",
            fmt.id()
        );
        assert_eq!(rep.skipped_unsafe, 0);
        // 3. בדיקת שלמות
        test(&r.output, None, &no_cancel(), &mut |_| {}).unwrap();
        assert!(!out.join("arch.zip.creating").exists());
    }
}

#[test]
fn tar_formats_open_with_system_tar() {
    // ב-Windows ה-tar שבסביבת הבדיקה (Git Bash) משבש שמות בעברית בחילוץ. זו בעיה בכלי החיצוני ולא בארכיון.
    if cfg!(windows) {
        return;
    }
    let root = tmp("tar");
    let tree = make_tree(&root);
    let want = snapshot(&root);
    for (fmt, flag) in [(Format::TarGz, "-xzf"), (Format::TarZst, "--zstd")] {
        let out = tmp(&format!("tar-o-{}", fmt.id()));
        let r = create(
            &mk(vec![tree.clone()], &out, "a", fmt, 3, None),
            &no_cancel(),
            &mut |_| {},
        )
        .unwrap();
        let ex = tmp(&format!("tar-x-{}", fmt.id()));
        let mut c = Command::new("tar");
        if flag == "--zstd" {
            c.args(["--zstd", "-xf"]);
        } else {
            c.arg(flag);
        }
        let s = c.arg(&r.output).arg("-C").arg(&ex).status();
        if s.map(|s| !s.success()).unwrap_or(true) {
            eprintln!("skip: tar {flag} unavailable");
            continue;
        }
        assert_eq!(snapshot(&ex), want, "{}", fmt.id());
    }
}

#[test]
fn passwords_zip_and_7z_interop() {
    // 7-Zip ב-Windows ממיר סיסמת zip לא לועזית לקידוד אחר, ולכן שם משווים מול 7-Zip עם סיסמה לועזית.
    // סיסמה בעברית נבדקת מול 7-Zip ב-Linux, ובבדיקה נפרדת (הלוך-חזור בכלי עצמו) בכל מערכת.
    let pw = if cfg!(windows) {
        "Pass-123"
    } else {
        "סיסמה-123"
    };
    if !have("7z") {
        return;
    }
    let root = tmp("pw");
    let tree = make_tree(&root);
    let want = snapshot(&root);
    for fmt in [Format::Zip, Format::SevenZ] {
        let out = tmp(&format!("pw-o-{}", fmt.id()));
        let r = create(
            &mk(vec![tree.clone()], &out, "sec", fmt, 5, Some(pw)),
            &no_cancel(),
            &mut |_| {},
        )
        .unwrap();
        // 7z חיצוני עם הסיסמה
        let ex = tmp(&format!("pw-x-{}", fmt.id()));
        let s = Command::new("7z")
            .args(["x", "-y", &format!("-p{pw}")])
            .arg(format!("-o{}", ex.display()))
            .arg(&r.output)
            .output()
            .unwrap();
        assert!(
            s.status.success(),
            "{}: {}",
            fmt.id(),
            String::from_utf8_lossy(&s.stdout)
        );
        assert_eq!(snapshot(&ex), want);
        // החילוץ שלנו: בלי סיסמה, סיסמה שגויה, וסיסמה נכונה
        let d = tmp(&format!("pw-d-{}", fmt.id()));
        match extract_all(&r.output, &d, None) {
            Err(Error::PasswordRequired) => {}
            other => panic!(
                "{}: expected PasswordRequired, got {:?}",
                fmt.id(),
                other.map(|_| ())
            ),
        }
        match extract_all(&r.output, &d, Some("שגויה")) {
            Err(Error::WrongPassword) => {}
            other => panic!(
                "{}: expected WrongPassword, got {:?}",
                fmt.id(),
                other.map(|_| ())
            ),
        }
        extract_all(&r.output, &d, Some(pw)).unwrap();
        assert_eq!(snapshot(&d), want);
    }
}

#[test]
fn foreign_archives_open_in_ours() {
    if !have("7z") || !have("zip") {
        return;
    }
    let root = tmp("fo");
    make_tree(&root);
    let want = snapshot(&root);
    let out = tmp("fo-out");
    // zip של Info-ZIP, 7z רגיל, 7z עם כותרת מוצפנת
    assert!(Command::new("zip")
        .current_dir(&root)
        .args(["-r", "-q"])
        .arg(out.join("z.zip"))
        .arg("תיקיית בדיקה")
        .status()
        .unwrap()
        .success());
    assert!(Command::new("7z")
        .current_dir(&root)
        .args(["a", "-y", "-bso0"])
        .arg(out.join("s.7z"))
        .arg("תיקיית בדיקה")
        .status()
        .unwrap()
        .success());
    assert!(Command::new("7z")
        .current_dir(&root)
        .args(["a", "-y", "-bso0", "-pTopSecret", "-mhe=on"])
        .arg(out.join("e.7z"))
        .arg("תיקיית בדיקה")
        .status()
        .unwrap()
        .success());
    assert!(Command::new("7z")
        .current_dir(&root)
        .args(["a", "-y", "-bso0", "-tzip", "-pZipPw", "-mem=AES256"])
        .arg(out.join("e.zip"))
        .arg("תיקיית בדיקה")
        .status()
        .unwrap()
        .success());
    for (f, pw) in [
        ("z.zip", None),
        ("s.7z", None),
        ("e.7z", Some("TopSecret")),
        ("e.zip", Some("ZipPw")),
    ] {
        let d = tmp(&format!("fo-d-{f}"));
        let r = extract_all(&out.join(f), &d, pw);
        let r = match (r, pw) {
            (Err(Error::PasswordRequired), Some(_)) => {
                panic!("{f}: password should have been accepted")
            }
            (r, _) => r.unwrap_or_else(|e| panic!("{f}: {e}")),
        };
        assert_eq!(snapshot(&d), want, "{f}");
        assert_eq!(r.skipped_unsafe, 0);
    }
    // ארכיון עם כותרת מוצפנת ללא סיסמה
    assert!(
        matches!(
            list(&out.join("e.7z"), None, &no_cancel()),
            Err(Error::PasswordRequired)
        ),
        "encrypted 7z header w/o password"
    );
}

#[test]
fn legacy_hebrew_zip_names_are_repaired() {
    let d = tmp("heb");
    // בונים zip בפייתון עם שם ASCII, ואז מחליפים את הבייטים בקידוד DOS-862 ובקידוד Windows-1255
    let script = r#"
import zipfile, sys
for tag, raw in (("dos", bytes([0x80+i for i in (0,1,2,3)])), ("win", bytes([0xE0,0xE1,0xE2,0xE3]))):
    name = "XXXX.txt"
    with zipfile.ZipFile(sys.argv[1]+"/"+tag+".zip","w") as z: z.writestr(name,"hello")
    b = open(sys.argv[1]+"/"+tag+".zip","rb").read().replace(b"XXXX.txt", raw+b".txt")
    open(sys.argv[1]+"/"+tag+".zip","wb").write(b)
"#;
    let made = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&d)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !made {
        return;
    }
    for tag in ["dos", "win"] {
        let l = list(&d.join(format!("{tag}.zip")), None, &no_cancel()).unwrap();
        assert!(l.names_fixed);
        assert_eq!(l.entries[0].name, "אבגד.txt", "{tag}");
    }
}

#[test]
fn zip_slip_and_unsafe_names_never_escape() {
    let d = tmp("slip");
    let script = r#"
import zipfile, sys
with zipfile.ZipFile(sys.argv[1]+"/evil.zip","w") as z:
    z.writestr("../escaped.txt","x"); z.writestr("..\\escaped2.txt","x"); z.writestr("/abs/escaped3.txt","x")
    z.writestr("C:/win/escaped4.txt","x"); z.writestr("ok/fine.txt","fine"); z.writestr("a/../../escaped5.txt","x")
"#;
    if !Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&d)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return;
    }
    let dest = d.join("dest");
    let rep = extract_all(&d.join("evil.zip"), &dest, None).unwrap();
    assert!(dest.join("ok/fine.txt").exists());
    assert!(
        rep.skipped_unsafe >= 4,
        "skipped_unsafe={}",
        rep.skipped_unsafe
    );
    for bad in [
        "escaped.txt",
        "escaped2.txt",
        "escaped3.txt",
        "escaped4.txt",
        "escaped5.txt",
    ] {
        assert!(
            !d.join(bad).exists() && !d.parent().unwrap().join(bad).exists(),
            "{bad} escaped"
        );
    }
    // ולא נוצר שום דבר מחוץ ליעד חוץ מהארכיון עצמו
    let others: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        others
            .iter()
            .filter(|n| *n != "evil.zip" && *n != "dest")
            .count(),
        0,
        "{others:?}"
    );
}

#[test]
fn split_creates_atomic_parts_that_open_directly() {
    let root = tmp("sp");
    let tree = make_tree(&root);
    let want = snapshot(&root);
    for fmt in [Format::Zip, Format::SevenZ, Format::TarZst] {
        let out = tmp(&format!("sp-o-{}", fmt.id()));
        let mut o = mk(vec![tree.clone()], &out, "big", fmt, 1, None);
        // ללא דחיסה (או רמה 1 ב-zstd), כדי שהארכיון יהיה גדול מספיק לכמה חלקים
        o.level = if fmt == Format::TarZst { 1 } else { 0 };
        o.split = Some(60_000);
        let r = create(&o, &no_cancel(), &mut |_| {}).unwrap();
        assert!(r.parts >= 3, "{} parts={}", fmt.id(), r.parts);
        assert!(out.join(format!("big.{}.manifest.json", fmt.id())).exists());
        assert!(
            !out.join(format!("big.{}", fmt.id())).exists(),
            "השלם לא אמור להישאר"
        );
        // פתיחה ישירה מחלקים (ללא הרכבה)
        let first = out.join(format!("big.{}.part-000", fmt.id()));
        let l = list(&first, None, &no_cancel()).unwrap();
        assert_eq!(l.format, fmt);
        let d = tmp(&format!("sp-d-{}", fmt.id()));
        extract_all(&first, &d, None).unwrap();
        assert_eq!(snapshot(&d), want, "{}", fmt.id());
        // והרכבה בכלי הקיים מחזירה בדיוק את הקובץ
        let sets = joiner_check(&out, &format!("big.{}", fmt.id()));
        assert!(sets);
    }
}
/// בודק שהמניפסט תקין לפי אותה סכמה שהכלי להרכבה מצפה לה
fn joiner_check(dir: &Path, archive: &str) -> bool {
    let m: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join(format!("{archive}.manifest.json"))).unwrap())
            .unwrap();
    assert_eq!(m["schemaVersion"], 1);
    assert_eq!(m["archive"], archive);
    let mut all = Vec::new();
    for p in m["parts"].as_array().unwrap() {
        let b = fs::read(dir.join(p["name"].as_str().unwrap())).unwrap();
        assert_eq!(b.len() as u64, p["size"].as_u64().unwrap());
        all.extend(b);
    }
    all.len() as u64 == m["size"].as_u64().unwrap()
}

#[test]
fn selection_overwrite_cancel_and_levels() {
    let root = tmp("sel");
    let tree = make_tree(&root);
    let out = tmp("sel-o");
    let r = create(
        &mk(vec![tree.clone()], &out, "a", Format::Zip, 6, None),
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    // חילוץ נבחרים בלבד
    let d = tmp("sel-d");
    let mut sel = std::collections::HashSet::new();
    sel.insert("תיקיית בדיקה/תת תיקייה/עמוק/a.txt".to_string());
    let rep = extract(
        &ExtractOpts {
            archive: r.output.clone(),
            dest: d.clone(),
            selected: Some(sel),
            password: None,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep.files, 1);
    assert_eq!(
        fs::read_to_string(d.join("תיקיית בדיקה/תת תיקייה/עמוק/a.txt")).unwrap(),
        "abc"
    );
    // אין דריסה כברירת מחדל
    fs::write(d.join("תיקיית בדיקה/תת תיקייה/עמוק/a.txt"), "LOCAL").unwrap();
    let mut sel = std::collections::HashSet::new();
    sel.insert("תיקיית בדיקה/תת תיקייה/עמוק/a.txt".to_string());
    let rep = extract(
        &ExtractOpts {
            archive: r.output.clone(),
            dest: d.clone(),
            selected: Some(sel),
            password: None,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep.skipped_existing, 1);
    assert_eq!(
        fs::read_to_string(d.join("תיקיית בדיקה/תת תיקייה/עמוק/a.txt")).unwrap(),
        "LOCAL"
    );
    // ביטול באמצע יצירה לא משאיר קבצים
    let cancel = AtomicBool::new(false);
    let out2 = tmp("sel-cancel");
    let mut n = 0;
    let res = create(
        &mk(vec![tree.clone()], &out2, "c", Format::SevenZ, 1, None),
        &cancel,
        &mut |_| {
            n += 1;
            if n > 3 {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        },
    );
    assert!(
        matches!(res, Err(Error::Cancelled)),
        "{:?}",
        res.map(|_| ())
    );
    assert_eq!(
        fs::read_dir(&out2).unwrap().count(),
        0,
        "נשארו קבצים אחרי ביטול"
    );
    // רשימות הרמות
    for f in [
        Format::Zip,
        Format::SevenZ,
        Format::TarGz,
        Format::TarZst,
        Format::Zst,
    ] {
        let (v, def) = levels(f);
        assert!(v.iter().any(|l| l.level == def), "{}", f.id());
    }
    assert_eq!(levels(Format::TarZst).0.len(), 22);
}

#[test]
fn single_zst_matches_zstd_cli_at_library_level() {
    // שימור של דרישת הספרייה: zst ברמה 19 זהה בייט-לבייט ל-zstd -19
    if Command::new("zstd").arg("--version").output().is_err() {
        return;
    }
    let d = tmp("zst");
    let data: Vec<u8> = (0..3_000_000u32).map(|i| ((i / 13) % 251) as u8).collect();
    fs::write(d.join("x.db"), &data).unwrap();
    let r = create(
        &mk(vec![d.join("x.db")], &d, "x.db", Format::Zst, 19, None),
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    let refp = d.join("ref.zst");
    assert!(Command::new("zstd")
        .args(["-19", "-q", "-f", "-o"])
        .arg(&refp)
        .arg(d.join("x.db"))
        .status()
        .unwrap()
        .success());
    assert_eq!(
        fs::read(&r.output).unwrap(),
        fs::read(&refp).unwrap(),
        "הפלט שונה מ-zstd -19"
    );
    // ופתיחה חזרה
    let ex = tmp("zst-x");
    extract_all(&r.output, &ex, None).unwrap();
    assert_eq!(fs::read(ex.join("x.db")).unwrap(), data);
}

#[test]
fn hebrew_password_roundtrip_in_our_own_code() {
    let root = tmp("hpw");
    let tree = make_tree(&root);
    let want = snapshot(&root);
    for fmt in [Format::Zip, Format::SevenZ] {
        let out = tmp(&format!("hpw-o-{}", fmt.id()));
        let r = create(
            &mk(vec![tree.clone()], &out, "h", fmt, 5, Some("שלום-עולם-123")),
            &no_cancel(),
            &mut |_| {},
        )
        .unwrap();
        let d = tmp(&format!("hpw-d-{}", fmt.id()));
        assert!(matches!(
            extract_all(&r.output, &d, Some("שלום-עולם-124")),
            Err(Error::WrongPassword)
        ));
        extract_all(&r.output, &d, Some("שלום-עולם-123")).unwrap();
        assert_eq!(snapshot(&d), want, "{}", fmt.id());
    }
}
