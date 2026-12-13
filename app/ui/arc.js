"use strict";
// החלק "דחיסה ופתיחה". משתמש בעזרים מ-app.js: $, el, ltr, card, IC, human, dur, show, S, invoke, listen, win.

const A = {
  items: [], fmt: "zip", levels: [], pwOk: false, level: 6, pw: "", pw2: "", showPw: false,
  splitBytes: null, name: "", outDir: "", suggestedFor: "",
  archive: null, listing: null, needPw: false, openPw: "", pwMsg: "", listErr: null, loading: false,
  sel: null, dest: "", overwrite: false, onlyList: false,
  op: null, done: null, createReady: null,
};
const FORMAT_NAMES = { zip: "zip", "7z": "7z", "tar.gz": "tar.gz", "tar.zst": "tar.zst", zst: "zst", tar: "tar" };
const ARCHIVE_RE = /\.(zip|7z|zst|tgz|tzst|tar|gz)$|\.part-\d{3}$/i;
const SPLITS = [
  { v: null, l: "ללא פיצול" },
  { v: 100 * 1048576, l: "100MB" },
  { v: 700 * 1048576, l: "700MB" },
  { v: 1073741824, l: "1GB" },
  { v: 1992294400, l: "1.85GB", n: "כמו הספרייה" },
  { v: 4294967295, l: "4GB", n: "מתאים ל-FAT32" },
];

// ---------- רכיב רשימה נפתחת בעיצוב של התוכנה ----------
function dropdown(items, value, onChange) {
  const wrap = el("div", "dd");
  const btn = el("button", "dd-btn");
  const txt = el("span");
  btn.append(txt, el("span", "chev"));
  const list = el("div", "dd-list"); list.hidden = true;
  const label = (it) => it.l;
  const paint = () => { const it = items.find((x) => x.v === value) || items[0]; txt.textContent = label(it) + (it.n ? ` · ${it.n}` : ""); };
  const build = () => {
    list.textContent = "";
    items.forEach((it) => {
      const row = el("div", "dd-item" + (it.v === value ? " sel" : ""));
      row.append(el("span", null, label(it)));
      if (it.n) row.append(el("span", "nt", it.n));
      row.onclick = (e) => { e.stopPropagation(); value = it.v; paint(); close(); onChange(it.v); };
      list.append(row);
    });
  };
  const close = () => { list.hidden = true; wrap.classList.remove("open", "up"); };
  btn.onclick = (e) => {
    e.stopPropagation();
    const was = list.hidden;
    document.querySelectorAll(".dd.open").forEach((d) => d.classList.remove("open")); document.querySelectorAll(".dd-list").forEach((l) => (l.hidden = true));
    if (!was) return;
    build(); list.hidden = false; wrap.classList.add("open");
    const r = btn.getBoundingClientRect();
    if (r.bottom + 220 > window.innerHeight - 70) wrap.classList.add("up");
    const cur = list.querySelector(".sel"); if (cur) cur.scrollIntoView({ block: "nearest" });
  };
  wrap.append(btn, list); paint();
  return wrap;
}
document.addEventListener("click", () => {
  document.querySelectorAll(".dd.open").forEach((d) => { d.classList.remove("open", "up"); d.querySelector(".dd-list").hidden = true; });
});

function field(labelText, node, hint) {
  const f = el("div", "field");
  if (labelText) f.append(el("div", "lbl", labelText));
  f.append(node);
  if (hint) f.append(el("div", "hintline", hint));
  return f;
}
function inputEl(type, value, onInput, placeholder) {
  const i = document.createElement("input");
  i.className = "input"; i.type = type; i.value = value || ""; if (placeholder) i.placeholder = placeholder;
  i.autocomplete = "off"; i.spellcheck = false;
  i.oninput = () => onInput(i.value);
  return i;
}
const iso = (t) => `\u2066${t}\u2069`; // מבודד כיוון לטקסט לועזי בתוך עברית
// שם קובץ בתוך רשימה עברית: הסיומת הלועזית נשארת מימין לשמאל ולא מתהפכת
const fmtName = (n) => n.replace(/(\.[A-Za-z0-9_-]{1,10})$/, (m) => iso(m));
const errText = (e) => (e && e.message) || String(e);

// ---------- כניסה מהמסך הראשי ----------
$("go-tools").onclick = () => renderHub();
function renderHub() {
  S.mode = "tools";
  const list = $("hub-list"); list.textContent = "";
  A.hub = A.hub || "create";
  const opts = [
    { id: "create", icon: IC.archive, value: "דחיסת קבצים ותיקיות", sub: "zip, 7z, tar.gz, tar.zst ו-zst. אפשר גם סיסמה ופיצול לחלקים." },
    { id: "open", icon: IC.folder, value: "פתיחה וחילוץ ארכיון", sub: "רשימת הקבצים, חילוץ של הכל או של נבחרים, ובדיקת שלמות." },
  ];
  opts.forEach((o) => {
    const c = card({ icon: o.icon, value: o.value, sub: o.sub, cls: "pick" + (A.hub === o.id ? " sel" : ""), mark: true });
    c.onclick = () => { list.querySelectorAll(".card").forEach((x) => x.classList.remove("sel")); c.classList.add("sel"); A.hub = o.id; };
    list.append(c);
  });
  show("s-hub");
}
$("hub-next").onclick = () => (A.hub === "open" ? startOpenFlow() : startCreateFlow());

// ---------- גרירה ושחרור ----------
listen("tauri://drag-drop", async (ev) => {
  const paths = (ev.payload && ev.payload.paths) || [];
  if (!paths.length) return;
  const cur = document.querySelector(".screen:not([hidden])");
  const id = cur ? cur.id : "";
  if (id === "s-c-files") return addPaths(paths);
  if (id === "s-o-pick") return chooseArchive(paths[0]);
  if (paths.length === 1 && /\.(db|sqlite)$/i.test(paths[0]) && ["s-welcome", "s-hub", "s-d-pick"].includes(id)) { startDbFlow(); return chooseDb(paths[0]); }
  if (id === "s-welcome" || id === "s-hub") {
    if (paths.length === 1 && ARCHIVE_RE.test(paths[0])) { startOpenFlow(); return chooseArchive(paths[0]); }
    startCreateFlow(); return addPaths(paths);
  }
});

// =====================================================================
// דחיסה
// =====================================================================
function startCreateFlow() { S.mode = "create"; renderItems(); show("s-c-files"); }

async function addPaths(paths) {
  let infos = [];
  try { infos = await invoke("describe_paths", { paths }); } catch (e) { return; }
  infos.forEach((n) => { if (!A.items.some((x) => x.path === n.path)) A.items.push(n); });
  renderItems();
}
function renderItems() {
  const box = $("c-items"); box.textContent = "";
  const desc = document.querySelector("#s-c-files .desc");
  if (!A.items.length) {
    desc.textContent = "הוסף קבצים ותיקיות, או גרור אותם לכאן.";
    box.append(card({ icon: IC.warn, value: "עדיין לא נבחרו קבצים", sub: "אפשר להוסיף כמה שרוצים." }));
  } else {
    const total = A.items.reduce((a, x) => a + x.size, 0);
    desc.textContent = `${A.items.length} פריטים · ${human(total)}`;
    A.items.forEach((it, i) => {
      const c = card({ icon: it.isDir ? IC.folder : IC.archive, value: it.name, ltrValue: true, sub: it.isDir ? `תיקייה · ${it.files} קבצים · ${human(it.size)}` : human(it.size) });
      const x = el("button", "xbtn", "✕"); x.title = "הסרה"; x.onclick = () => { A.items.splice(i, 1); renderItems(); };
      c.append(x); box.append(c);
    });
  }
  const row = el("div", "row2");
  const b1 = el("button", "btn tonal", "הוספת קבצים…"); b1.onclick = async () => addPaths((await invoke("pick_files")).map((x) => x.path));
  const b2 = el("button", "btn tonal", "הוספת תיקייה…"); b2.onclick = async () => addPaths((await invoke("pick_dirs")).map((x) => x.path));
  row.append(b1, b2); box.append(row);
  $("c-files-next").disabled = !A.items.length;
}
$("c-files-next").onclick = () => renderFormats();

function renderFormats() {
  const single = A.items.length === 1 && !A.items[0].isDir;
  if (A.fmt === "zst" && !single) A.fmt = "zip";
  const box = $("c-formats"); box.textContent = "";
  const opts = [
    { id: "zip", value: "zip", sub: "הכי נפוץ. נפתח כמעט בכל מחשב.", side: "אפשר להוסיף סיסמה" },
    { id: "7z", value: "7z", sub: `דחיסה חזקה יותר מ-zip. נפתח ב-${iso("7-Zip")} ובכלי הזה.`, side: "אפשר להוסיף סיסמה" },
    { id: "tar.gz", value: "tar.gz", sub: "נפוץ בלינוקס ובמק. ללא סיסמה." },
    { id: "tar.zst", value: "tar.zst", sub: "מהיר ודוחס היטב. ללא סיסמה." },
    { id: "zst", value: "zst (קובץ בודד)", sub: single ? "דוחס קובץ אחד, באותו אופן שבו נבנית הספרייה. ללא סיסמה." : "זמין רק כשנבחר קובץ אחד.", disabled: !single },
  ];
  opts.forEach((o) => {
    const c = card({ icon: IC.archive, value: o.value, sub: o.sub, side: o.side, cls: o.disabled ? "" : "pick" + (A.fmt === o.id ? " sel" : ""), mark: !o.disabled });
    if (o.disabled) c.style.opacity = ".55";
    else c.onclick = () => { box.querySelectorAll(".card").forEach((x) => x.classList.remove("sel")); c.classList.add("sel"); A.fmt = o.id; };
    box.append(c);
  });
  show("s-c-format");
}
$("c-format-next").onclick = () => renderOpts();

async function renderOpts() {
  let lv;
  try { lv = await invoke("arc_levels", { format: A.fmt }); } catch (e) { return failA(errText(e)); }
  A.levels = lv.levels; A.pwOk = lv.password;
  if (!A.levels.some((l) => l.level === A.level)) A.level = lv.default;
  if (!A.pwOk) { A.pw = ""; A.pw2 = ""; }
  const key = A.items.map((x) => x.path).join("|");
  if (A.suggestedFor !== key) {
    const sg = await invoke("suggest_create", { paths: A.items.map((x) => x.path) });
    A.name = sg.name; A.outDir = sg.dir; A.suggestedFor = key;
  }
  const box = $("c-opts"); box.textContent = "";
  const items = A.levels.map((l) => ({ v: l.level, l: `${l.level}${l.label ? ` (${l.label})` : ""}`, n: l.note || null }));
  box.append(field("רמת דחיסה", dropdown(items, A.level, (v) => (A.level = v))));

  const pwBox = el("div", "field"); box.append(pwBox);
  const paintPw = () => {
    pwBox.textContent = "";
    pwBox.append(el("div", "lbl", "סיסמה (אופציונלי)"));
    if (!A.pwOk) { pwBox.append(el("div", "hintline", "הפורמט הזה אינו תומך בסיסמה. לסיסמה בחר zip או 7z.")); return; }
    const row = el("div", "pwrow");
    const inp = inputEl(A.showPw ? "text" : "password", A.pw, (v) => { A.pw = v; paintPw2(); });
    const eye = el("button", "xbtn eye", A.showPw ? "הסתר" : "הצג"); eye.title = "הצגה או הסתרה"; eye.onclick = () => { A.showPw = !A.showPw; paintPw(); };
    row.append(inp, eye); pwBox.append(row);
    pw2Box = el("div", "field"); pwBox.append(pw2Box); paintPw2();
    const warn = el("div", "hintline", "סיסמה בעברית עלולה לא להיפתח בתוכנות אחרות (במיוחד zip ב-Windows). לתאימות מרבית מומלצות אותיות לועזיות וספרות.");
    const upd = () => (warn.hidden = !/[^\x00-\x7f]/.test(A.pw));
    inp.addEventListener("input", upd); pwBox.append(warn); upd();
    if (A.fmt === "zip") pwBox.append(el("div", "hintline", `קובץ zip מוצפן נפתח ב-${iso("7-Zip")} ובכלי הזה, אבל לא בסייר הקבצים של Windows.`));
  };
  let pw2Box;
  const paintPw2 = () => {
    pw2Box.textContent = "";
    if (!A.pw) return;
    pw2Box.append(inputEl(A.showPw ? "text" : "password", A.pw2, (v) => (A.pw2 = v), "הקלד שוב את הסיסמה"));
  };
  paintPw();

  box.append(field("פיצול לחלקים", dropdown(SPLITS.map((s) => ({ v: s.v, l: s.l, n: s.n })), A.splitBytes, (v) => (A.splitBytes = v)),
    "החלקים נשמרים עם קובץ manifest, באותו פורמט של ספריית אוצריא."));
  box.append(field("שם הארכיון", inputEl("text", A.name, (v) => (A.name = v))));
  const dest = el("div", "field"); box.append(dest);
  const paintDest = () => {
    dest.textContent = "";
    dest.append(card({ icon: IC.folder, label: "תיקיית יעד", value: A.outDir, ltrValue: true }));
    const b = el("button", "btn tonal wide", "שינוי תיקיית יעד…");
    b.onclick = async () => { const p = await invoke("arc_pick_dest", { start: A.outDir }); if (p) { A.outDir = p; paintDest(); } };
    dest.append(b);
  };
  paintDest();
  show("s-c-opts");
}
$("c-opts-next").onclick = () => {
  const n = A.name.trim();
  if (!n) return flash("c-opts", "נא להקליד שם לארכיון.");
  if (/[\\/:*?"<>|]/.test(n)) return flash("c-opts", "שם הארכיון לא יכול להכיל את התווים \\ / : * ? \" < > |");
  if (A.pwOk && A.pw && A.pw !== A.pw2) return flash("c-opts", "הסיסמאות אינן זהות.");
  renderCreateReady();
};
function flash(boxId, text) {
  const b = $(boxId); let a = b.querySelector(".alert");
  if (!a) { a = el("div", "alert"); b.prepend(a); }
  a.className = "alert"; a.textContent = text; b.scrollTop = 0;
}

async function renderCreateReady() {
  const box = $("c-ready"); box.textContent = "";
  const total = A.items.reduce((a, x) => a + x.size, 0);
  const lv = A.levels.find((l) => l.level === A.level);
  const split = SPLITS.find((s) => s.v === A.splitBytes);
  let exists = false, free = null;
  try { exists = await invoke("arc_exists", { outDir: A.outDir, name: A.name.trim(), format: A.fmt, split: !!A.splitBytes }); free = await invoke("arc_free", { dir: A.outDir }); } catch (e) { /* ממשיכים */ }
  A.overwrite = exists;
  box.append(card({ icon: IC.archive, label: "ייווצר", value: `${A.name.trim()}.${A.fmt}`, ltrValue: true, sub: `${A.items.length} פריטים · ${human(total)}` }));
  box.append(card({ icon: IC.options, label: "הגדרות", value: `${FORMAT_NAMES[A.fmt]} · רמה ${A.level}${lv && lv.label ? ` (${lv.label})` : ""}`,
    sub: [A.pw ? "מוצפן בסיסמה" : "ללא סיסמה", split && split.v ? `פיצול ל-${split.l}` : "קובץ אחד"].join(" · ") }));
  box.append(card({ icon: IC.folder, label: "תיקיית יעד", value: A.outDir, ltrValue: true, sub: free != null ? `מקום פנוי: ${human(free)}` : null }));
  let canStart = true;
  if (exists) { const a = el("div", "alert warn", `הקובץ ${A.name.trim()}.${A.fmt} כבר קיים ביעד ויוחלף.`); box.append(a); }
  if (free != null && free < (64 << 20)) { box.append(el("div", "alert", "אין מספיק מקום פנוי ביעד.")); canStart = false; }
  else if (free != null && free < total) box.append(el("div", "alert warn", "המקום הפנוי קטן מגודל המקור. אם הדחיסה לא תצליח מספיק, הפעולה תיעצר."));
  $("c-start").disabled = !canStart;
  show("s-c-ready");
}
$("c-start").onclick = async () => {
  beginProgress("create", "דוחס…", "אפשר לעצור בכל רגע, לא יישאר קובץ חלקי.");
  try {
    await invoke("start_create", { opts: {
      inputs: A.items.map((x) => x.path), outDir: A.outDir, name: A.name.trim(), format: A.fmt, level: A.level,
      password: A.pwOk && A.pw ? A.pw : null, splitBytes: A.splitBytes, overwrite: A.overwrite,
    } });
  } catch (e) { failA(errText(e)); }
};

// =====================================================================
// פתיחה
// =====================================================================
function startOpenFlow() { S.mode = "open"; renderOpenPick(); show("s-o-pick"); }

async function chooseArchive(path) {
  A.archive = path; A.listing = null; A.needPw = false; A.openPw = ""; A.pwMsg = ""; A.listErr = null; A.sel = null;
  await tryList();
}
async function tryList() {
  A.loading = true; A.listErr = null; renderOpenPick();
  try {
    A.listing = await invoke("list_archive", { path: A.archive, password: A.openPw || null });
    A.needPw = false; A.pwMsg = "";
    A.sel = new Set(A.listing.entries.map((e) => e.name));
  } catch (e) {
    A.listing = null;
    if (e && e.code === "password") { A.needPw = true; A.pwMsg = "הארכיון מוצפן. הקלד את הסיסמה."; }
    else if (e && e.code === "wrong_password") { A.needPw = true; A.pwMsg = "הסיסמה שגויה, נסה שוב."; }
    else A.listErr = errText(e);
  }
  A.loading = false; renderOpenPick();
}
function renderOpenPick() {
  const box = $("o-pick"); box.textContent = "";
  const name = A.archive ? A.archive.split(/[\\/]/).pop() : null;
  if (!A.archive) box.append(card({ icon: IC.warn, value: "עדיין לא נבחר ארכיון", sub: "בחר קובץ או גרור אותו לחלון." }));
  else {
    const l = A.listing;
    const sub = A.loading ? "קורא את הארכיון…" : l ? `${FORMAT_NAMES[l.format]} · ${l.entries.length} פריטים · ${human(l.total)}` : A.listErr ? A.listErr : A.pwMsg;
    box.append(card({ icon: IC.archive, value: name, ltrValue: true, sub, cls: l ? "sel" : A.listErr ? "bad" : "", mark: !!l }));
  }
  if (A.needPw && !A.loading) {
    const row = el("div", "pwrow");
    const inp = inputEl("password", A.openPw, (v) => (A.openPw = v), "סיסמה");
    inp.onkeydown = (e) => { if (e.key === "Enter") tryList(); };
    row.append(inp); box.append(row);
    const b = el("button", "btn tonal wide", "פתיחה עם הסיסמה"); b.onclick = tryList; box.append(b);
    setTimeout(() => inp.focus(), 0);
  }
  const pick = el("button", "btn tonal wide", A.archive ? "בחירת ארכיון אחר…" : "בחירת ארכיון…");
  pick.onclick = async () => { const p = await invoke("pick_archive"); if (p) chooseArchive(p); };
  box.append(pick);
  $("o-pick-next").disabled = !A.listing || A.loading;
}
$("o-pick-next").onclick = () => renderEntries();

const MAX_ROWS = 5000;
function renderEntries() {
  const l = A.listing, box = $("o-list"); box.textContent = "";
  document.getElementById("o-list-desc").textContent = `${l.entries.length} פריטים · ${human(l.total)}`;
  if (l.namesFixed) box.append(el("div", "alert warn", "שמות הקבצים בארכיון נשמרו בקידוד ישן, והכלי תיקן אותם לעברית."));
  if (l.entries.length > MAX_ROWS) {
    box.append(card({ icon: IC.warn, value: "ארכיון גדול מאוד", sub: `יש בו ${l.entries.length} פריטים, ולכן לא ניתן לבחור קבצים ברשימה. ייחלץ הכל.` }));
    A.sel = new Set(l.entries.map((e) => e.name)); show("s-o-list"); return;
  }
  const wrap = el("div", "entries");
  const head = el("label", "selall"); const all = document.createElement("input"); all.type = "checkbox"; all.checked = A.sel.size === l.entries.length;
  head.append(all, el("span", null, "בחר הכל")); wrap.append(head);
  const rows = [];
  l.entries.forEach((e) => {
    const r = el("label", "entry"); const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = A.sel.has(e.name);
    cb.onchange = () => { cb.checked ? A.sel.add(e.name) : A.sel.delete(e.name); all.checked = A.sel.size === l.entries.length; updateNext(); };
    const nm = nameNode(e.name + (e.isDir && !e.name.endsWith("/") ? "/" : ""));
    r.append(cb, nm, el("span", "sz", e.isDir ? "" : human(e.size))); wrap.append(r); rows.push([cb, e]);
  });
  all.onchange = () => { rows.forEach(([cb, e]) => { cb.checked = all.checked; all.checked ? A.sel.add(e.name) : A.sel.delete(e.name); }); updateNext(); };
  box.append(wrap);
  const updateNext = () => { $("o-list-next").disabled = A.sel.size === 0; };
  updateNext(); show("s-o-list");
}
function selectedInfo() {
  const l = A.listing; const all = A.sel.size === l.entries.length;
  const chosen = l.entries.filter((e) => A.sel.has(e.name));
  return { all, count: chosen.length, size: chosen.filter((e) => !e.isDir).reduce((a, e) => a + e.size, 0) };
}
$("o-list-next").onclick = () => renderDest();

async function renderDest() {
  const box = $("o-dest"); box.textContent = "";
  if (!A.dest || A.destFor !== A.archive) { A.dest = (await invoke("suggest_extract", { archive: A.archive })).dir; A.destFor = A.archive; }
  const si = selectedInfo(); A.overwrite = A.overwrite || false;
  document.getElementById("o-dest-desc").textContent = `${si.count} פריטים · ${human(si.size)}`;
  let free = null; try { free = await invoke("arc_free", { dir: A.dest }); } catch (e) { /* ממשיכים */ }
  box.append(card({ icon: IC.folder, label: "תיקיית יעד", value: A.dest, ltrValue: true, sub: free != null ? `מקום פנוי: ${human(free)}` : null }));
  const chg = el("button", "btn tonal wide", "שינוי תיקיית יעד…");
  chg.onclick = async () => { const p = await invoke("arc_pick_dest", { start: A.dest }); if (p) { A.dest = p; renderDest(); } };
  box.append(chg);
  const l = el("label", "check"); const cb = document.createElement("input"); cb.type = "checkbox"; cb.checked = A.overwrite; cb.onchange = () => (A.overwrite = cb.checked);
  l.append(cb, el("span", null, "החלף קבצים קיימים עם אותו שם")); box.append(l);
  const t = el("button", "btn ghost wide", "בדיקת שלמות בלבד, בלי לחלץ");
  t.onclick = () => runTest(); box.append(t);
  if (free != null && free < si.size + (32 << 20)) { box.append(el("div", "alert", `אין מספיק מקום פנוי: נדרשים ${human(si.size)} ופנויים ${human(free)}.`)); $("o-extract").disabled = true; }
  else $("o-extract").disabled = false;
  show("s-o-dest");
}
$("o-extract").onclick = async () => {
  const si = selectedInfo();
  beginProgress("extract", "מחלץ…", "אפשר לעצור בכל רגע. קבצים שחולצו במלואם נשארים.");
  try {
    await invoke("start_extract", { opts: { archive: A.archive, dest: A.dest, selected: si.all ? null : [...A.sel], password: A.openPw || null, overwrite: A.overwrite } });
  } catch (e) { failA(errText(e)); }
};
async function runTest() {
  beginProgress("test", "בודק את הארכיון…", "קורא את כל הנתונים ומאמת סכומי ביקורת, בלי לכתוב קבצים.");
  try { await invoke("start_test", { archive: A.archive, password: A.openPw || null }); } catch (e) { failA(errText(e)); }
}

// =====================================================================
// התקדמות, סיום ושגיאה (משותף)
// =====================================================================
function beginProgress(op, title, sub) {
  A.op = op;
  $("a-pct").textContent = "0%"; $("a-bar-fill").style.width = "0%";
  $("a-prog-meta").textContent = ""; $("a-prog-speed").textContent = ""; $("a-prog-size").textContent = "";
  $("a-prog-title").textContent = title; $("a-prog-sub").textContent = sub; $("a-stop").disabled = false;
  show("s-a-progress");
}
$("a-stop").onclick = () => { $("a-stop").disabled = true; invoke("cancel"); };
listen("arc-progress", (ev) => {
  const p = ev.payload; const pct = p.total ? Math.min(100, (p.done / p.total) * 100) : 0;
  $("a-pct").textContent = `${Math.floor(pct)}%`; $("a-bar-fill").style.width = `${pct}%`;
  $("a-prog-meta").textContent = p.current || "";
  const eta = p.speed > 0 ? Math.max(0, (p.total - p.done) / p.speed) : 0;
  $("a-prog-speed").textContent = `${human(p.speed)} בשנייה · נותרו כ-${dur(eta)}`;
  $("a-prog-size").textContent = `${human(p.done)} מתוך ${human(p.total)}`;
});
listen("arc-finished", (ev) => {
  const d = (A.done = ev.payload); const box = $("a-done-cards"); box.textContent = "";
  if (d.kind === "create") {
    $("a-done-title").textContent = "הארכיון נוצר";
    const saved = d.inputSize > 0 ? Math.max(0, Math.round((1 - d.size / d.inputSize) * 100)) : 0;
    box.append(card({ icon: IC.archive, label: "קובץ", value: d.name, ltrValue: true, sub: d.parts > 1 ? `${d.parts} חלקים, ועוד קובץ manifest` : null }));
    box.append(card({ icon: IC.parts, label: "גודל", value: `${human(d.inputSize)} ← ${human(d.size)}`, sub: `${d.files} קבצים · חיסכון של ${saved}%` }));
  } else if (d.kind === "extract") {
    $("a-done-title").textContent = "החילוץ הסתיים";
    box.append(card({ icon: IC.folder, label: "יעד", value: d.output, ltrValue: true }));
    box.append(card({ icon: IC.parts, label: "חולצו", value: `${d.files} קבצים`, sub: human(d.size) }));
    if (d.skippedExisting) box.append(el("div", "alert warn", `${d.skippedExisting} קבצים דולגו כי כבר קיימים ביעד.`));
    if (d.skippedUnsafe) box.append(el("div", "alert", `${d.skippedUnsafe} פריטים נחסמו כי ניסו לכתוב מחוץ ליעד.`));
  } else {
    $("a-done-title").textContent = "הארכיון תקין";
    box.append(card({ icon: IC.archive, label: "ארכיון", value: d.name, ltrValue: true }));
    box.append(card({ icon: IC.check, label: "נבדקו", value: `${d.files} קבצים`, sub: human(d.size) }));
  }
  box.append(card({ icon: IC.sync, label: "משך הפעולה", value: dur(d.seconds) }));
  $("a-reveal").hidden = d.kind === "test"; show("s-a-done");
});
listen("arc-failed", (ev) => {
  const { cancelled, code, message } = ev.payload;
  $("a-err-badge").className = "badge " + (cancelled ? "warn" : "bad");
  $("a-err-title").textContent = cancelled ? "הפעולה נעצרה" : "משהו השתבש";
  $("a-err-msg").textContent = code === "password" ? "הארכיון מוצפן. חזור והקלד את הסיסמה." : message; show("s-a-error");
});
function failA(msg) { $("a-err-badge").className = "badge bad"; $("a-err-title").textContent = "משהו השתבש"; $("a-err-msg").textContent = msg; show("s-a-error"); }
$("a-reveal").onclick = () => A.done && invoke("reveal", { path: A.done.output });
$("a-finish").onclick = () => win.close();
$("a-err-close").onclick = () => show("s-welcome");
$("a-retry").onclick = () => (A.op === "create" ? renderCreateReady() : A.op === "extract" || A.op === "test" ? renderDest() : show("s-welcome"));
