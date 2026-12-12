mod cli;
mod layout;
mod tail;
mod ui;
mod watch;

use std::io::stdout;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::Parser;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Position, Rect};

use cli::{Cli, Watch};
use tail::Tailer;
use watch::DirWatcher;

/// How often the watched directory is scanned for new files.
const WATCH_INTERVAL: Duration = Duration::from_millis(500);

fn run(
    terminal: &mut DefaultTerminal,
    tailers: &mut Vec<Tailer>,
    timeout: Option<Duration>,
    mut watcher: Option<DirWatcher>,
) -> Result<()> {
    let mut focused: Option<usize> = None;
    let mut wrap = false;
    let mut show_help = false;
    let watching = watcher.is_some();
    let mut rects: Vec<Rect> = Vec::new();
    let mut dirty = true;
    let mut last_scan = Instant::now();
    // When the freshness bars need redrawing; `None` without `--timeout`.
    let mut bar_deadline: Option<Instant> = None;

    loop {
        for t in tailers.iter_mut() {
            dirty |= t.drain();
        }

        // Close windows whose file has been idle for too long.
        if let Some(limit) = timeout
            && tailers.iter().any(|t| t.idle_for() > limit)
        {
            let focused_path = focused.map(|i| tailers[i].path.clone());
            tailers.retain(|t| {
                let keep = t.idle_for() <= limit;
                if !keep && let Some(w) = watcher.as_mut() {
                    w.dismiss(&t.path);
                }
                keep
            });
            // Keep the focus on the same file; clear it if that file was closed.
            focused = focused_path.and_then(|p| tailers.iter().position(|t| t.path == p));
            dirty = true;
        }

        // Pick up new files in the watched directory.
        if let Some(w) = watcher.as_mut()
            && last_scan.elapsed() >= WATCH_INTERVAL
        {
            last_scan = Instant::now();
            for path in w.poll() {
                tailers.push(Tailer::spawn(path));
                dirty = true;
            }
        }

        // A decaying bar moves without any input, so redraw when it says so.
        if bar_deadline.is_some_and(|at| Instant::now() >= at) {
            dirty = true;
        }

        if dirty {
            terminal.draw(|frame| {
                rects = layout::compute(tailers.len(), frame.area(), focused);
                bar_deadline = ui::draw(
                    frame, tailers, &rects, focused, wrap, watching, show_help, timeout,
                );
            })?;
            dirty = false;
        }

        if !event::poll(Duration::from_millis(50))? {
            continue;
        }
        // Handle every queued event before redrawing.
        loop {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                    // Raw mode swallows SIGINT, so honour Ctrl+C explicitly.
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        return Ok(());
                    }
                    // Esc closes the help window if it is open, otherwise quits.
                    KeyCode::Esc if show_help => {
                        show_help = false;
                        dirty = true;
                    }
                    KeyCode::Esc => return Ok(()),
                    KeyCode::Char('?') => {
                        show_help = !show_help;
                        dirty = true;
                    }
                    // While the help window is up, other keys do nothing.
                    _ if show_help => {}
                    KeyCode::Tab => {
                        wrap = !wrap;
                        dirty = true;
                    }
                    _ => {}
                },
                // Clicks are ignored while the help window is up.
                Event::Mouse(_) if show_help => {}
                Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => {
                    let pos = Position::new(m.column, m.row);
                    if let Some(i) = rects.iter().position(|r| r.contains(pos)) {
                        focused = if focused == Some(i) { None } else { Some(i) };
                        dirty = true;
                    }
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
            if !event::poll(Duration::ZERO)? {
                break;
            }
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Validate before touching the terminal so errors print normally.
    let watcher = match cli.watch {
        None => None,
        Some(mode) => {
            let Some(dir) = cli::common_dir(&cli.files) else {
                bail!("--watch needs at least one file");
            };
            let ext = match mode {
                Watch::Extension => Some(cli::shared_extension(&cli.files)?),
                Watch::Directory => None,
            };
            Some(DirWatcher::new(dir, ext, &cli.files))
        }
    };
    let timeout = cli.timeout;
    let mut tailers: Vec<Tailer> = cli.files.into_iter().map(Tailer::spawn).collect();

    // `init` enters raw mode + the alternate screen and installs a panic hook
    // that restores them; extend that hook to also release mouse capture.
    let mut terminal = ratatui::init();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        previous_hook(info);
    }));
    execute!(stdout(), EnableMouseCapture)?;

    let result = run(&mut terminal, &mut tailers, timeout, watcher);

    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}
