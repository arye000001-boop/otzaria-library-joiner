"use strict";
const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;
const win = T.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

const S = { mode: "join", action: "join", scan: null, set: null, file: null, done: null, info: null };

// ---------- עזרים ----------
function human(n) {
  const u = ["B", "KB", "MB", "GB", "TB"]; let v = n, i = 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  const t = i === 0 ? `${n} B` : `${v.toFixed(v >= 100 ? 0 : 1)} ${u[i]}`;
  return `\u2066${t}\u2069`; // מבודד כיוון: המספר והיחידה לא מתהפכים בתוך טקסט עברי
}
function dur(sec) {
  sec = Math.max(0, Math.round(sec));
  if (sec < 60) return `${sec} שניות`;
  const m = Math.floor(sec / 60), s = sec % 60;
  if (m < 60) return `${m} דקות${s ? ` ו-${s} שניות` : ""}`;
  return `${Math.floor(m / 60)} שעות ו-${m % 60} דקות`;
}
function el(tag, cls, text) { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; }
function ltr(text) { const s = el("span", "ltr", text); return s; }

// ---- נתיבים ארוכים: קיצור באמצע כמו בתוכנות מקצועיות (הנתיב המלא ב-tooltip) ----
function pathNode(text) {
  const n = el("span", "path", text);
  n.dataset.full = text; n.title = text;
  return n;
}
let _fitCtx = null;
function measure(el0, text) {
  if (!_fitCtx) _fitCtx = document.createElement("canvas").getContext("2d");
  const cs = getComputedStyle(el0);
  _fitCtx.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
  return _fitCtx.measureText(text).width;
}
function shortenPath(el0, full, maxW) {
  if (measure(el0, full) <= maxW) return full;
  const sep = full.includes("\\") ? "\\" : "/";
  const parts = full.split(/[\\/]/);
  const root = parts[0] === "" ? sep : parts[0] + sep; // "C:\\" או "/"
  const rest = parts.slice(parts[0] === "" ? 1 : 1).filter((x) => x !== "");
  // כמה שיותר מקטעים מהסוף, אחרי root + "…"
  for (let k = Math.min(rest.length, 8); k >= 1; k--) {
    const cand = (rest.length > k ? root + "…" + sep : root) + rest.slice(rest.length - k).join(sep);
    if (measure(el0, cand) <= maxW) return cand;
  }
  // גם המקטע האחרון ארוך מדי: קיצור באמצע שומר על הסיומת
  const last = rest.length ? rest[rest.length - 1] : full;
  const tailKeep = Math.min(14, Math.max(4, Math.floor(last.length / 3)));
  let head = Math.max(2, last.length - tailKeep - 1);
  while (head > 1) {
    const cand = last.slice(0, head) + "…" + last.slice(last.length - tailKeep);
    if (measure(el0, cand) <= maxW) return cand;
    head--;
  }
  return "…" + last.slice(Math.max(0, last.length - 8));
}
function fitPaths() {
  document.querySelectorAll(".path[data-full]").forEach((n) => {
    if (!n.offsetParent) return;
    const full = n.dataset.full;
    n.textContent = shortenPath(n, full, n.clientWidth - 1);
  });
}
let _fitQueued = false;
new MutationObserver(() => {
  if (_fitQueued) return;
  _fitQueued = true;
  requestAnimationFrame(() => { _fitQueued = false; fitPaths(); });
}).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"] });

// ---- שם קובץ או נתיב ברשימה עברית ----
// כל מקטע בנפרד: מקטע בלי עברית נשאר משמאל לימין ("photo.jpg"), ובמקטע עברי הסיומת הלועזית היא יחידה אחת (".txt") צמודה לשם.
const HE = /[\u0590-\u05FF]/;
function nameNode(name) {
  const wrap = el("span", "nm"); wrap.title = name;
  if (!HE.test(name)) { const b = document.createElement("bdi"); b.dir = "ltr"; b.textContent = name; wrap.append(b); return wrap; } // בלי עברית: הכל משמאל לימין
  const segs = name.split("/");
  segs.forEach((seg, i) => {
    if (i > 0) wrap.append(document.createTextNode("/"));
    if (!seg) return;
    if (!HE.test(seg)) { const b = document.createElement("bdi"); b.dir = "ltr"; b.textContent = seg; wrap.append(b); return; }
    const m = seg.match(/^(.*?)(\.[A-Za-z0-9_-]{1,10})$/);
    if (!m || !m[1]) { const b = document.createElement("bdi"); b.textContent = seg; wrap.append(b); return; }
    const base = document.createElement("bdi"); base.textContent = m[1];
    const ext = document.createElement("bdi"); ext.dir = "ltr"; ext.className = "ext"; ext.textContent = m[2];
    wrap.append(base, ext);
  });
  return wrap;
}
// קודי הגליפים בפונט Fluent System Icons (תת-קבוצה)
const IC = { archive: 0xf436, parts: 0xf4d3, folder: 0xf42f, options: 0xf588, sync: 0xf191, box: 0xe1bc, warn: 0xf86a, check: 0xf295 };
function glyph(code, filled) { const i = el("i", "fi" + (filled ? " fif" : ""), String.fromCodePoint(code)); return i; }
// סדר הכרטיס כמו במסייע (מימין לשמאל): סימון (אם יש), אריח אייקון, טקסט.
function card({ icon, label, value, sub, side, ltrValue, cls, mark }) {
  const c = el("div", "card " + (cls || ""));
  if (mark) c.append(el("div", "mark radio"));
  const tile = el("div", "tile"); tile.append(glyph(icon || IC.archive, icon === IC.check)); c.append(tile);
  const ct = el("div", "ct");
  if (label) ct.append(el("div", "l", label));
  const v = el("div", "v"); if (ltrValue) v.append(pathNode(value)); else v.textContent = value; ct.append(v);
  if (sub) { const sd = el("div", "s"); (Array.isArray(sub) ? sub : [sub]).forEach((p) => sd.append(typeof p === "string" ? document.createTextNode(p) : ltr(p.n))); ct.append(sd); }
  if (side) ct.append(el("div", "f", side));
  c.append(ct);
  return c;
}
function stepLabel(n, total) { return `שלב ${n} מתוך ${total}`; }
function show(id) {
  document.querySelectorAll(".screen").forEach((s) => (s.hidden = s.id !== id));
  const MAPS = {
    join: { "s-pick": 1, "s-action": 2, "s-ready": 3, "s-progress": 4 },
    create: { "s-c-files": 1, "s-c-format": 2, "s-c-opts": 3, "s-c-ready": 4, "s-a-progress": 5 },
    open: { "s-o-pick": 1, "s-o-list": 2, "s-o-dest": 3, "s-a-progress": 4 },
    db: { "s-d-pick": 1, "s-d-mode": 2, "s-d-tree": 3, "s-d-action": 4, "s-d-ready": 5, "s-d-progress": 6 },
    dbadd: { "s-d-pick": 1, "s-d-mode": 2, "s-d-add": 3, "s-d-progress": 4 },
  };
  const map = MAPS[S.mode] || MAPS.join;
  const total = Math.max(...Object.values(map));
  const step = map[id];
  document.querySelectorAll(`#${id} .dots`).forEach((d) => {
    d.textContent = "";
    for (let i = 1; i <= total; i++) d.append(el("i", i === step ? "on" : ""));
  });
  document.querySelectorAll(`#${id} .steplabel`).forEach((l) => (l.textContent = step ? stepLabel(step, total) : ""));
}
document.querySelectorAll("[data-back]").forEach((b) => b.addEventListener("click", () => show(b.dataset.back)));

// ---------- חלון ----------
$("btn-min").onclick = () => win.minimize();
$("btn-close").onclick = () => win.close();

// ---------- הרכבה: בחירה ----------
async function loadScan(path) {
  try {
    S.scan = path ? await invoke("scan_dir", { path }) : await invoke("scan");
  } catch (e) { return fail(String(e)); }
  renderSets();
  show("s-pick");
}
function renderSets() {
  const list = $("set-list"); list.textContent = "";
  S.set = null; $("pick-next").disabled = true;
  const { sets, dir } = S.scan;
  const h = $("pick-hint"); h.textContent = "נסרקה התיקייה: "; h.append(ltr(dir));
  if (!sets.length) {
    list.append(card({ icon: IC.warn, value: "לא נמצאו חלקי ספרייה", sub: "הנח את הקובץ הזה ליד קבצי part-000 ו-part-001, או בחר תיקייה אחרת." }));
    list.append(otherFolderButton());
    return;
  }
  sets.forEach((s) => {
    const sub = s.problem ? s.problem
      : `${s.parts.length} חלקים · ${human(s.total)} · ${s.hasManifest ? "מניפסט נמצא ✓" : "ללא מניפסט"}`;
    const c = card({ icon: IC.archive, value: s.archive, ltrValue: true, sub, cls: s.problem ? "bad" : "pick", mark: !s.problem });
    if (!s.problem) {
      c.onclick = () => {
        list.querySelectorAll(".card").forEach((x) => x.classList.remove("sel"));
        c.classList.add("sel"); S.set = s; $("pick-next").disabled = false;
      };
    }
    list.append(c);
  });
  const ok = sets.filter((s) => !s.problem);
  list.append(otherFolderButton());
  if (ok.length === 1) list.querySelector(".card.pick").click();
}
$("go-join").onclick = () => { S.mode = "join"; loadScan(); };
function otherFolderButton() {
  const b = el("button", "btn tonal wide", "בחירת תיקייה אחרת…");
  b.onclick = async () => { const p = await invoke("pick_folder"); if (p) loadScan(p); };
  return b;
}
$("pick-next").onclick = () => renderActions();

// ---------- מה לעשות: הרכבה או חילוץ ישר ----------
function renderActions() {
  const s = S.set, list = $("action-list"); list.textContent = "";
  const canExtract = !!s.extractName;
  S.action = "join";
  const opts = [
    { id: "join", icon: IC.archive, value: "הרכבה לקובץ אחד", ltrName: s.archive,
      sub: ["מחבר את החלקים אל ", { n: s.archive }, " ומאמת. מהיר, וחוסך מקום."], side: `מקום נדרש: ${human(s.total)}` },
    { id: "extract", icon: IC.parts, value: "חילוץ ישר לקובץ DB", ltrName: s.extractName,
      sub: canExtract ? ["מחבר ופותח בבת אחת אל ", { n: s.extractName }, ", בלי קובץ ביניים."] : "זמין רק לקבצי zst.",
      side: canExtract ? `מקום נדרש: ${s.contentSize ? human(s.contentSize) : "כ-" + human(s.total * 4)}` : null, disabled: !canExtract },
  ];
  opts.forEach((o) => {
    const c = card({ icon: o.icon, value: o.value, sub: o.sub, side: o.side, cls: o.disabled ? "bad" : "pick", mark: !o.disabled });
    if (o.disabled) c.classList.remove("bad"), (c.style.opacity = ".55");
    else c.onclick = () => {
      list.querySelectorAll(".card").forEach((x) => x.classList.remove("sel"));
      c.classList.add("sel"); S.action = o.id;
    };
    list.append(c);
  });
  list.querySelector(".card.pick").click();
  show("s-action");
}
$("action-next").onclick = () => renderReady();

// ---------- מוכנים ----------
function addDelCheck(box, enabled) {
  if (!enabled) return;
  const l = el("label", "check"); const i = document.createElement("input"); i.type = "checkbox";
  i.onchange = () => (S.delAfter = i.checked);
  l.append(i, el("span", null, "מחק את החלקים אחרי הרכבה מוצלחת ומאומתת")); box.append(l);
}
async function renderReady() {
  const box = $("ready-cards"); box.textContent = "";
  const alert = el("div", "alert"); alert.hidden = true;
  let canStart = true, need;
  // שם הקובץ שייווצר, ומצב תיקיית הפלט הנוכחית (היא יכולה להשתנות בין פעם לפעם)
  const outName = S.action === "extract" ? S.set.extractName : S.set.archive;
  let info;
  try { info = await invoke("out_info", { names: [outName] }); } catch (e) { return fail(String(e)); }
  const { free, outDir } = info;
  S.overwrite = info.exists[0];
  {
    const s = S.set, ex = S.action === "extract";
    need = (ex ? (s.contentSize || s.total * 4) : s.total) + (64 << 20);
    $("ready-title").textContent = ex ? "מוכנים לחלץ" : "מוכנים להרכיב";
    $("ready-hint").textContent = "בדוק שהכל נראה כמו שצריך ולחץ על התחל.";
    box.append(card({ icon: IC.archive, label: "ייווצר הקובץ", value: outName, ltrValue: true, sub: ex && s.contentSize ? human(s.contentSize) : null }));
    box.append(card({ icon: IC.parts, label: "חלקים", value: `${s.parts.length} חלקים · ${human(s.total)}` }));
    box.append(card({ icon: IC.check, label: "אימות",
      value: s.hasManifest ? "SHA-256 מול המניפסט" : "אין מניפסט — לא ניתן לאמת",
      sub: ex ? "וגם סכום הביקורת הפנימי של zstd" : null }));
    if (S.overwrite) note(alert, `הקובץ ${outName} כבר קיים בתיקייה ויוחלף.`, true);
    else if (!s.hasManifest) note(alert, `לא נמצא קובץ מניפסט, ה${ex ? "חילוץ" : "הרכבה"} יתבצע בלי אימות מול המניפסט. מומלץ לשים אותו ליד החלקים.`, true);
    S.delAfter = false; addDelCheck(box, s.hasManifest);
    $("start").textContent = ex ? "התחל חילוץ" : "התחל הרכבה";
  }
  box.append(card({ icon: IC.folder, label: "תיקיית הפלט", value: outDir, ltrValue: true,
    sub: free != null ? `מקום פנוי: ${human(free)}` : null }));
  const chg = el("button", "btn tonal wide", "שינוי תיקיית הפלט…");
  chg.onclick = async () => {
    try { if (await invoke("pick_out_dir", { names: [outName] })) renderReady(); }
    catch (e) { note(alert, String(e), false); }
  };
  box.append(chg);
  if (!info.isDefault) {
    const rst = el("button", "btn ghost wide", "חזרה לתיקיית התוכנה");
    rst.onclick = async () => { await invoke("reset_out_dir", { names: [outName] }); renderReady(); };
    box.append(rst);
  }
  if (free != null && free < need) {
    note(alert, `אין מספיק מקום פנוי בתיקייה: נדרשים ${human(need)} ופנויים ${human(free)}.`, false);
    canStart = false;
  }
  box.append(alert);
  $("start").disabled = !canStart;
  show("s-ready");
}
function note(a, text, warn) { a.textContent = text; a.hidden = false; a.className = "alert" + (warn ? " warn" : ""); }
$("ready-back").onclick = () => show("s-action");

// ---------- ריצה ----------
$("start").onclick = async () => {
  $("pct").textContent = "0%"; $("bar-fill").style.width = "0%";
  $("prog-meta").textContent = ""; $("prog-size").textContent = ""; $("prog-speed").textContent = "";
  $("stop").disabled = false;
  if (S.action === "extract") {
    $("prog-title").textContent = "מחלץ את הספרייה…"; $("prog-sub").textContent = "מחבר ופותח בבת אחת, בלי קובץ ביניים.";
  } else {
    $("prog-title").textContent = "מרכיב את הספרייה…"; $("prog-sub").textContent = "אפשר לעצור בכל רגע, לא יישאר קובץ חלקי.";
  }
  show("s-progress");
  try {
    await invoke("start_join", { dir: S.set.dir, archive: S.set.archive, overwrite: S.overwrite, action: S.action });
  } catch (e) { fail(String(e)); }
};
$("stop").onclick = () => { $("stop").disabled = true; invoke("cancel"); };

listen("progress", (ev) => {
  const p = ev.payload; const pct = p.total ? (p.done / p.total) * 100 : 0;
  $("pct").textContent = `${Math.floor(pct)}%`; $("bar-fill").style.width = `${pct}%`;
  if (p.phase === "join") $("prog-meta").textContent = `מחבר חלק ${p.partIndex + 1} מתוך ${p.partCount}`;
  else if (p.phase === "extract") $("prog-meta").textContent = `מחלץ מחלק ${p.partIndex + 1} מתוך ${p.partCount}`;
  else $("prog-meta").textContent = "דוחס…";
  const eta = p.speed > 0 ? (p.total - p.done) / p.speed : 0;
  $("prog-speed").textContent = `${human(p.speed)} בשנייה · נותרו כ-${dur(eta)}`;
  $("prog-size").textContent = `${human(p.done)} מתוך ${human(p.total)}`;
});
listen("finished", async (ev) => {
  const d = (S.done = ev.payload);
  const box = $("done-cards"); box.textContent = "";
  box.append(card({ icon: IC.archive, label: "קובץ", value: d.name, ltrValue: true }));
  box.append(card({ icon: IC.parts, label: "גודל", value: human(d.size) }));
  box.append(card({ icon: IC.check, label: "אימות", value: d.verified ? "אומת מול המניפסט ✓" : "לא אומת (אין מניפסט)", sub: d.sha256 ? "\u2066SHA-256: " + d.sha256.slice(0, 16) + "…\u2069" : null }));
  box.append(card({ icon: IC.sync, label: "משך הפעולה", value: dur(d.seconds) }));
  if (d.partsDeletable) {
    const b = el("button", "btn tonal wide", d.kind === "extract" ? "מחק את החלקים (נשמר רק קובץ ה-DB)" : "מחק את החלקים (נשמר רק הקובץ המורכב)");
    b.id = "del-now";
    b.onclick = () => { if (b.dataset.armed) return deleteParts(); b.dataset.armed = "1"; b.textContent = "לחץ שוב לאישור המחיקה"; };
    box.append(b);
  }
  show("s-done");
  if (d.partsDeletable && S.delAfter) await deleteParts();
});
listen("failed", (ev) => {
  const { cancelled, message } = ev.payload;
  $("err-badge").className = "badge " + (cancelled ? "warn" : "bad");
  $("err-title").textContent = cancelled ? "הפעולה נעצרה" : "משהו השתבש";
  $("err-msg").textContent = message; show("s-error");
});
function fail(msg) { $("err-badge").className = "badge bad"; $("err-title").textContent = "משהו השתבש"; $("err-msg").textContent = msg; show("s-error"); }

async function deleteParts() {
  const b = $("del-now") || el("button");
  try { const n = await invoke("delete_parts", { dir: S.set.dir, archive: S.set.archive, action: S.action }); b.textContent = `נמחקו ${n} קבצים`; }
  catch (e) { b.textContent = String(e); }
  b.disabled = true;
}
$("reveal").onclick = () => S.done && invoke("reveal", { path: S.done.output });
$("finish").onclick = () => win.close();
$("retry").onclick = () => (S.set ? renderReady() : show("s-welcome"));
$("err-close").onclick = () => show("s-welcome");
