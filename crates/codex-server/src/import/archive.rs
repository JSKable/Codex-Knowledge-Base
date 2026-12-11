//! Reading uploaded archives safely: entry and size limits, nested zips (Notion wraps large
//! exports in an outer zip of "Part-N" zips), and junk files skipped.

use std::io::{Cursor, Read};

/// Total uncompressed bytes accepted from one upload.
pub const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 50_000;

pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

/// Every file in the archive as (path, bytes), with nested zips expanded in place.
pub fn read_zip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = vec![];
    let mut total = 0u64;
    read_into(bytes, "", 0, &mut out, &mut total)?;
    Ok(out)
}

fn read_into(bytes: &[u8], prefix: &str, depth: u8, out: &mut Vec<(String, Vec<u8>)>, total: &mut u64) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("This is not a readable zip file ({e})"))?;
    for i in 0..zip.len() {
        if out.len() >= MAX_ENTRIES {
            return Err(format!("The archive has more than {MAX_ENTRIES} files"));
        }
        let mut f = zip.by_index(i).map_err(|e| format!("Could not read the archive: {e}"))?;
        if f.is_dir() {
            continue;
        }
        let Some(name) = f.enclosed_name().map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
        if skip(&name) {
            continue;
        }
        let remaining = MAX_TOTAL.saturating_sub(*total);
        let mut buf = Vec::with_capacity(f.size().min(remaining).min(64 * 1024 * 1024) as usize);
        (&mut f).take(remaining + 1).read_to_end(&mut buf).map_err(|e| format!("Could not read {name}: {e}"))?;
        *total += buf.len() as u64;
        if *total > MAX_TOTAL {
            return Err("The archive is too large to import (over 2 GB uncompressed)".into());
        }
        let path = format!("{prefix}{name}");
        if name.to_lowercase().ends_with(".zip") && is_zip(&buf) && depth < 2 {
            read_into(&buf, prefix, depth + 1, out, total)?;
        } else {
            out.push((path, buf));
        }
    }
    Ok(())
}

fn skip(name: &str) -> bool {
    name.starts_with("__MACOSX/") || name.split('/').any(|seg| seg == ".DS_Store" || seg.starts_with("._") || seg == "Thumbs.db")
}

/// Join a relative link onto the directory of `from`, resolving `.` and `..`.
pub fn join(from_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if rel.starts_with('/') { vec![] } else { from_dir.split('/').filter(|s| !s.is_empty()).collect() };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

pub fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, f)| f).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    pub fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn nested_zips_are_expanded() {
        let inner = make_zip(&[("A.md", b"# A"), ("__MACOSX/._A.md", b"x")]);
        let outer = make_zip(&[("Export-Part-1.zip", &inner)]);
        let files = read_zip(&outer).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "A.md");
    }

    #[test]
    fn joins() {
        assert_eq!(join("a/b", "../c.md").as_deref(), Some("a/c.md"));
        assert_eq!(join("a", "./b/c.png").as_deref(), Some("a/b/c.png"));
        assert_eq!(join("", "../x"), None);
    }
}
