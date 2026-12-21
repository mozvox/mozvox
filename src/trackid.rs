//! Identifies a track by its content, so the history, favorites and library
//! agree on a track wherever its file lives: the first 64 bits of a SHA-256
//! over the file's size and its first and last 64 KiB.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

const EDGE: u64 = 64 << 10;

/// The id of the file at `path`.
pub fn file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let mut h = Sha256::new();
    h.update(format!("{size}:").as_bytes());
    let mut buf = vec![0u8; EDGE as usize];
    let n = read_full(&mut f, &mut buf)?;
    h.update(&buf[..n]);
    if size > EDGE {
        f.seek(SeekFrom::Start(size - EDGE))?;
        let n = read_full(&mut f, &mut buf)?;
        h.update(&buf[..n]);
    }
    let sum = h.finalize();
    Ok(sum[..8].iter().map(|b| format!("{b:02x}")).collect())
}

fn read_full(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}
