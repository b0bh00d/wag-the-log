//! Command-line arguments and the pure helpers used to validate them.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Parser, ValueEnum};

/// Tail one or more files, each in its own window.
///
/// Click a window to give it the top half of the screen; click it again (or
/// click another window) to change it. Press Tab to toggle line wrapping, ? for
/// a list of key shortcuts, and Esc to quit.
#[derive(Parser)]
#[command(name = "wag", version)]
pub struct Cli {
    /// Files to tail
    #[arg(required = true, num_args = 1..)]
    pub files: Vec<PathBuf>,

    /// Close windows whose file has had no activity for this long
    ///
    /// A whole number followed by `s` (seconds), `m` (minutes) or `h` (hours),
    /// e.g. `30s`, `5m`, `2h`. Activity is the file's last-modified time. By
    /// default windows are kept until the app exits.
    ///
    /// Each window then shows a bar on its border, counting down the time left:
    /// it refills whenever the file is written to, and the window closes when it
    /// empties.
    #[arg(short, long, value_name = "DURATION", value_parser = parse_duration)]
    pub timeout: Option<Duration>,

    /// Also add new files that appear in the files' most common directory
    ///
    /// `extension`: only new files with the same extension as the given files
    /// (which must all share one extension). `directory`: any new file. Only
    /// files created after start-up are added; subdirectories are not scanned.
    #[arg(short, long, value_name = "MODE")]
    pub watch: Option<Watch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Watch {
    /// New files with the same extension as the files on the command line
    Extension,
    /// Any new file in the directory
    Directory,
}

/// Parse `<digits>s|m|h` into a non-zero [`Duration`].
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    const HELP: &str = "expected a whole number followed by s, m or h (e.g. 30s, 5m, 2h)";
    let s = s.trim();
    let Some(unit) = s.chars().last() else {
        return Err(HELP.into());
    };
    let multiplier: u64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        _ => return Err(format!("`{s}`: {HELP}")),
    };
    let digits = &s[..s.len() - 1];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("`{s}`: {HELP}"));
    }
    let n: u64 = digits
        .parse()
        .map_err(|_| format!("`{s}`: number is too large"))?;
    let secs = n
        .checked_mul(multiplier)
        .ok_or_else(|| format!("`{s}`: duration is too large"))?;
    if secs == 0 {
        return Err(format!("`{s}`: duration must be greater than zero"));
    }
    Ok(Duration::from_secs(secs))
}

/// The parent directory of `path`; an empty parent means the current directory.
fn parent_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// The directory that contains the most of the given files.
///
/// Directories are compared in absolute form (so `a.log` and `./a.log` agree)
/// without touching the file system. Ties go to the directory seen first on
/// the command line. The returned path keeps the form the user typed, so
/// titles for files found there look consistent with the rest.
pub fn common_dir(paths: &[PathBuf]) -> Option<PathBuf> {
    // key -> (count, first index, directory as typed)
    let mut counts: HashMap<PathBuf, (usize, usize, PathBuf)> = HashMap::new();
    for (i, p) in paths.iter().enumerate() {
        let dir = parent_of(p);
        let key = std::path::absolute(&dir).unwrap_or_else(|_| dir.clone());
        counts.entry(key).or_insert((0, i, dir)).0 += 1;
    }
    counts
        .into_values()
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, _, dir)| dir)
}

/// The extension all `paths` share, or an error describing the mismatch.
pub fn shared_extension(paths: &[PathBuf]) -> Result<OsString> {
    let first = paths.first().and_then(|p| p.extension());
    if !paths.iter().all(|p| p.extension() == first) {
        let mut seen: Vec<String> = Vec::new();
        for p in paths {
            let label = p.extension().map_or_else(
                || "(none)".to_string(),
                |e| format!(".{}", e.to_string_lossy()),
            );
            if !seen.contains(&label) {
                seen.push(label);
            }
        }
        bail!(
            "--watch extension requires all files to have the same extension, but found: {}",
            seen.join(", ")
        );
    }
    match first {
        Some(ext) => Ok(ext.to_os_string()),
        None => bail!("--watch extension requires the files to have an extension"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn duration_units() {
        assert_eq!(parse_duration("30s"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("5m"), Ok(Duration::from_secs(300)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7200)));
        assert_eq!(parse_duration(" 1m "), Ok(Duration::from_secs(60)));
    }

    #[test]
    fn duration_rejects_bad_input() {
        for bad in [
            "", "10", "s", "0s", "0h", "5x", "-3m", "1.5m", "5 m", "m5", "+5s", "5S",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(parse_duration("99999999999999999999s").is_err());
        assert!(parse_duration("18446744073709551615h").is_err());
    }

    #[test]
    fn common_dir_picks_most_frequent() {
        let paths = [p("/a/x.log"), p("/b/y.log"), p("/b/z.log")];
        assert_eq!(common_dir(&paths), Some(p("/b")));
    }

    #[test]
    fn common_dir_tie_goes_to_first() {
        let paths = [p("/b/x.log"), p("/a/y.log"), p("/a/z.log"), p("/b/w.log")];
        assert_eq!(common_dir(&paths), Some(p("/b")));
    }

    #[test]
    fn common_dir_treats_relative_forms_alike() {
        let paths = [p("one.log"), p("./two.log"), p("/elsewhere/three.log")];
        // `one.log` and `./two.log` share the current directory.
        assert_eq!(common_dir(&paths), Some(p(".")));
    }

    #[test]
    fn common_dir_empty() {
        assert_eq!(common_dir(&[]), None);
    }

    #[test]
    fn extension_shared() {
        assert_eq!(
            shared_extension(&[p("a/x.log"), p("b/y.log")]).unwrap(),
            OsString::from("log")
        );
    }

    #[test]
    fn extension_mismatch_lists_all() {
        let err = shared_extension(&[p("x.log"), p("y.txt"), p("z")]).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".log") && msg.contains(".txt") && msg.contains("(none)"),
            "{msg}"
        );
    }

    #[test]
    fn extension_none_is_an_error() {
        assert!(shared_extension(&[p("x"), p("y")]).is_err());
    }
}
