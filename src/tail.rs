//! Continuous `tail -f`-style reading of a file.
//!
//! Each file is watched by a background polling thread which sends complete
//! lines to the UI thread over a channel.

use std::collections::VecDeque;
use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime};

/// Maximum number of lines retained per window.
const MAX_LINES: usize = 10_000;
/// How much of the end of the file is shown when we first open it.
const INITIAL_BYTES: u64 = 64 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

enum Msg {
    Lines(Vec<String>),
    /// `Some(text)` shows a status/error line; `None` clears it.
    Status(Option<String>),
    /// The file's modification time changed (i.e. there was activity).
    Modified(SystemTime),
}

/// UI-side state for one tailed file.
pub struct Tailer {
    pub path: PathBuf,
    pub lines: VecDeque<String>,
    pub status: Option<String>,
    /// Last time the file was modified (its mtime), or app start if it has
    /// never existed. Used for the inactivity timeout.
    last_activity: SystemTime,
    rx: Receiver<Msg>,
    stop: Arc<AtomicBool>,
}

impl Tailer {
    pub fn spawn(path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_path = path.clone();
        let worker_stop = Arc::clone(&stop);
        thread::spawn(move || watch(&worker_path, &tx, &worker_stop));
        Tailer {
            path,
            lines: VecDeque::new(),
            status: None,
            last_activity: SystemTime::now(),
            rx,
            stop,
        }
    }

    /// How long the file has gone without being modified.
    pub fn idle_for(&self) -> Duration {
        SystemTime::now()
            .duration_since(self.last_activity)
            .unwrap_or_default()
    }

    /// Pull in everything the worker has produced. Returns true if anything changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                Msg::Lines(new) => {
                    self.lines.extend(new);
                    let excess = self.lines.len().saturating_sub(MAX_LINES);
                    self.lines.drain(..excess);
                }
                Msg::Status(s) => self.status = s,
                Msg::Modified(t) => self.last_activity = t,
            }
        }
        changed
    }
}

impl Drop for Tailer {
    /// Tell the polling thread to exit (an idle file would never make a send fail).
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Identity of the underlying file, used to detect rotation (rename + recreate).
#[cfg(unix)]
fn file_id(m: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id(_: &Metadata) -> Option<(u64, u64)> {
    None
}

/// Make a raw line safe to put on the terminal: strip ANSI escape sequences,
/// expand tabs, and drop other control characters.
fn sanitize(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    // CSI: parameters/intermediates, then a final byte in 0x40..=0x7E.
                    for t in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&t) {
                            break;
                        }
                    }
                }
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Append `data` to `pending` and return every complete line now available.
fn extract_lines(pending: &mut Vec<u8>, data: &[u8]) -> Vec<String> {
    pending.extend_from_slice(data);
    let mut lines = Vec::new();
    let mut start = 0;
    while let Some(pos) = pending[start..].iter().position(|&b| b == b'\n') {
        lines.push(sanitize(&pending[start..start + pos]));
        start += pos + 1;
    }
    pending.drain(..start);
    lines
}

/// Read `[from, to)` of the file.
fn read_range(path: &Path, from: u64, to: u64) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(to.saturating_sub(from)).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Worker loop. Returns when the UI side has gone away or `stop` is set.
fn watch(path: &Path, tx: &Sender<Msg>, stop: &AtomicBool) {
    let mut offset: u64 = 0;
    let mut id: Option<(u64, u64)> = None;
    let mut pending: Vec<u8> = Vec::new();
    // True until we have successfully opened the file once; the very first
    // open shows only the tail of the file, later (re)appearances start at 0.
    let mut first = true;
    let mut last_status: Option<String> = None;
    let mut last_modified: Option<SystemTime> = None;

    let mut set_status = |s: Option<String>, tx: &Sender<Msg>| -> bool {
        if s == last_status {
            return true;
        }
        last_status = s.clone();
        tx.send(Msg::Status(s)).is_ok()
    };

    while !stop.load(Ordering::Relaxed) {
        match std::fs::metadata(path) {
            Err(e) => {
                // Missing/unreadable: keep retrying, and start from the top if it comes back.
                id = None;
                offset = 0;
                pending.clear();
                if !set_status(Some(format!("waiting for file: {e}")), tx) {
                    return;
                }
            }
            Ok(meta) => {
                let len = meta.len();
                let new_id = file_id(&meta);
                if let Ok(m) = meta.modified()
                    && last_modified != Some(m)
                {
                    last_modified = Some(m);
                    if tx.send(Msg::Modified(m)).is_err() {
                        return;
                    }
                }
                let mut start_at_top = false;

                if first {
                    first = false;
                    offset = len.saturating_sub(INITIAL_BYTES);
                    // If we started mid-file, discard the partial first line.
                    if offset > 0 {
                        match read_range(path, offset, len) {
                            Ok(buf) => {
                                let skip = buf
                                    .iter()
                                    .position(|&b| b == b'\n')
                                    .map_or(buf.len(), |p| p + 1);
                                offset += skip as u64;
                            }
                            Err(_) => offset = len,
                        }
                    }
                } else if id.is_some() && new_id != id {
                    // Rotated: a different file now lives at this path.
                    start_at_top = true;
                } else if len < offset {
                    // Truncated in place.
                    start_at_top = true;
                } else if id.is_none() {
                    // Reappeared after being missing.
                    start_at_top = true;
                }
                id = new_id;

                let mut marker = Vec::new();
                if start_at_top {
                    offset = 0;
                    pending.clear();
                    marker.push("--- file truncated or rotated ---".to_string());
                }

                let mut ok = true;
                if len > offset {
                    match read_range(path, offset, len) {
                        Ok(buf) => {
                            offset += buf.len() as u64;
                            marker.extend(extract_lines(&mut pending, &buf));
                        }
                        Err(e) => {
                            ok = false;
                            if !set_status(Some(format!("read error: {e}")), tx) {
                                return;
                            }
                        }
                    }
                }
                if !marker.is_empty() && tx.send(Msg::Lines(marker)).is_err() {
                    return;
                }
                if ok && !set_status(None, tx) {
                    return;
                }
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_ansi_and_controls() {
        assert_eq!(sanitize(b"\x1b[31mred\x1b[0m\ttab\r"), "red    tab");
    }

    #[test]
    fn extract_lines_buffers_partial() {
        let mut pending = Vec::new();
        assert_eq!(extract_lines(&mut pending, b"a\nb"), vec!["a"]);
        assert_eq!(extract_lines(&mut pending, b"c\n\nd"), vec!["bc", ""]);
        assert_eq!(pending, b"d");
    }
}
