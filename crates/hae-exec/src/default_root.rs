//! Default `--input-root`/`--output-root`, shared by the three executables.

use std::path::PathBuf;

/// The root used when `--input-root` or `--output-root` is omitted.
///
/// Outside Windows this is always `/tmp`; `TMPDIR` is not consulted. On Windows
/// it is the system temporary directory, resolved to the plain drive form
/// (`C:\…`, no `\\?\` prefix, no trailing separator, long names) that the path
/// policy accepts. Only this default is normalized; paths given by the user are
/// still checked exactly as written.
pub fn default_root() -> PathBuf {
    #[cfg(windows)]
    {
        let temp = std::env::temp_dir();
        [temp.canonicalize().ok(), Some(temp.clone())]
            .into_iter()
            .flatten()
            .find_map(|path| plain_drive_path(path.to_str()?))
            .map_or(temp, PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/tmp")
    }
}

/// `\\?\C:\a\` or `C:\a\` -> `C:\a`. `None` for anything that is not an
/// absolute drive path (UNC, device and relative forms).
#[cfg(any(windows, test))]
fn plain_drive_path(path: &str) -> Option<String> {
    let plain = path.strip_prefix(r"\\?\").unwrap_or(path);
    let bytes = plain.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != br":\" {
        return None;
    }
    let (drive, tail) = plain.split_at(3);
    Some(format!("{drive}{}", tail.trim_end_matches('\\')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_directory_spellings_become_plain_drive_paths() {
        for (raw, plain) in [
            (r"C:\Users\me\Temp\", r"C:\Users\me\Temp"),
            (r"\\?\C:\Users\한글\Temp", r"C:\Users\한글\Temp"),
            (r"d:\tmp", r"d:\tmp"),
            (r"C:\", r"C:\"),
            (r"\\?\C:\", r"C:\"),
        ] {
            assert_eq!(plain_drive_path(raw).as_deref(), Some(plain), "{raw}");
        }
        for raw in [
            r"\\?\UNC\server\share",
            r"\\server\share",
            r"\\.\C:\x",
            "C:relative",
            "C:/x",
            "한:\\x",
            "/tmp",
            "",
        ] {
            assert_eq!(plain_drive_path(raw), None, "{raw}");
        }
    }
}
