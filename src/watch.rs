//! Watching a directory for new files to add as windows.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Detects files that appear in one directory after start-up.
///
/// Only regular, non-hidden files directly inside the directory are
/// considered (no recursion). Files already present at start-up, and files
/// named on the command line, are never reported as new.
pub struct DirWatcher {
    dir: PathBuf,
    /// If set, only files with this extension are reported.
    ext: Option<OsString>,
    /// Absolute paths we have already seen or been given.
    known: HashSet<PathBuf>,
    /// Files closed for inactivity -> when they were closed.
    dismissed: HashMap<PathBuf, SystemTime>,
}

impl DirWatcher {
    /// `initial` are the files from the command line.
    pub fn new(dir: PathBuf, ext: Option<OsString>, initial: &[PathBuf]) -> Self {
        let mut known: HashSet<PathBuf> = initial.iter().map(|p| absolute(p)).collect();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            known.extend(entries.flatten().map(|e| absolute(&e.path())));
        }
        DirWatcher {
            dir,
            ext,
            known,
            dismissed: HashMap::new(),
        }
    }

    /// Remember a window closed for inactivity so it can come back if the
    /// file is written to again.
    pub fn dismiss(&mut self, path: &Path) {
        self.dismissed.insert(absolute(path), SystemTime::now());
    }

    /// Paths to open now: newly created files, plus dismissed files that have
    /// been modified since they were closed.
    pub fn poll(&mut self) -> Vec<PathBuf> {
        let mut found = Vec::new();

        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            let mut fresh: Vec<PathBuf> = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                if !entry.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                if let Some(ext) = &self.ext
                    && path.extension() != Some(ext.as_os_str())
                {
                    continue;
                }
                if self.known.insert(absolute(&path)) {
                    fresh.push(self.display_path(&path));
                }
            }
            // read_dir order is arbitrary; keep new windows in a stable order.
            fresh.sort();
            found.extend(fresh);
        }

        let mut gone = Vec::new();
        for (abs, since) in &self.dismissed {
            match std::fs::metadata(abs).and_then(|m| m.modified()) {
                Err(_) => gone.push(abs.clone()),
                Ok(mtime) if mtime > *since => gone.push(abs.clone()),
                Ok(_) => {}
            }
        }
        for abs in gone {
            let revived = std::fs::metadata(&abs).is_ok();
            self.dismissed.remove(&abs);
            if revived {
                found.push(self.display_path(&abs));
            }
        }
        found
    }

    /// Path for a file in the watched directory, written the way the user
    /// would have typed it (no leading `./` for the current directory).
    fn display_path(&self, path: &Path) -> PathBuf {
        match path.file_name() {
            Some(name) if self.dir == Path::new(".") => PathBuf::from(name),
            Some(name) => self.dir.join(name),
            None => path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    /// A unique, empty temp directory removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("wag-test-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ignores_existing_and_command_line_files() {
        let t = TempDir::new("existing");
        fs::write(t.path("old.log"), "x").unwrap();
        fs::write(t.path("given.log"), "x").unwrap();
        let mut w = DirWatcher::new(t.0.clone(), None, &[t.path("given.log")]);
        assert!(w.poll().is_empty());
    }

    #[test]
    fn detects_new_files_once() {
        let t = TempDir::new("new");
        let mut w = DirWatcher::new(t.0.clone(), None, &[]);
        fs::write(t.path("b.log"), "x").unwrap();
        fs::write(t.path("a.txt"), "x").unwrap();
        assert_eq!(w.poll(), vec![t.path("a.txt"), t.path("b.log")]);
        assert!(w.poll().is_empty());
    }

    #[test]
    fn extension_filter() {
        let t = TempDir::new("ext");
        let mut w = DirWatcher::new(t.0.clone(), Some("log".into()), &[]);
        fs::write(t.path("a.log"), "x").unwrap();
        fs::write(t.path("b.txt"), "x").unwrap();
        fs::write(t.path("noext"), "x").unwrap();
        assert_eq!(w.poll(), vec![t.path("a.log")]);
    }

    #[test]
    fn skips_dotfiles_and_directories() {
        let t = TempDir::new("skip");
        let mut w = DirWatcher::new(t.0.clone(), None, &[]);
        fs::write(t.path(".hidden"), "x").unwrap();
        fs::create_dir(t.path("sub")).unwrap();
        fs::write(t.path("sub").join("inner.log"), "x").unwrap();
        assert!(w.poll().is_empty());
    }

    #[test]
    fn dismissed_file_returns_only_after_modification() {
        let t = TempDir::new("dismiss");
        let f = t.path("a.log");
        fs::write(&f, "x").unwrap();
        // Make the file look older than the moment we dismiss it.
        let old = SystemTime::now() - Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let mut w = DirWatcher::new(t.0.clone(), None, &[f.clone()]);
        w.dismiss(&f);
        assert!(w.poll().is_empty(), "unmodified file must stay closed");

        fs::File::options()
            .append(true)
            .open(&f)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(w.poll(), vec![f.clone()]);
        assert!(w.poll().is_empty(), "revived once only");
    }

    #[test]
    fn dismissed_file_that_vanishes_is_forgotten() {
        let t = TempDir::new("vanish");
        let f = t.path("a.log");
        fs::write(&f, "x").unwrap();
        let mut w = DirWatcher::new(t.0.clone(), None, &[f.clone()]);
        w.dismiss(&f);
        fs::remove_file(&f).unwrap();
        assert!(w.poll().is_empty());
        assert!(w.dismissed.is_empty());
    }
}
