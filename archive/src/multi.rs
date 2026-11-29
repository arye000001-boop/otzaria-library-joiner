//! קורא שמציג כמה קבצים (חלקים) כקובץ אחד שניתן לחיפוש, כך שאפשר לפתוח ארכיון מפוצל בלי להרכיב אותו.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

pub struct MultiFile {
    files: Vec<(File, u64, u64)>, // קובץ, אופסט התחלה, אורך
    total: u64,
    pos: u64,
}

impl MultiFile {
    pub fn open(parts: &[PathBuf]) -> io::Result<Self> {
        let mut files = Vec::new();
        let mut off = 0;
        for p in parts {
            let f = File::open(p)?;
            let len = f.metadata()?.len();
            files.push((f, off, len));
            off += len;
        }
        Ok(MultiFile {
            files,
            total: off,
            pos: 0,
        })
    }
}

impl Read for MultiFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.total || buf.is_empty() {
            return Ok(0);
        }
        let idx = self
            .files
            .partition_point(|(_, start, len)| start + len <= self.pos);
        let (f, start, len) = &mut self.files[idx];
        let inner = self.pos - *start;
        f.seek(SeekFrom::Start(inner))?;
        let want = buf.len().min((*len - inner) as usize);
        let n = f.read(&mut buf[..want])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for MultiFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let np = match to {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(d) => self.total as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if np < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = np as u64;
        Ok(self.pos)
    }
}
