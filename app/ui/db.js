"use strict";
// ניהול מסד הנתונים: עיון, חילוץ והסרה. משתמש בעזרים מ-app.js ומ-arc.js.

const D = {
  path: null, info: null, loading: false, err: null, scan: [],
  cache: {}, expanded: new Set(), tree: null,
  selCats: new Set(), selBooks: new Set(), ancC: {}, ancB: {},
  query: "", hits: null, summary: null, sumTimer: null, searchTimer: null,
  action: "export", fmt: "txt", toc: true, exportDir: "", exportOverwrite: false,
  outDir: "", outName: "", removeEmpty: true, op: null, done: null, stopping: false,
};
const key = (parent) => (parent == null ? "root" : "c" + parent);

$("go-db").onclick = () => startDbFlow();
async function startDbFlow() {
  S.mode = "db";
  try { D.scan = await invoke("db_scan"); } catch (e) { D.scan = []; }
  renderDbPick();
  show("s-d-pick");
}

// ---------- בחירת קובץ ----------
async function chooseDb(path) {
  D.path = path; D.info = null; D.err = null; D.loading = true; resetSelection(); renderDbPick();
  try { D.info = await invoke("db_open", { path }); } catch (e) { D.err = typeof e === "string" ? e : (e && e.message) || String(e); }
  D.loading = false; renderDbPick();
}
function renderDbPick() {
  const box = $("d-pick"); box.textContent = "";
  if (!D.path) {
    D.scan.forEach((f) => {
      const c = card({ icon: IC.archive, value: f.name, ltrValue: true, sub: human(f.size), cls: "pick", mark: true });
      c.onclick = () => chooseDb(f.path); box.append(c);
    });
    if (!D.scan.length) box.append(card({ icon: IC.warn, value: "לא נמצא קובץ DB", sub: "הנח את הקובץ הזה ליד קובץ ה-DB, בחר קובץ, או גרור אותו לחלון." }));
  } else {
    const name = D.path.split(/[\\/]/).pop();
    const i = D.info;
    let sub = D.loading ? "קורא את המסד…" : D.err ? D.err : i ? `סכמה ${i.schemaVersion ?? "לא ידועה"} · ${human(i.size)}` : "";
    const c = card({ icon: IC.archive, value: name, ltrValue: true, sub, cls: i ? "sel" : D.err ? "bad" : "", mark: !!i });
    box.append(c);
    if (i) {
      box.append(card({ icon: IC.parts, label: "תוכן המסד", value: `${i.books.toLocaleString("he-IL")} ספרים · ${i.categories.toLocaleString("he-IL")} קטגוריות`, sub: `${i.lines.toLocaleString("he-IL")} שורות${i.compressed ? " · תוכן דחוס" : ""}` }));
      if (!i.canModify) box.append(el("div", "alert warn", `גרסת הסכמה ${i.schemaVersion ?? "הלא ידועה"} עוד לא נבדקה בכלי. אפשר לעיין ולחלץ ספרים, אבל ההסרה חסומה כדי לא לפגוע במסד.`));
    }
  }
  const pick = el("button", "btn tonal wide", D.path ? "בחירת מסד אחר…" : "בחירת קובץ…");
  pick.onclick = async () => { const p = await invoke("db_pick_file"); if (p) chooseDb(p); };
  box.append(pick);
  $("d-pick-next").disabled = !D.info || D.loading;
}
$("d-pick-next").onclick = () => renderDMode();

// ---------- מה לעשות עם המסד ----------
function renderDMode() {
  S.mode = "db";
  const box = $("d-mode"); box.textContent = "";
  $("d-mode-desc").textContent = `${D.info.books.toLocaleString("he-IL")} ספרים · סכמה ${D.info.schemaVersion ?? "לא ידועה"}`;
  const can = D.info.canModify;
  if (!can && D.flow === "add") D.flow = "tree";
  D.flow = D.flow || "tree";
  const opts = [
    { id: "tree", icon: IC.folder, value: "בחירת ספרים וקטגוריות", sub: "לחילוץ לקבצים, או להסרה מהמסד." },
    { id: "add", icon: IC.archive, value: "הוספת ספרים מקבצי טקסט", sub: can ? "יוצר מסד חדש עם הספרים שהוספת. מסד המקור לא משתנה." : `חסום: גרסת הסכמה ${D.info.schemaVersion ?? "הלא ידועה"} עוד לא נבדקה.`, disabled: !can },
  ];
  opts.forEach((o) => {
    const c = card({ icon: o.icon, value: o.value, sub: o.sub, cls: o.disabled ? "" : "pick" + (D.flow === o.id ? " sel" : ""), mark: !o.disabled });
    if (o.disabled) c.style.opacity = ".55";
    else c.onclick = () => { box.querySelectorAll(".card").forEach((x) => x.classList.remove("sel")); c.classList.add("sel"); D.flow = o.id; };
    box.append(c);
  });
  show("s-d-mode");
}
$("d-mode-next").onclick = async () => {
  if (D.flow === "add") return startDAdd();
  S.mode = "db";
  D.cache = {}; D.expanded = new Set(); D.query = ""; D.hits = null; $("d-search").value = "";
  show("s-d-tree");
  $("d-tree-desc").textContent = `${D.info.books.toLocaleString("he-IL")} ספרים בעץ`;
  await loadLevel(null); renderTree(); updateSelection();
};

// ---------- העץ ----------
function resetSelection() { D.selCats = new Set(); D.selBooks = new Set(); D.ancC = {}; D.ancB = {}; D.summary = null; }
async function loadLevel(parent) {
  const k = key(parent);
  if (D.cache[k]) return D.cache[k];
  try { D.cache[k] = await invoke("db_tree", { path: D.path, parent }); } catch (e) { D.cache[k] = { categories: [], books: [] }; }
  return D.cache[k];
}
const effSel = (type, id, anc) => (type === "cat" ? D.selCats.has(id) : D.selBooks.has(id)) || anc.some((a) => D.selCats.has(a));
function partial(catId) {
  return Object.entries(D.ancC).some(([c, anc]) => D.selCats.has(+c) && anc.includes(catId)) || Object.entries(D.ancB).some(([b, anc]) => D.selBooks.has(+b) && anc.includes(catId));
}
function toggle(type, id, anc, checked) {
  if (checked) {
    (type === "cat" ? D.selCats : D.selBooks).add(id);
    (type === "cat" ? D.ancC : D.ancB)[id] = anc;
    // מסירים בחירות מיותרות שנמצאות מתחת לבחירה החדשה
    if (type === "cat") {
      for (const c of [...D.selCats]) if (c !== id && (D.ancC[c] || []).includes(id)) D.selCats.delete(c);
      for (const b of [...D.selBooks]) if ((D.ancB[b] || []).includes(id)) D.selBooks.delete(b);
    }
  } else if ((type === "cat" ? D.selCats : D.selBooks).has(id)) {
    (type === "cat" ? D.selCats : D.selBooks).delete(id);
  } else {
    // נבחר דרך קטגוריית-אב: פורקים את הבחירה לאחים, ומשאירים בחוץ רק את מה שבוטל
    const i = anc.findIndex((a) => D.selCats.has(a));
    if (i < 0) return;
    D.selCats.delete(anc[i]);
    let cur = anc[i];
    for (let k = i + 1; k <= anc.length; k++) {
      const last = k === anc.length;
      const nextId = last ? id : anc[k], nextType = last ? type : "cat";
      const lv = D.cache[key(cur)] || { categories: [], books: [] };
      const base = anc.slice(0, k);
      lv.categories.forEach((c) => { if (!(nextType === "cat" && c.id === nextId)) { D.selCats.add(c.id); D.ancC[c.id] = base; } });
      lv.books.forEach((b) => { if (!(nextType === "book" && b.id === nextId)) { D.selBooks.add(b.id); D.ancB[b.id] = base; } });
      cur = nextId;
    }
  }
  renderTree(); updateSelection();
}
function renderTree() {
  const box = $("d-tree"); const top = box.scrollTop; box.textContent = "";
  if (D.hits) {
    if (!D.hits.length) box.append(el("div", "empty", "לא נמצאו ספרים בשם הזה"));
    D.hits.forEach((h) => {
      const viaCat = h.catIds.some((a) => D.selCats.has(a));
      const row = el("label", "trow book");
      const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = D.selBooks.has(h.id) || viaCat; cb.disabled = viaCat;
      if (viaCat) row.title = "נבחר דרך הקטגוריה. כדי לבטל, בטל אותה בעץ";
      cb.onchange = () => toggle("book", h.id, h.catIds, cb.checked);
      const t = el("span", "ttl"); t.append(el("span", null, h.title)); const sp = el("span", "sub", h.path); t.append(sp);
      row.append(cb, t, el("span", "cnt", h.lines.toLocaleString("he-IL")));
      box.append(row);
    });
    box.scrollTop = top; return;
  }
  const add = (parent, depth, anc) => {
    const lv = D.cache[key(parent)]; if (!lv) return;
    lv.categories.forEach((c) => {
      const open = D.expanded.has(c.id), sel = effSel("cat", c.id, anc);
      const row = el("div", "trow cat"); row.style.paddingInlineStart = `${8 + depth * 18}px`;
      const ch = el("button", "chev" + (open ? " open" : "") + (c.hasChildren ? "" : " none"));
      ch.onclick = async (e) => { e.stopPropagation(); if (open) D.expanded.delete(c.id); else { await loadLevel(c.id); D.expanded.add(c.id); } renderTree(); };
      const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = sel; cb.indeterminate = !sel && partial(c.id);
      cb.onclick = (e) => e.stopPropagation(); cb.onchange = () => toggle("cat", c.id, anc, cb.checked);
      row.onclick = () => ch.onclick({ stopPropagation() {} });
      row.append(ch, cb, el("span", "ttl", c.title), el("span", "cnt", c.books.toLocaleString("he-IL")));
      box.append(row);
      if (open) add(c.id, depth + 1, anc.concat([c.id]));
    });
    lv.books.forEach((b) => {
      const row = el("label", "trow book"); row.style.paddingInlineStart = `${8 + depth * 18}px`;
      const sp = el("span", "chev none"); const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = effSel("book", b.id, anc);
      cb.onchange = () => toggle("book", b.id, anc, cb.checked);
      row.append(sp, cb, el("span", "ttl", b.title), el("span", "cnt", b.lines.toLocaleString("he-IL")));
      box.append(row);
    });
  };
  add(null, 0, []);
  if (!box.firstChild) box.append(el("div", "empty", "אין פריטים להצגה"));
  box.scrollTop = top;
}
$("d-search").oninput = () => {
  clearTimeout(D.searchTimer);
  const q = $("d-search").value.trim();
  D.searchTimer = setTimeout(async () => {
    if (!q) { D.hits = null; renderTree(); return; }
    try { D.hits = await invoke("db_search", { path: D.path, query: q }); } catch (e) { D.hits = []; }
    renderTree();
  }, 250);
};
function selection() { return { categories: [...D.selCats], books: [...D.selBooks] }; }
function updateSelection() {
  const n = D.selCats.size + D.selBooks.size;
  $("d-tree-next").disabled = n === 0;
  const bar = $("d-selbar");
  if (n === 0) { bar.textContent = "לא נבחר דבר"; D.summary = null; return; }
  clearTimeout(D.sumTimer);
  bar.textContent = "מחשב…";
  D.sumTimer = setTimeout(async () => {
    try {
      const sm = await invoke("db_summary", { path: D.path, selection: selection() });
      D.summary = sm;
      bar.textContent = `נבחרו ${sm.books.toLocaleString("he-IL")} ספרים${sm.categories ? ` · ${sm.categories.toLocaleString("he-IL")} קטגוריות` : ""} · ${sm.lines.toLocaleString("he-IL")} שורות`;
    } catch (e) { bar.textContent = ""; }
  }, 250);
}
$("d-tree-next").onclick = () => renderDAction();

// ---------- מה לעשות ----------
async function renderDAction() {
  const box = $("d-action"); box.textContent = "";
  let sm = D.summary;
  try { sm = D.summary = await invoke("db_summary", { path: D.path, selection: selection() }); } catch (e) { /* ממשיכים */ }
  $("d-action-desc").textContent = sm ? `${sm.books.toLocaleString("he-IL")} ספרים · ${sm.lines.toLocaleString("he-IL")} שורות` : "";
  const can = D.info.canModify;
  const opts = [
    { id: "export", icon: IC.folder, value: "חילוץ לקבצים", sub: "שומר את הספרים כקבצי טקסט או HTML עם תוכן עניינים, בתיקיות לפי הקטגוריות. המסד לא משתנה." },
    { id: "remove", icon: IC.archive, value: "הסרה מהמסד", sub: can ? "יוצר מסד חדש בלי הנבחרים. מסד המקור לא משתנה." : `חסום: גרסת הסכמה ${D.info.schemaVersion ?? "הלא ידועה"} עוד לא נבדקה.`, disabled: !can },
  ];
  if (!can && D.action === "remove") D.action = "export";
  opts.forEach((o) => {
    const c = card({ icon: o.icon, value: o.value, sub: o.sub, cls: o.disabled ? "" : "pick" + (D.action === o.id ? " sel" : ""), mark: !o.disabled });
    if (o.disabled) c.style.opacity = ".55";
    else c.onclick = () => { box.querySelectorAll(".card").forEach((x) => x.classList.remove("sel")); c.classList.add("sel"); D.action = o.id; };
    box.append(c);
  });
  show("s-d-action");
}
$("d-action-next").onclick = () => renderDReady();

// ---------- מוכנים ----------
async function renderDReady() {
  const box = $("d-ready"); box.textContent = "";
  const sm = D.summary || { books: 0, categories: 0, lines: 0, links: 0 };
  const sg = await invoke("db_suggest", { path: D.path });
  if (D.action === "export") {
    if (!D.exportDir) D.exportDir = sg.exportDir;
    $("d-ready-title").textContent = "מוכנים לחלץ"; $("d-ready-desc").textContent = `${sm.books.toLocaleString("he-IL")} ספרים`;
    box.append(field("פורמט", dropdown([{ v: "txt", l: "טקסט (.txt)" }, { v: "html", l: "דף אינטרנט (.html)", n: "עם קישורים בתוכן העניינים" }], D.fmt, (v) => (D.fmt = v))));
    const l = el("label", "check"); const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = D.toc; cb.onchange = () => (D.toc = cb.checked);
    l.append(cb, el("span", null, "הוסף תוכן עניינים בתחילת כל ספר")); box.append(l);
    const dest = el("div", "field"); box.append(dest);
    const paint = () => {
      dest.textContent = "";
      dest.append(card({ icon: IC.folder, label: "תיקיית יעד", value: D.exportDir, ltrValue: true, sub: "בתוכה ייווצרו תיקיות לפי הקטגוריות" }));
      const b = el("button", "btn tonal wide", "שינוי תיקיית יעד…");
      b.onclick = async () => { const p = await invoke("arc_pick_dest", { start: D.exportDir }); if (p) { D.exportDir = p; paint(); } };
      dest.append(b);
    };
    paint();
    const o = el("label", "check"); const ob = document.createElement("input"); ob.type = "checkbox"; ob.checked = D.exportOverwrite; ob.onchange = () => (D.exportOverwrite = ob.checked);
    o.append(ob, el("span", null, "החלף קבצים קיימים עם אותו שם")); box.append(o);
    $("d-start").textContent = "התחל חילוץ"; $("d-start").disabled = false;
  } else {
    if (!D.outName) { D.outDir = sg.outDir; D.outName = sg.outName; }
    $("d-ready-title").textContent = "מוכנים להסיר"; $("d-ready-desc").textContent = `${sm.books.toLocaleString("he-IL")} ספרים${sm.categories ? ` · ${sm.categories.toLocaleString("he-IL")} קטגוריות` : ""}`;
    box.append(el("div", "alert warn", "מסד המקור לא ישתנה: ייווצר קובץ חדש בלי הנבחרים. עדכוני הדלתא של אוצריא לא יתאימו למסד שונה, ולכן לעדכון תצטרך להוריד את הספרייה המלאה מחדש."));
    box.append(field("שם הקובץ החדש", inputEl("text", D.outName, (v) => { D.outName = v; checkOut(); })));
    const dest = el("div", "field"); box.append(dest);
    const note = el("div", "alert warn"); note.hidden = true; box.append(note);
    const space = el("div", "hintline"); box.append(space);
    const paint = () => {
      dest.textContent = "";
      dest.append(card({ icon: IC.folder, label: "תיקיית יעד", value: D.outDir, ltrValue: true }));
      const b = el("button", "btn tonal wide", "שינוי תיקיית יעד…");
      b.onclick = async () => { const p = await invoke("arc_pick_dest", { start: D.outDir }); if (p) { D.outDir = p; paint(); checkOut(); } };
      dest.append(b);
    };
    const checkOut = async () => {
      D.overwrite = await invoke("db_exists", { dir: D.outDir, name: (D.outName || "").trim() }).catch(() => false);
      note.hidden = !D.overwrite; note.textContent = `הקובץ ${D.outName} כבר קיים ביעד ויוחלף.`;
      let free = null; try { free = await invoke("arc_free", { dir: D.outDir }); } catch (e) { /* ממשיכים */ }
      const need = D.info.size * 2 + (256 << 20);
      space.textContent = `נדרש מקום פנוי של כ-${human(need)} לעבודה (עותק זמני + הקובץ החדש)` + (free != null ? `, פנוי: ${human(free)}` : "");
      $("d-start").disabled = free != null && free < need;
      if ($("d-start").disabled) space.className = "alert";
      else space.className = "hintline";
    };
    paint(); checkOut();
    const l = el("label", "check"); const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = D.removeEmpty; cb.onchange = () => (D.removeEmpty = cb.checked);
    l.append(cb, el("span", null, "מחק גם קטגוריות שהתרוקנו")); box.append(l);
    $("d-start").textContent = "התחל הסרה";
  }
  show("s-d-ready");
}
$("d-start").onclick = async () => {
  D.op = D.action;
  beginDbProgress(D.action === "export" ? "מחלץ ספרים…" : "מסיר ספרים…", D.action === "export" ? "קורא ומפענח את השורות. אפשר לעצור בכל רגע." : "עובד על עותק. מסד המקור לא משתנה, ואפשר לעצור בכל רגע.");
  try {
    if (D.action === "export") await invoke("db_start_export", { opts: { path: D.path, dest: D.exportDir, selection: selection(), format: D.fmt, includeToc: D.toc, overwrite: D.exportOverwrite } });
    else await invoke("db_start_remove", { opts: { path: D.path, outDir: D.outDir, outName: (D.outName || "").trim(), selection: selection(), removeEmptyCategories: D.removeEmpty, overwrite: !!D.overwrite } });
  } catch (e) { failD(typeof e === "string" ? e : (e && e.message) || String(e)); }
};

// ---------- התקדמות, סיום ושגיאה ----------
const PHASES = { add: "מוסיף ספרים…", copy: "מעתיק את המסד לעבודה…", delete: "מוחק ספרים וקטגוריות…", fix: "מנקה ומעדכן נתונים נלווים…", check: "בודק תקינות…", compact: "מכווץ את הקובץ החדש…", export: "" };
function beginDbProgress(title, sub) {
  $("d-pct").textContent = "0%"; $("d-bar-fill").style.width = "0%"; $("d-bar").classList.remove("ind");
  $("d-prog-meta").textContent = ""; $("d-prog-speed").textContent = ""; $("d-prog-size").textContent = "";
  $("d-prog-title").textContent = title; $("d-prog-sub").textContent = sub; $("d-stop").disabled = false;
  show("s-d-progress");
}
$("d-stop").onclick = () => { $("d-stop").disabled = true; invoke("db_cancel"); };
listen("db-progress", (ev) => {
  const p = ev.payload;
  const ind = !p.total;
  $("d-bar").classList.toggle("ind", ind);
  if (ind) { $("d-pct").textContent = "…"; $("d-prog-meta").textContent = p.current || PHASES[p.phase] || ""; $("d-prog-speed").textContent = ""; $("d-prog-size").textContent = ""; return; }
  const pct = Math.min(100, (p.done / p.total) * 100);
  $("d-pct").textContent = `${Math.floor(pct)}%`; $("d-bar-fill").style.width = `${pct}%`;
  $("d-prog-meta").textContent = p.phase === "copy" ? PHASES.copy : p.current || "";
  const eta = p.speed > 0 ? Math.max(0, (p.total - p.done) / p.speed) : 0;
  if (p.phase === "copy") {
    $("d-prog-speed").textContent = `${human(p.speed)} בשנייה · נותרו כ-${dur(eta)}`;
    $("d-prog-size").textContent = `${human(p.done)} מתוך ${human(p.total)}`;
  } else {
    $("d-prog-speed").textContent = `נותרו כ-${dur(eta)}`;
    $("d-prog-size").textContent = `${p.done.toLocaleString("he-IL")} מתוך ${p.total.toLocaleString("he-IL")} שורות`;
  }
});
listen("db-finished", (ev) => {
  const d = (D.done = ev.payload); const box = $("d-done-cards"); box.textContent = "";
  $("d-bar").classList.remove("ind");
  if (d.kind === "export") {
    $("d-done-title").textContent = "החילוץ הסתיים";
    box.append(card({ icon: IC.folder, label: "יעד", value: d.output, ltrValue: true }));
    box.append(card({ icon: IC.parts, label: "חולצו", value: `${d.books.toLocaleString("he-IL")} ספרים`, sub: `${d.files.toLocaleString("he-IL")} קבצים · ${human(d.bytes)}` }));
    if (d.skippedExisting) box.append(el("div", "alert warn", `${d.skippedExisting} קבצים דולגו כי כבר קיימים ביעד.`));
  } else if (d.kind === "add") {
    $("d-done-title").textContent = "הספרים נוספו";
    box.append(card({ icon: IC.archive, label: "הקובץ החדש", value: d.output, ltrValue: true }));
    box.append(card({ icon: IC.parts, label: "נוספו", value: `${d.books.toLocaleString("he-IL")} ספרים`, sub: `${d.files.toLocaleString("he-IL")} שורות` }));
    box.append(card({ icon: IC.check, label: "גודל", value: `${human(d.sizeBefore)} ← ${human(d.sizeAfter)}`, sub: d.fkViolations ? `אזהרה: ${d.fkViolations} הפניות שבורות. אל תשתמש בקובץ ללא בדיקה.` : "נבדק: תקין, בלי הפניות שבורות" }));
  } else {
    $("d-done-title").textContent = "המסד החדש מוכן";
    box.append(card({ icon: IC.archive, label: "הקובץ החדש", value: d.output, ltrValue: true }));
    box.append(card({ icon: IC.parts, label: "הוסרו", value: `${d.books.toLocaleString("he-IL")} ספרים`, sub: d.categoriesRemoved ? `ועוד ${d.categoriesRemoved} קטגוריות` : null }));
    box.append(card({ icon: IC.check, label: "גודל", value: `${human(d.sizeBefore)} ← ${human(d.sizeAfter)}`, sub: d.fkViolations ? `אזהרה: ${d.fkViolations} הפניות שבורות. אל תשתמש בקובץ ללא בדיקה.` : "נבדק: תקין, בלי הפניות שבורות" }));
  }
  box.append(card({ icon: IC.sync, label: "משך הפעולה", value: dur(d.seconds) }));
  show("s-d-done");
});
listen("db-failed", (ev) => {
  const { cancelled, message } = ev.payload; $("d-bar").classList.remove("ind");
  $("d-err-badge").className = "badge " + (cancelled ? "warn" : "bad");
  $("d-err-title").textContent = cancelled ? "הפעולה נעצרה" : "משהו השתבש"; $("d-err-msg").textContent = message; show("s-d-error");
});
function failD(msg) { $("d-err-badge").className = "badge bad"; $("d-err-title").textContent = "משהו השתבש"; $("d-err-msg").textContent = msg; show("s-d-error"); }
$("d-reveal").onclick = () => D.done && invoke("reveal", { path: D.done.output });
$("d-finish").onclick = () => win.close();
$("d-err-close").onclick = () => show("s-welcome");
$("d-retry").onclick = () => (D.op === "add" ? (S.mode = "dbadd", renderDAdd(), show("s-d-add")) : renderDReady());

// =====================================================================
// הוספת ספרים
// =====================================================================
const AD = { cats: null, cat: null, files: [], outName: "", outDir: "", overwrite: false };
async function startDAdd() {
  S.mode = "dbadd";
  if (!AD.cats || AD.catsFor !== D.path) { try { AD.cats = await invoke("db_categories", { path: D.path }); } catch (e) { AD.cats = []; } AD.catsFor = D.path; AD.cat = null; AD.files = []; AD.outName = ""; }
  if (!AD.outName) { const sg = await invoke("db_suggest", { path: D.path }); AD.outDir = sg.outDir; AD.outName = sg.outName.replace(/\.custom(\d*)\.db$/, ".extended$1.db"); }
  renderDAdd();
  show("s-d-add");
}
async function addBookFiles(paths) {
  if (!paths.length) return;
  const infos = await invoke("db_preview_files", { paths });
  infos.forEach((f) => { if (!AD.files.some((x) => x.path === f.path)) AD.files.push({ ...f }); });
  renderDAdd();
}
function validateAdd() {
  const titles = AD.files.filter((f) => !f.error).map((f) => f.title.trim());
  const dup = titles.find((t, i) => titles.indexOf(t) !== i);
  const ready = AD.cat != null && titles.length > 0 && titles.every((t) => t) && !dup && !AD.files.some((f) => f.error) && (AD.outName || "").trim();
  return { ready: !!ready, dup };
}
function renderDAdd() {
  const box = $("d-add"); const top = box.scrollTop; box.textContent = "";
  const items = [{ v: null, l: "בחר קטגוריה…" }].concat((AD.cats || []).map((c) => ({ v: c.id, l: c.path })));
  box.append(field("קטגוריית יעד", dropdown(items, AD.cat, (v) => { AD.cat = v; refreshAdd(); })));
  AD.files.forEach((f, i) => {
    const c = card({ icon: IC.archive, value: f.error ? f.name : "", ltrValue: false, sub: f.error ? f.error : `${f.lines.toLocaleString("he-IL")} שורות · ${f.headings.toLocaleString("he-IL")} כותרות`, cls: "bookcard" + (f.error ? " bad" : "") });
    if (!f.error) {
      const ct = c.querySelector(".ct"); ct.querySelector(".v").remove();
      const inp = inputEl("text", f.title, (v) => { f.title = v; refreshAdd(); }); ct.prepend(inp);
    }
    const x = el("button", "xbtn", "✕"); x.title = "הסרה"; x.onclick = () => { AD.files.splice(i, 1); renderDAdd(); };
    c.append(x); box.append(c);
  });
  const add = el("button", "btn tonal wide", AD.files.length ? "הוספת קבצים נוספים…" : "בחירת קבצי טקסט…");
  add.onclick = async () => addBookFiles(await invoke("db_pick_books"));
  box.append(add);
  box.append(field("שם קובץ המסד החדש", inputEl("text", AD.outName, (v) => { AD.outName = v; refreshAdd(); })));
  const dest = el("div", "field"); box.append(dest);
  const paint = () => {
    dest.textContent = "";
    dest.append(card({ icon: IC.folder, label: "תיקיית יעד", value: AD.outDir, ltrValue: true }));
    const b = el("button", "btn tonal wide", "שינוי תיקיית יעד…");
    b.onclick = async () => { const p = await invoke("arc_pick_dest", { start: AD.outDir }); if (p) { AD.outDir = p; paint(); refreshAdd(); } };
    dest.append(b);
  };
  paint();
  const status = el("div", "hintline"); status.id = "d-add-status"; box.append(status);
  box.append(el("div", "alert warn", "מסד המקור לא ישתנה: ייווצר קובץ חדש עם הספרים. עדכוני הדלתא של אוצריא לא יתאימו למסד שונה. ספרים חדשים ייכנסו לחיפוש בטקסט כשאוצריא תעדכן את האינדקס שלה (בהגדרות העדכון האוטומטי של האינדקס)."));
  box.scrollTop = top;
  refreshAdd();
}
async function refreshAdd() {
  const v = validateAdd(); const st = $("d-add-status"); if (!st) return;
  let msg = "";
  if (v.dup) msg = `השם "${v.dup}" מופיע יותר מפעם אחת.`;
  else if (AD.cat == null) msg = "בחר קטגוריית יעד.";
  else if (!AD.files.length) msg = "בחר לפחות קובץ אחד.";
  AD.overwrite = false;
  let free = null; try { free = await invoke("arc_free", { dir: AD.outDir }); AD.overwrite = await invoke("db_exists", { dir: AD.outDir, name: (AD.outName || "").trim() }); } catch (e) { /* ממשיכים */ }
  const need = D.info.size + (256 << 20);
  let ok = v.ready;
  if (free != null && free < need) { msg = `אין מספיק מקום פנוי: נדרשים כ-${human(need)} ופנויים ${human(free)}.`; ok = false; }
  else if (AD.overwrite && ok) msg = `הקובץ ${AD.outName} כבר קיים ביעד ויוחלף.`;
  else if (!msg) msg = `נדרש מקום פנוי של כ-${human(need)} (עותק של המסד)` + (free != null ? `, פנוי: ${human(free)}` : "");
  st.textContent = msg; st.className = ok ? "hintline" : "alert warn"; if (!ok && !v.ready && !msg) st.className = "hintline";
  $("d-add-start").disabled = !ok;
}
$("d-add-start").onclick = async () => {
  D.op = "add";
  beginDbProgress("מוסיף ספרים…", "עובד על עותק. מסד המקור לא משתנה, ואפשר לעצור בכל רגע.");
  try {
    await invoke("db_start_add", { opts: { path: D.path, outDir: AD.outDir, outName: (AD.outName || "").trim(), categoryId: AD.cat, overwrite: !!AD.overwrite,
      books: AD.files.map((f) => ({ file: f.path, title: f.title.trim() })) } });
  } catch (e) { failD(typeof e === "string" ? e : (e && e.message) || String(e)); }
};
