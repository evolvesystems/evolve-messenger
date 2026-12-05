//! Mail "Attach" in the desktop app (EVO-BUG, John 29 Nov: "Command plugin:dialog|open not allowed by ACL").
//! The OS file picker is opened HERE, in Rust, and only the files the person picks are read and returned. A page on
//! evolvepreneuriq.app (or any *.evolvepreneuriq.app tenant site) can therefore ask for a picker but can never hand us a path:
//! there is no "read this path" command and no dialog permission granted to the remote window. Pure helpers are std-only (unit-tested).
use std::path::Path;

pub const MAX_FILES: usize = 20;
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 60 * 1024 * 1024;

#[derive(serde::Serialize)]
pub struct Picked {
    pub name: String,
    /// Standard base64 of the file's bytes (a JSON number array of a 25 MB file would be ~100 MB over IPC).
    pub data: String,
}

/// Extensions for the picker filter from the page: letters and digits only, at most 12 characters, at most 30 of them.
pub fn clean_extensions(raw: &[String]) -> Vec<String> {
    raw.iter()
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.len() <= 12 && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .take(30)
        .collect()
}

/// The file's own name, never a path.
pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "attachment".to_string())
}

/// Err with a plain sentence when one more file of `size` bytes would break a limit.
pub fn check_limits(count_so_far: usize, total_so_far: u64, size: u64) -> Result<(), String> {
    if count_so_far >= MAX_FILES {
        return Err(format!("Pick at most {MAX_FILES} files at a time."));
    }
    if size > MAX_FILE_BYTES {
        return Err(format!("A file is larger than {} MB.", MAX_FILE_BYTES / 1024 / 1024));
    }
    if total_so_far + size > MAX_TOTAL_BYTES {
        return Err(format!("The files together are larger than {} MB.", MAX_TOTAL_BYTES / 1024 / 1024));
    }
    Ok(())
}

pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Read the picked paths (each must be a regular file) into `Picked`, within the limits.
pub fn read_picked(paths: &[std::path::PathBuf]) -> Result<Vec<Picked>, String> {
    let mut out = Vec::new();
    let mut total = 0u64;
    for p in paths {
        let meta = std::fs::metadata(p).map_err(|e| format!("Could not open {}: {e}", file_name(p)))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file.", file_name(p)));
        }
        check_limits(out.len(), total, meta.len())?;
        let bytes = std::fs::read(p).map_err(|e| format!("Could not read {}: {e}", file_name(p)))?;
        total += bytes.len() as u64;
        out.push(Picked { name: file_name(p), data: base64(&bytes) });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn extensions_are_cleaned_and_junk_is_dropped() {
        let raw = vec![".PDF".to_string(), " png ".to_string(), "a/b".to_string(), "".to_string(), "x".repeat(13), "doc*".to_string()];
        assert_eq!(clean_extensions(&raw), vec!["pdf", "png"]);
    }

    #[test]
    fn a_name_never_carries_a_path() {
        assert_eq!(file_name(Path::new("/home/me/secret/report.pdf")), "report.pdf");
        assert_eq!(file_name(Path::new("")), "attachment");
    }

    #[test]
    fn limits_stop_too_many_too_big_and_too_much() {
        assert!(check_limits(0, 0, 1).is_ok());
        assert!(check_limits(MAX_FILES, 0, 1).is_err());
        assert!(check_limits(0, 0, MAX_FILE_BYTES + 1).is_err());
        assert!(check_limits(1, MAX_TOTAL_BYTES - 5, 10).is_err());
    }

    #[test]
    fn a_directory_is_refused_and_a_file_is_read() {
        let dir = std::env::temp_dir().join(format!("evattach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, b"foo").unwrap();
        let ok = read_picked(&[f.clone()]).unwrap();
        assert_eq!((ok[0].name.as_str(), ok[0].data.as_str()), ("a.txt", "Zm9v"));
        assert!(read_picked(&[dir.clone()]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
