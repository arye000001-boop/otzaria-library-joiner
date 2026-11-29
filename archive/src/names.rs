//! זיהוי קידוד של שמות קבצים בארכיוני zip ישנים (בעברית).

/// מפענח שם גולמי מארכיון zip. מחזיר את השם ודגל אם נעשה תיקון מקידוד ישן.
pub fn decode_legacy_name(raw: &[u8]) -> (String, bool) {
    if let Ok(s) = std::str::from_utf8(raw) {
        return (s.to_string(), false);
    }
    let high: Vec<u8> = raw.iter().copied().filter(|b| *b >= 0x80).collect();
    let dos = high.iter().filter(|b| (0x80..=0x9A).contains(*b)).count();
    let win = high.iter().filter(|b| (0xE0..=0xFA).contains(*b)).count();
    let other = high.len() - dos.max(win).min(high.len());
    if dos > win && other == 0 {
        // DOS עברית (CP862): 0x80-0x9A הן האותיות א-ת
        let s: String = raw
            .iter()
            .map(|&b| {
                if (0x80..=0x9A).contains(&b) {
                    char::from_u32(0x05D0 + (b - 0x80) as u32).unwrap()
                } else {
                    b as char
                }
            })
            .collect();
        return (s, true);
    }
    let (s, _, _) = encoding_rs::WINDOWS_1255.decode(raw);
    (s.to_string(), true)
}
