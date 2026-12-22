use rusqlite::Connection;
use seforim_db::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sdb-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}
fn sha(p: &Path) -> String {
    Sha256::digest(fs::read(p).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// בונה DB קטן בסכמה 7 האמיתית (schema7.sql), עם שורות דחוסות במילון כמו בספרייה
fn make_db(dir: &Path, schema_version: &str) -> PathBuf {
    let path = dir.join("seforim-test.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    conn.execute_batch(include_str!("schema7.sql")).unwrap();
    conn.execute_batch(
        "CREATE TABLE zstd_dict (id INTEGER PRIMARY KEY NOT NULL, dict BLOB NOT NULL);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schema_meta(key,value) VALUES ('db_version','1'),('db_schema_version',?1)",
        [schema_version],
    )
    .unwrap();

    // מילון zstd מאומן על טקסט דומה
    let words = [
        "בראשית",
        "ברא",
        "אלהים",
        "את",
        "השמים",
        "ואת",
        "הארץ",
        "והארץ",
        "היתה",
        "תהו",
        "ובהו",
        "וחשך",
        "על",
        "פני",
        "תהום",
        "ורוח",
        "מרחפת",
        "מים",
        "ויאמר",
        "אור",
        "ויהי",
    ];
    let mut samples: Vec<Vec<u8>> = Vec::new();
    for i in 0..4000usize {
        let mut s = String::from("<b>");
        for k in 0..(6 + i % 7) {
            s.push_str(words[(i * 7 + k * 3) % words.len()]);
            s.push(' ');
        }
        s.push_str("</b>");
        samples.push(s.into_bytes());
    }
    let dict = zstd::dict::from_samples(&samples, 8192).unwrap();
    let dict_id = zstd::zstd_safe::get_dict_id_from_dict(&dict).unwrap().get();
    conn.execute(
        "INSERT INTO zstd_dict(id, dict) VALUES (?1, ?2)",
        rusqlite::params![dict_id as i64, dict],
    )
    .unwrap();
    let mut comp = zstd::bulk::Compressor::with_dictionary(19, &dict).unwrap();
    comp.include_checksum(false).unwrap();

    conn.execute_batch(
        "INSERT INTO source(id,name) VALUES (1,'test');
         INSERT INTO category(id,parentId,title,level,orderIndex) VALUES
            (1,NULL,'תנ״ך',0,1),(2,1,'תורה',1,1),(3,1,'נביאים',1,2),(4,NULL,'תלמוד',0,2),(5,4,'בבלי',1,1);
         INSERT INTO category_closure(ancestorId,descendantId) VALUES (1,1),(1,2),(1,3),(2,2),(3,3),(4,4),(4,5),(5,5);
         INSERT INTO connection_type(id,name) VALUES (1,'COMMENTARY'),(2,'REFERENCE'),(3,'TARGUM'),(4,'OTHER');
         INSERT INTO tocText(id,text) VALUES (1,'פרק א'),(2,'פרק ב ביהושע'),(3,'דף ב');",
    )
    .unwrap();
    // (id, category, title, lines)
    let books: [(i64, i64, &str, i64); 6] = [
        (1, 2, "בראשית", 3),
        (2, 2, "רש״י על בראשית", 2),
        (3, 3, "יהושע", 2),
        (4, 5, "ברכות", 2),
        (5, 5, "שבת", 1),
        (6, 4, "ספר: א/ב? נ.נ.", 1),
    ];
    let mut line_id = 0i64;
    for (id, cat, title, n) in books {
        conn.execute("INSERT INTO book(id,categoryId,sourceId,title,orderIndex,totalLines) VALUES (?1,?2,1,?3,?1,?4)", rusqlite::params![id, cat, title, n]).unwrap();
        for i in 0..n {
            line_id += 1;
            let html = format!("<b>{title}</b> שורה {i} &amp; עוד&nbsp;טקסט<br>ושורה שניה");
            let blob = comp.compress(html.as_bytes()).unwrap();
            conn.execute(
                "INSERT INTO line(id,bookId,lineIndex,content,charCount) VALUES (?1,?2,?3,?4,?5)",
                rusqlite::params![line_id, id, i, blob, html.len() as i64],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO line_ref(bookId,refKeyHash,lineIndex) VALUES (?1,?1,0)",
            [id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO line_dh(bookId,dhText,lineIndex,dhDisplay) VALUES (?1,'x',0,'x')",
            [id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO book_has_links(bookId,hasSourceLinks,hasTargetLinks) VALUES (?1,0,0)",
            [id],
        )
        .unwrap();
    }
    // תוכן עניינים: ספר 1 ו-3 חולקים "פרק א"; "פרק ב ביהושע" רק של ספר 3
    conn.execute_batch(
        "INSERT INTO tocEntry(id,bookId,parentId,textId,level,lineId) VALUES (1,1,NULL,1,1,1),(2,3,NULL,1,1,6),(3,3,NULL,2,1,7),(4,4,NULL,3,1,8);",
    )
    .unwrap();
    // קישורים: רש"י(2) מפרש את בראשית(1); יהושע(3) מפנה לבראשית(1); ברכות(4) -> שבת(5) אחר
    conn.execute_batch(
        "INSERT INTO link(id,sourceBookId,targetBookId,sourceLineId,targetLineId,targetLineIndex,targetBookOrderIndex,connectionTypeId) VALUES
            (1,2,1,4,1,0,1,1),(2,3,1,6,2,1,1,2),(3,4,5,8,10,0,1,4);
         UPDATE book SET hasCommentaryConnection=1, hasReferenceConnection=1, hasSourceConnection=1 WHERE id=1;
         UPDATE book SET hasCommentaryConnection=1 WHERE id=2;
         UPDATE book SET hasReferenceConnection=1 WHERE id=3;
         UPDATE book SET hasOtherConnection=1 WHERE id IN (4,5);
         UPDATE book_has_links SET hasTargetLinks=1 WHERE bookId IN (1,5);
         UPDATE book_has_links SET hasSourceLinks=1 WHERE bookId IN (2,3,4);",
    )
    .unwrap();
    drop(conn);
    path
}

fn count(db: &Path, sql: &str) -> i64 {
    Connection::open(db)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

#[test]
fn info_tree_and_search() {
    let d = tmp("info");
    let db = make_db(&d, "7");
    let i = info(&db).unwrap();
    assert_eq!(i.schema_version, Some(7));
    assert!(i.can_modify && i.compressed);
    assert_eq!((i.books, i.categories, i.lines), (6, 5, 11));
    let root = tree(&db, None).unwrap();
    assert_eq!(
        root.categories
            .iter()
            .map(|c| (c.title.as_str(), c.books))
            .collect::<Vec<_>>(),
        vec![("תנ״ך", 3), ("תלמוד", 3)]
    );
    assert!(root.books.is_empty());
    let t = tree(&db, Some(2)).unwrap();
    assert_eq!(
        t.books.iter().map(|b| b.title.as_str()).collect::<Vec<_>>(),
        vec!["בראשית", "רש״י על בראשית"]
    );
    let talmud = tree(&db, Some(4)).unwrap();
    assert_eq!(talmud.categories.len(), 1);
    assert_eq!(talmud.books.len(), 1, "ספר שמוצמד ישירות לקטגוריה עליונה");
    let hits = search(&db, "בראשית", 50).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0].path.contains("תורה"));
    assert_eq!(hits[0].cat_ids, vec![1, 2]);
    assert!(
        search(&db, "%", 10).unwrap().is_empty(),
        "תווי LIKE מטופלים כטקסט רגיל"
    );
    // נתיב עם רווחים ועברית נפתח כראוי
    let sp = d.join("תיקייה עם רווח וסימנים #%");
    fs::create_dir_all(&sp).unwrap();
    fs::copy(&db, sp.join("x y.db")).unwrap();
    assert_eq!(info(&sp.join("x y.db")).unwrap().books, 6);
    // פתיחה לקריאה לא יוצרת קבצים לצד ה-DB
    let names: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.ends_with("-wal") || n.ends_with("-shm") || n.ends_with("-journal")),
        "{names:?}"
    );
}

#[test]
fn export_text_and_html_with_toc() {
    let d = tmp("exp");
    let db = make_db(&d, "7");
    let dest = d.join("out");
    let sel = Selection {
        categories: vec![2],
        books: vec![6],
    };
    let r = export(
        &ExportOpts {
            db: db.clone(),
            dest: dest.clone(),
            selection: sel.clone(),
            format: ExportFormat::Text,
            include_toc: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.books, 3);
    let p = dest.join("תנ״ך/תורה/בראשית.txt");
    let txt = fs::read_to_string(&p).unwrap();
    assert!(txt.starts_with("בראשית\n"));
    assert!(txt.contains("תוכן עניינים\nפרק א\n"), "{txt}");
    assert!(
        txt.contains("בראשית שורה 0 & עוד טקסט\nושורה שניה"),
        "{txt}"
    );
    // שם עם תווים אסורים הופך לשם בטוח
    let weird: Vec<_> = fs::read_dir(dest.join("תלמוד"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(weird, vec!["ספר_ א_ב_ נ.נ.txt".to_string()], "{weird:?}");
    // בלי דריסה: קבצים קיימים מדולגים
    let r2 = export(
        &ExportOpts {
            db: db.clone(),
            dest: dest.clone(),
            selection: sel,
            format: ExportFormat::Text,
            include_toc: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r2.books, r2.skipped_existing), (0, 3));
    // HTML עם עוגנים ותוכן עניינים מקושר
    let dest2 = d.join("out2");
    export(
        &ExportOpts {
            db,
            dest: dest2.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![1],
            },
            format: ExportFormat::Html,
            include_toc: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    let h = fs::read_to_string(dest2.join("תנ״ך/תורה/בראשית.html")).unwrap();
    assert!(
        h.contains("dir=\"rtl\"")
            && h.contains("<a href=\"#l0\">פרק א</a>")
            && h.contains("<p id=\"l0\">"),
        "{h}"
    );
    assert!(!h.to_lowercase().contains("<script"));
}

#[test]
fn remove_book_fixes_derived_data_and_leaves_original_untouched() {
    let d = tmp("rm1");
    let db = make_db(&d, "7");
    let before = sha(&db);
    let out = d.join("result.db");
    let r = remove(
        &RemoveOpts {
            db: db.clone(),
            out: out.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![3],
            },
            remove_empty_categories: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.books_removed, 1);
    assert_eq!(r.fk_violations, 0);
    assert_eq!(sha(&db), before, "מסד המקור לא אמור להשתנות");
    assert_eq!(count(&out, "SELECT COUNT(*) FROM book"), 5);
    assert_eq!(count(&out, "SELECT COUNT(*) FROM line WHERE bookId=3"), 0);
    assert_eq!(
        count(
            &out,
            "SELECT COUNT(*) FROM link WHERE sourceBookId=3 OR targetBookId=3"
        ),
        0
    );
    assert_eq!(
        count(&out, "SELECT COUNT(*) FROM line_ref WHERE bookId=3")
            + count(&out, "SELECT COUNT(*) FROM line_dh WHERE bookId=3"),
        0,
        "טבלאות בלי מפתח זר נוקו"
    );
    // תוכן עניינים: "פרק א" משותף לספר 1 ולכן נשאר; הטקסט של ספר 3 בלבד נמחק
    assert_eq!(
        count(&out, "SELECT COUNT(*) FROM tocText WHERE text='פרק א'"),
        1
    );
    assert_eq!(
        count(
            &out,
            "SELECT COUNT(*) FROM tocText WHERE text='פרק ב ביהושע'"
        ),
        0
    );
    // דגלים: בראשית איבדה את הקישור ה"מפנה" ונשארה עם הפירוש
    assert_eq!(
        count(&out, "SELECT hasReferenceConnection FROM book WHERE id=1"),
        0
    );
    assert_eq!(
        count(&out, "SELECT hasCommentaryConnection FROM book WHERE id=1"),
        1
    );
    assert_eq!(
        count(&out, "SELECT hasSourceConnection FROM book WHERE id=1"),
        1
    );
    assert_eq!(
        count(
            &out,
            "SELECT hasTargetLinks FROM book_has_links WHERE bookId=1"
        ),
        1
    );
    // קטגוריית "נביאים" התרוקנה ולכן נמחקה; "תנ״ך" נשארת
    assert_eq!(count(&out, "SELECT COUNT(*) FROM category WHERE id=3"), 0);
    assert_eq!(count(&out, "SELECT COUNT(*) FROM category WHERE id=1"), 1);
    assert_eq!(r.categories_removed, 1);
    assert_eq!(
        count(
            &out,
            "SELECT COUNT(*) FROM category_closure WHERE ancestorId=3 OR descendantId=3"
        ),
        0
    );
    // הקובץ החדש תקין וניתן לפתיחה
    assert_eq!(info(&out).unwrap().books, 5);
    let ok: String = Connection::open(&out)
        .unwrap()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    let left: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !left
            .iter()
            .any(|n| n.ends_with(".work") || n.ends_with(".compact") || n.starts_with(".otzaria")),
        "{left:?}"
    );
    // ולא נשארו קישורים/שורות יתומים
    let o = Connection::open(&out).unwrap();
    o.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let mut st = o.prepare("PRAGMA foreign_key_check").unwrap();
    assert!(st.query([]).unwrap().next().unwrap().is_none());
}

#[test]
fn remove_category_and_empty_category_option() {
    let d = tmp("rm2");
    let db = make_db(&d, "7");
    // קטגוריה שלמה (תלמוד, עם תת-קטגוריה בבלי)
    let out = d.join("a.db");
    let r = remove(
        &RemoveOpts {
            db: db.clone(),
            out: out.clone(),
            selection: Selection {
                categories: vec![4],
                books: vec![],
            },
            remove_empty_categories: false,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        (r.books_removed, r.categories_removed, r.fk_violations),
        (3, 2, 0)
    );
    assert_eq!(count(&out, "SELECT COUNT(*) FROM book"), 3);
    assert_eq!(
        count(
            &out,
            "SELECT COUNT(*) FROM link WHERE sourceBookId IN (4,5)"
        ),
        0
    );
    assert_eq!(
        count(&out, "SELECT hasOtherConnection FROM book WHERE id=1"),
        0
    );
    // הסרת ספרים בלבד: האם הקטגוריה שהתרוקנה נמחקת תלוי באפשרות
    let keep = d.join("keep.db");
    remove(
        &RemoveOpts {
            db: db.clone(),
            out: keep.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![4, 5],
            },
            remove_empty_categories: false,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        count(&keep, "SELECT COUNT(*) FROM category WHERE id=5"),
        1,
        "בלי האפשרות הקטגוריה הריקה נשארת"
    );
    let drop = d.join("drop.db");
    let r = remove(
        &RemoveOpts {
            db: db.clone(),
            out: drop.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![4, 5],
            },
            remove_empty_categories: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(count(&drop, "SELECT COUNT(*) FROM category WHERE id=5"), 0);
    assert_eq!(
        count(&drop, "SELECT COUNT(*) FROM category WHERE id=4"),
        1,
        "ל'תלמוד' נשאר ספר, ולכן לא נמחקת"
    );
    assert_eq!(r.categories_removed, 1);
}

#[test]
fn safety_rules() {
    let d = tmp("safe");
    let db = make_db(&d, "7");
    let sel = Selection {
        categories: vec![],
        books: vec![1],
    };
    let c = no_cancel();
    // יעד זהה למקור
    assert!(remove(
        &RemoveOpts {
            db: db.clone(),
            out: db.clone(),
            selection: sel.clone(),
            remove_empty_categories: false,
            overwrite: true
        },
        &c,
        &mut |_| {}
    )
    .is_err());
    // יעד קיים בלי דריסה
    let out = d.join("o.db");
    fs::write(&out, b"x").unwrap();
    assert!(remove(
        &RemoveOpts {
            db: db.clone(),
            out: out.clone(),
            selection: sel.clone(),
            remove_empty_categories: false,
            overwrite: false
        },
        &c,
        &mut |_| {}
    )
    .is_err());
    assert_eq!(fs::read(&out).unwrap(), b"x");
    // בחירה ריקה
    assert!(remove(
        &RemoveOpts {
            db: db.clone(),
            out: d.join("e.db"),
            selection: Selection::default(),
            remove_empty_categories: false,
            overwrite: false
        },
        &c,
        &mut |_| {}
    )
    .is_err());
    // גרסת סכמה לא מוכרת: הסרה חסומה, חילוץ מותר
    let db8 = {
        let p = d.join("v8");
        fs::create_dir_all(&p).unwrap();
        make_db(&p, "8")
    };
    assert!(!info(&db8).unwrap().can_modify);
    let e = remove(
        &RemoveOpts {
            db: db8.clone(),
            out: d.join("v8out.db"),
            selection: sel.clone(),
            remove_empty_categories: false,
            overwrite: false,
        },
        &c,
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains('8'), "{e}");
    assert!(export(
        &ExportOpts {
            db: db8,
            dest: d.join("v8x"),
            selection: sel.clone(),
            format: ExportFormat::Text,
            include_toc: false,
            overwrite: false
        },
        &c,
        &mut |_| {}
    )
    .is_ok());
    // ביטול: לא נשאר דבר, והמקור שלם
    let before = sha(&db);
    let cancel = AtomicBool::new(true);
    let r = remove(
        &RemoveOpts {
            db: db.clone(),
            out: d.join("c.db"),
            selection: sel,
            remove_empty_categories: false,
            overwrite: false,
        },
        &cancel,
        &mut |_| {},
    );
    assert!(matches!(r, Err(Error::Cancelled)), "{:?}", r.map(|_| ()));
    assert!(
        !d.join("c.db").exists()
            && !d.join("c.db.work").exists()
            && !d.join("c.db.compact").exists()
    );
    assert_eq!(sha(&db), before);
}

#[test]
fn not_a_library_db_is_rejected() {
    let d = tmp("bad");
    let p = d.join("x.db");
    Connection::open(&p)
        .unwrap()
        .execute_batch("CREATE TABLE t(a)")
        .unwrap();
    assert!(info(&p).is_err());
    fs::write(d.join("garbage.db"), b"not a database at all").unwrap();
    assert!(info(&d.join("garbage.db")).is_err());
}

fn write_book(dir: &Path, name: &str, content: &[u8]) -> PathBuf {
    let p = dir.join(format!("{name}.txt"));
    fs::write(&p, content).unwrap();
    p
}
fn q_i64(db: &Path, sql: &str) -> i64 {
    count(db, sql)
}

#[test]
fn add_books_follow_generator_and_app_conventions() {
    let d = tmp("add1");
    let db = make_db(&d, "7");
    let before = sha(&db);
    // ספר א: BOM, CRLF, כותרות מקוננות, כותרת ריקה שמדולגת, שורה ריקה, וישות
    let mut a = vec![0xEF, 0xBB, 0xBF];
    a.extend("<h1>שער א</h1>\r\nפסקה ראשונה &amp; עוד\r\n<h2>פרק א</h2>\r\nטקסט תחת פרק א<br>שורה\r\n\r\n<h2> </h2>\r\n<h2>פרק ב</h2>\r\nטקסט ב\r\n<h1>שער ב</h1>\r\nסוף".as_bytes());
    let fa = write_book(&d, "ספר חדש", &a);
    let fb = write_book(&d, "ספר שני", "בְּרֵאשִׁית בָּרָא\nשורה שניה\nשלישית".as_bytes());
    let pa = preview(&fa).unwrap();
    assert_eq!((pa.lines, pa.headings), (10, 4), "{pa:?}"); // 10 שורות בקובץ, והכותרת הריקה לא נספרת
    assert!(preview(&fb).unwrap().has_nekudot);
    let out = d.join("added.db");
    let mut seen = Vec::new();
    let r = add(
        &AddOpts {
            db: db.clone(),
            out: out.clone(),
            category_id: 3,
            books: vec![
                NewBook {
                    file: fa,
                    title: "ספר חדש".into(),
                },
                NewBook {
                    file: fb,
                    title: "ספר שני".into(),
                },
            ],
            overwrite: false,
        },
        &no_cancel(),
        &mut |p| seen.push(p.phase),
    )
    .unwrap();
    assert_eq!((r.books_added, r.fk_violations), (2, 0));
    assert_eq!(sha(&db), before, "המקור לא משתנה");
    assert!(seen.contains(&"copy") && seen.contains(&"check"));
    // ספרים
    assert_eq!(q_i64(&out, "SELECT COUNT(*) FROM book"), 8);
    let bid = q_i64(&out, "SELECT id FROM book WHERE title='ספר חדש'");
    assert_eq!(bid, 7, "מזהה רץ אחרי המקסימום");
    assert_eq!(q_i64(&out, "SELECT categoryId FROM book WHERE id=7"), 3);
    assert_eq!(
        q_i64(&out, "SELECT orderIndex FROM book WHERE id=7"),
        4,
        "אחרי הספר הקיים בקטגוריה"
    );
    assert_eq!(q_i64(&out, "SELECT totalLines FROM book WHERE id=7"), 10);
    assert_eq!(q_i64(&out, "SELECT hasNekudot FROM book WHERE id=8"), 1);
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM source WHERE name='קבצים מקומיים'"
        ),
        1
    );
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM book_has_links WHERE bookId IN (7,8)"
        ),
        2
    );
    // שורות: הכותרת הריקה דולגה (9 מתוך 10 נכנסו), אינדקסים נשמרים, heRef לפסקאות בלבד
    assert_eq!(q_i64(&out, "SELECT COUNT(*) FROM line WHERE bookId=7"), 9);
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM line WHERE bookId=7 AND lineIndex=5"
        ),
        0,
        "אינדקס הכותרת הריקה נשאר פער"
    );
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM line WHERE bookId=7 AND heRef IS NULL"
        ),
        4,
        "ארבע כותרות"
    );
    let he: String = Connection::open(&out)
        .unwrap()
        .query_row(
            "SELECT heRef FROM line WHERE bookId=7 AND lineIndex=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(he, "ספר חדש 2");
    assert_eq!(
        q_i64(
            &out,
            "SELECT charCount FROM line WHERE bookId=7 AND lineIndex=1"
        ),
        17
    );
    // תוכן עניינים: מבנה, ורשימת הטקסטים נעשית בשימוש חוזר
    assert_eq!(
        q_i64(&out, "SELECT COUNT(*) FROM tocText WHERE text='פרק א'"),
        1,
        "שימוש חוזר בטקסט קיים"
    );
    assert_eq!(
        q_i64(&out, "SELECT COUNT(*) FROM tocEntry WHERE bookId=7"),
        4
    );
    assert_eq!(q_i64(&out, "SELECT COUNT(*) FROM tocEntry e JOIN tocText t ON t.id=e.textId WHERE e.bookId=7 AND t.text='פרק א' AND e.textId=1"), 1);
    let gate = q_i64(
        &out,
        "SELECT id FROM tocEntry WHERE bookId=7 AND level=1 ORDER BY id LIMIT 1",
    );
    assert_eq!(
        q_i64(
            &out,
            &format!(
                "SELECT COUNT(*) FROM tocEntry WHERE bookId=7 AND level=2 AND parentId={gate}"
            )
        ),
        2
    );
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM tocEntry WHERE bookId=7 AND level=1 AND parentId IS NULL"
        ),
        2
    );
    assert_eq!(
        q_i64(
            &out,
            &format!("SELECT hasChildren FROM tocEntry WHERE id={gate}")
        ),
        1
    );
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM tocEntry WHERE bookId=7 AND hasChildren=1"
        ),
        1
    );
    assert_eq!(q_i64(&out, "SELECT COUNT(*) FROM tocEntry e JOIN tocText t ON t.id=e.textId WHERE e.bookId=7 AND e.isLastChild=1 AND t.text IN ('פרק ב','שער ב')"), 2);
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM tocEntry WHERE bookId=7 AND lineId IS NULL"
        ),
        0,
        "lineId מעודכן לכל כותרת"
    );
    assert_eq!(q_i64(&out, "SELECT COUNT(*) FROM line l JOIN tocEntry e ON e.id=l.tocEntryId WHERE l.bookId=7 AND e.lineId=l.id"), 4);
    // line_toc: כל שורה שייכת לכותרת האחרונה שלפניה
    let owner = |idx: i64| -> String {
        Connection::open(&out)
            .unwrap()
            .query_row("SELECT t.text FROM line l JOIN line_toc lt ON lt.lineId=l.id JOIN tocEntry e ON e.id=lt.tocEntryId JOIN tocText t ON t.id=e.textId WHERE l.bookId=7 AND l.lineIndex=?1", [idx], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(owner(1), "שער א");
    assert_eq!(owner(3), "פרק א");
    assert_eq!(owner(4), "פרק א", "שורה ריקה שייכת לאחרון");
    assert_eq!(owner(7), "פרק ב");
    assert_eq!(
        q_i64(
            &out,
            "SELECT COUNT(*) FROM line_toc lt JOIN line l ON l.id=lt.lineId WHERE l.bookId=7"
        ),
        9
    );
    assert_eq!(owner(9), "שער ב");
    // דחוס באותו מילון, ומפוענח נכון על ידי הקוד הרגיל
    let o = Connection::open(&out).unwrap();
    let frame = |sql: &str| -> u32 {
        zstd::zstd_safe::get_dict_id_from_frame(
            &o.query_row(sql, [], |r| r.get::<_, Vec<u8>>(0)).unwrap(),
        )
        .unwrap()
        .get()
    };
    assert_eq!(
        frame("SELECT content FROM line WHERE bookId=7 AND lineIndex=1"),
        frame("SELECT content FROM line WHERE bookId=1 AND lineIndex=0")
    );
    let dest = d.join("exp");
    export(
        &ExportOpts {
            db: out.clone(),
            dest: dest.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![7, 8],
            },
            format: ExportFormat::Text,
            include_toc: true,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    let t = fs::read_to_string(dest.join("תנ״ך/נביאים/ספר חדש.txt")).unwrap();
    assert!(
        t.contains("תוכן עניינים\nשער א\n  פרק א\n  פרק ב\nשער ב\n"),
        "{t}"
    );
    assert!(
        t.contains("פסקה ראשונה & עוד\n")
            && t.contains("טקסט תחת פרק א\nשורה\n")
            && t.trim_end().ends_with("סוף"),
        "{t}"
    );
    // תואם לשאר הכלי: אפשר להסיר את הספר שנוסף, והנתונים הנלווים מנוקים
    let out2 = d.join("removed.db");
    let rr = remove(
        &RemoveOpts {
            db: out.clone(),
            out: out2.clone(),
            selection: Selection {
                categories: vec![],
                books: vec![7],
            },
            remove_empty_categories: false,
            overwrite: false,
        },
        &no_cancel(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rr.fk_violations, 0);
    assert_eq!(
        q_i64(&out2, "SELECT COUNT(*) FROM tocText WHERE text='שער א'"),
        0
    );
    assert_eq!(
        q_i64(&out2, "SELECT COUNT(*) FROM tocText WHERE text='פרק א'"),
        1
    );
    assert_eq!(q_i64(&out2, "SELECT COUNT(*) FROM line_toc lt LEFT JOIN line l ON l.id=lt.lineId WHERE l.id IS NULL"), 0);
}

#[test]
fn add_books_safety_rules() {
    let d = tmp("add2");
    let db = make_db(&d, "7");
    let good = write_book(&d, "good", "<h1>א</h1>\nטקסט".as_bytes());
    let bad = write_book(&d, "bad", &[0xFF, 0xFE, 0x41, 0x00, 0xE9]);
    let c = no_cancel();
    let mk = |books: Vec<NewBook>, out: &str, cat: i64| AddOpts {
        db: db.clone(),
        out: d.join(out),
        category_id: cat,
        books,
        overwrite: false,
    };
    let nb = |f: &PathBuf, t: &str| NewBook {
        file: f.clone(),
        title: t.into(),
    };
    assert!(add(&mk(vec![nb(&bad, "x")], "a.db", 3), &c, &mut |_| {})
        .unwrap_err()
        .to_string()
        .contains("UTF-8"));
    assert!(
        add(&mk(vec![nb(&good, "יהושע")], "b.db", 3), &c, &mut |_| {})
            .unwrap_err()
            .to_string()
            .contains("כבר קיים"),
        "כפילות שם בקטגוריה"
    );
    assert!(
        add(
            &mk(vec![nb(&good, "x"), nb(&good, "x")], "c.db", 3),
            &c,
            &mut |_| {}
        )
        .is_err(),
        "אותו שם פעמיים ברשימה"
    );
    assert!(add(&mk(vec![nb(&good, "  ")], "d.db", 3), &c, &mut |_| {}).is_err());
    assert!(add(&mk(vec![nb(&good, "x")], "e.db", 999), &c, &mut |_| {})
        .unwrap_err()
        .to_string()
        .contains("קטגוריית היעד"));
    assert!(add(&mk(vec![], "f.db", 3), &c, &mut |_| {}).is_err());
    assert!(
        add(
            &AddOpts {
                out: db.clone(),
                ..mk(vec![nb(&good, "x")], "g.db", 3)
            },
            &c,
            &mut |_| {}
        )
        .is_err(),
        "יעד זהה למקור"
    );
    fs::write(d.join("h.db"), b"x").unwrap();
    assert!(add(&mk(vec![nb(&good, "x")], "h.db", 3), &c, &mut |_| {}).is_err());
    // סכמה לא מוכרת
    let p8 = d.join("v8");
    fs::create_dir_all(&p8).unwrap();
    let db8 = make_db(&p8, "8");
    assert!(add(
        &AddOpts {
            db: db8,
            ..mk(vec![nb(&good, "x")], "i.db", 3)
        },
        &c,
        &mut |_| {}
    )
    .is_err());
    // ביטול: לא נשאר דבר
    let cancel = AtomicBool::new(true);
    let r = add(&mk(vec![nb(&good, "x")], "j.db", 3), &cancel, &mut |_| {});
    assert!(matches!(r, Err(Error::Cancelled)));
    let left: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !left.iter().any(|n| n.ends_with(".work") || n == "j.db"),
        "{left:?}"
    );
    // רשימת קטגוריות לבחירת יעד
    let cats = categories(&db).unwrap();
    assert!(cats.iter().any(|c| c.id == 3 && c.path == "תנ״ך ‹ נביאים"));
    assert_eq!(cats.len(), 5);
}
