use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

const RESERVED_WIN_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validate an untrusted peer-supplied relative path so it cannot escape the destination root
/// or create reserved/unsafe filenames on Windows, macOS, or Linux.
pub fn sanitize_rel_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        bail!("empty path");
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        bail!("absolute path rejected: {raw:?}");
    }
    if raw.contains('\0') || raw.contains(':') {
        bail!("invalid character in path: {raw:?}");
    }
    let mut out = PathBuf::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            bail!("unsafe path segment {seg:?} in {raw:?}");
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            bail!("trailing dot or space rejected in segment {seg:?}");
        }
        if seg.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            bail!("disallowed character in segment {seg:?}");
        }
        let stem = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
        if RESERVED_WIN_NAMES.contains(&stem.as_str()) {
            bail!("reserved device name rejected: {seg:?}");
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        bail!("empty sanitized path");
    }
    Ok(out)
}

/// Verify that no existing path component of `rel` beneath `root` is a symlink.
/// `root` itself is not checked because users may choose a symlinked Downloads directory.
pub fn ensure_no_symlink_under(root: &Path, rel: &Path) -> Result<()> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!("symlink rejected in destination path: {}", cur.display());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Replace `dest` with `tmp` without leaving `dest` deleted if rename fails.
pub fn atomic_replace(tmp: &Path, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(tmp, dest)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if !tmp.exists() {
            bail!("replacement temp file missing: {}", tmp.display());
        }
        if !dest.exists() {
            std::fs::rename(tmp, dest)?;
            return Ok(());
        }
        let mut bak_os = dest.as_os_str().to_os_string();
        bak_os.push(".rlsend.bak");
        let bak = PathBuf::from(bak_os);
        let _ = std::fs::remove_file(&bak);
        std::fs::rename(dest, &bak)?;
        match std::fs::rename(tmp, dest) {
            Ok(()) => {
                let _ = std::fs::remove_file(&bak);
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::rename(&bak, dest);
                Err(e.into())
            }
        }
    }
}

/// Find a non-colliding sibling path like `name (1).ext`.
pub fn rename_on_conflict(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1u64.. {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("u64 exhausted")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_safe_nested_paths() {
        assert_eq!(
            sanitize_rel_path("folder/sub/archive.tar.gz").unwrap(),
            PathBuf::from("folder").join("sub").join("archive.tar.gz")
        );
        assert_eq!(sanitize_rel_path("file.txt").unwrap(), PathBuf::from("file.txt"));
    }

    #[test]
    fn rejects_traversal_and_unsafe_paths() {
        for bad in [
            "",
            "/etc/passwd",
            "\\server\\share\\x",
            "../secret",
            "a/../../b",
            "a/./b",
            "a//b",
            "C:\\Windows\\win.ini",
            "foo:stream",
            "CON",
            "nul.txt",
            "dir/COM1/a",
            "bad.",
            "bad ",
            "a\0b",
            "a|b",
        ] {
            assert!(sanitize_rel_path(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
