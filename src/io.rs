use flate2::read::MultiGzDecoder;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// Buffer size for streaming plain and gzip-compressed log files (256 KiB).
const BUF_CAPACITY: usize = 256 * 1024;

/// Returns true if the path ends with `.gz` (case-insensitive).
pub fn is_gzip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gz"))
        .unwrap_or(false)
}

/// Open a file strictly read-only. Plain files and `.gz` files (including
/// concatenated multi-member gzip streams) are handled transparently in pure Rust.
pub fn open_line_reader(path: &Path) -> io::Result<BufReader<Box<dyn Read>>> {
    let file = File::open(path)?;
    if is_gzip_path(path) {
        let gz = MultiGzDecoder::new(BufReader::with_capacity(BUF_CAPACITY, file));
        Ok(BufReader::with_capacity(BUF_CAPACITY, Box::new(gz)))
    } else {
        Ok(BufReader::with_capacity(BUF_CAPACITY, Box::new(file)))
    }
}

/// Stream every line of `path` using a single reusable byte buffer (zero per-line
/// UTF-8 checks or String allocations). Trailing `\n` and `\r\n` are stripped.
/// Callback receives `(1_based_line_no, raw_line_bytes)` and returns `Ok(true)`
/// to continue or `Ok(false)` to stop early.
pub fn for_each_line<F>(path: &Path, mut on_line: F) -> io::Result<()>
where
    F: FnMut(u64, &[u8]) -> io::Result<bool>,
{
    let mut reader = open_line_reader(path)?;
    let mut buf = Vec::with_capacity(4096);
    let mut line_no: u64 = 0;

    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        line_no += 1;
        let mut slice = buf.as_slice();
        if let Some(stripped) = slice.strip_suffix(b"\n") {
            slice = stripped;
        }
        if let Some(stripped) = slice.strip_suffix(b"\r") {
            slice = stripped;
        }
        if !on_line(line_no, slice)? {
            break;
        }
    }
    Ok(())
}
