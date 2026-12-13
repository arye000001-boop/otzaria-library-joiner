//! פענוח תוכן השורות: כל שורה היא מסגרת zstd אחת, דחוסה עם מילון שנמצא בטבלה `zstd_dict` של ה-DB.

use crate::{msg, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use zstd::bulk::Decompressor;
use zstd::zstd_safe;

/// אותו תקרה כמו בקליינט של אוצריא (LineContentCodec.maxLineBytes).
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct LineDecoder {
    dicts: HashMap<u32, Decompressor<'static>>,
    compressed: bool,
}

impl LineDecoder {
    pub(crate) fn new(conn: &Connection) -> Result<Self> {
        let compressed = crate::has_table(conn, "zstd_dict");
        let mut dicts = HashMap::new();
        if compressed {
            let mut st = conn.prepare("SELECT id, dict FROM zstd_dict ORDER BY id")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            for r in rows {
                let (id, dict) = r?;
                let d = Decompressor::with_dictionary(&dict)?;
                // המפתח הוא מזהה המילון כפי שמופיע בכותרת המסגרת
                let key = zstd_safe::get_dict_id_from_dict(&dict)
                    .map(|n| n.get())
                    .unwrap_or(id as u32);
                dicts.insert(key, d);
            }
        }
        Ok(LineDecoder { dicts, compressed })
    }

    /// מחזיר את הטקסט (HTML) של שורה, מפוענח.
    pub(crate) fn decode(&mut self, raw: &rusqlite::types::ValueRef<'_>) -> Result<String> {
        use rusqlite::types::ValueRef;
        match raw {
            ValueRef::Text(t) => Ok(String::from_utf8_lossy(t).to_string()),
            ValueRef::Blob(b) if !self.compressed => Ok(String::from_utf8_lossy(b).to_string()),
            ValueRef::Blob(b) => {
                if b.is_empty() {
                    return Ok(String::new());
                }
                let id = zstd_safe::get_dict_id_from_frame(b).map(|n| n.get());
                let cap = match zstd_safe::get_frame_content_size(b) {
                    Ok(Some(n)) if (n as usize) <= MAX_LINE_BYTES => n as usize,
                    _ => MAX_LINE_BYTES,
                };
                let dec = match id.and_then(|i| self.dicts.get_mut(&i)) {
                    Some(d) => d,
                    None => return msg("שורה דחוסה עם מילון שאינו נמצא ב-DB"),
                };
                let bytes = dec
                    .decompress(b, cap.max(1))
                    .map_err(|e| crate::Error::Msg(format!("פענוח שורה נכשל: {e}")))?;
                Ok(String::from_utf8_lossy(&bytes).to_string())
            }
            ValueRef::Null => Ok(String::new()),
            _ => Ok(String::new()),
        }
    }
}

/// הופך HTML של שורה לטקסט פשוט: מסיר תגיות, ממיר ישויות נפוצות ושומר על שבירות שורה.
pub(crate) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                let mut tag = String::new();
                for t in chars.by_ref() {
                    if t == '>' {
                        break;
                    }
                    tag.push(t);
                }
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_lowercase();
                if matches!(
                    name.as_str(),
                    "br" | "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li"
                ) && !out.ends_with('\n')
                {
                    out.push('\n');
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
                        "nbsp" => Some(' '),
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
                    Some(r) => out.push(r),
                    None => {
                        out.push('&');
                        out.push_str(&ent);
                        if closed {
                            out.push(';');
                        }
                    }
                }
            }
            c => out.push(c),
        }
    }
    out.trim().to_string()
}
