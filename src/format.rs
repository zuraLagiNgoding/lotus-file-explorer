//! Pure helpers: size formatting, natural sorting, file name validation.
//! Kept free of Windows / Slint dependencies so they are unit-testable.

use std::cmp::Ordering;

/// Human readable size, e.g. "0 bytes", "12.3 KB", "4.1 GB" (1 KB = 1024 bytes,
/// as in Explorer).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return if bytes == 1 {
            "1 byte".into()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{:.1} {}", (value * 10.0).floor() / 10.0, UNITS[unit])
    } else {
        format!("{:.0} {}", value.floor(), UNITS[unit])
    }
}

/// Case-insensitive "natural" comparison: digit runs compare numerically, so
/// "file2" < "file10" (matches Explorer's ordering for common cases).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let na = take_digits(&mut ai);
                let nb = take_digits(&mut bi);
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta
                    .len()
                    .cmp(&tb.len())
                    .then_with(|| ta.cmp(tb))
                    .then_with(|| na.len().cmp(&nb.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let la = ca.to_lowercase();
                let lb = cb.to_lowercase();
                let ord = la.cmp(lb);
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        s.push(c);
        it.next();
    }
    s
}

/// Validates a new file or folder name. Returns a user-facing message on error.
pub fn validate_file_name(name: &str) -> Result<(), String> {
    const INVALID: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if name.trim().is_empty() {
        return Err("The name can't be empty.".into());
    }
    if name == "." || name == ".." {
        return Err("This name is reserved.".into());
    }
    if name
        .chars()
        .any(|c| INVALID.contains(&c) || (c as u32) < 32)
    {
        return Err(
            "A file name can't contain any of the following characters: \\ / : * ? \" < > |".into(),
        );
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("A file name can't end with a space or a period.".into());
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err(format!("\"{name}\" is a reserved device name in Windows."));
    }
    if name.chars().count() > 255 {
        return Err("The name is too long.".into());
    }
    Ok(())
}

/// Picks "base", "base (2)", "base (3)", ... for which `exists` returns false.
pub fn unique_name(stem: &str, ext: &str, exists: impl Fn(&str) -> bool) -> String {
    let make = |n: u32| {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        if ext.is_empty() {
            format!("{stem}{suffix}")
        } else {
            format!("{stem}{suffix}.{ext}")
        }
    };
    (1..10_000)
        .map(make)
        .find(|candidate| !exists(candidate))
        .unwrap_or_else(|| make(10_000))
}

/// Byte length of the part of a file name before its extension (used to
/// pre-select only the stem when renaming, like Explorer).
pub fn stem_len(name: &str, is_dir: bool) -> usize {
    if is_dir {
        return name.len();
    }
    match name.rfind('.') {
        Some(0) | None => name.len(),
        Some(i) => i,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 bytes");
        assert_eq!(format_size(1), "1 byte");
        assert_eq!(format_size(1023), "1023 bytes");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(20 * 1024), "20 KB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn natural_order() {
        let mut names = vec![
            "file10.txt",
            "File2.txt",
            "file1.txt",
            "alpha",
            "Beta",
            "file02.txt",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec![
                "alpha",
                "Beta",
                "file1.txt",
                "File2.txt",
                "file02.txt",
                "file10.txt"
            ]
        );
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "ab"), Ordering::Less);
    }

    #[test]
    fn name_validation() {
        assert!(validate_file_name("report.docx").is_ok());
        assert!(validate_file_name("").is_err());
        assert!(validate_file_name("   ").is_err());
        assert!(validate_file_name("a/b").is_err());
        assert!(validate_file_name("what?").is_err());
        assert!(validate_file_name("name.").is_err());
        assert!(validate_file_name("CON").is_err());
        assert!(validate_file_name("con.txt").is_err());
        assert!(validate_file_name("console.txt").is_ok());
        assert!(validate_file_name("..").is_err());
    }

    #[test]
    fn unique_names() {
        let taken = ["New folder", "New folder (2)"];
        assert_eq!(
            unique_name("New folder", "", |n| taken.contains(&n)),
            "New folder (3)"
        );
        assert_eq!(unique_name("Doc", "txt", |_| false), "Doc.txt");
        assert_eq!(unique_name("Doc", "txt", |n| n == "Doc.txt"), "Doc (2).txt");
    }

    #[test]
    fn stems() {
        assert_eq!(stem_len("photo.jpg", false), 5);
        assert_eq!(stem_len(".gitignore", false), 10);
        assert_eq!(stem_len("archive.tar.gz", false), 11);
        assert_eq!(stem_len("my.folder", true), 9);
    }
}
