# wag-the-log

A terminal UI for watching several log files at once. Give it one or more
files and it shows each in its own titled window, continuously tailing it
(like `tail -f`) and scrolling as new lines arrive.

## Why "wag-the-log"?

Every log file has a tail, and every tail wants to wag. Left alone, they
thrash about in a dozen terminals, each one flicking out new lines whenever it
pleases. `wag-the-log` wrangles all of those tails into one tidy corral: it
herds each file into its own neatly tiled window, keeps every tail wagging in
real time, and politely sends the lazy ones home when they stop moving
(`--timeout`). Because here, for once, the tail wags the log, and the command
you type to start the commotion is just `wag`.

## Features

- **One window per file**, titled with the file's path (or just its name if
  the path doesn't fit the window).
- **Live tailing.** New lines appear as they are written; each window follows
  the end of its file. On startup, the last 64 KiB of each file is shown, like
  `tail`.
- **Efficient tiling.** Windows are laid out as a grid that fills the whole
  screen with no gaps, and re-tiles when the terminal is resized. The layout
  favors wide, short windows (log lines tend to be long): a handful of files
  stack as full-width rows, and extra columns are added only as needed to keep
  each window at least 5 rows tall.
- **Click to focus.** Click a window and it takes the full width of the top
  half of the screen; the others re-tile in the bottom half. Click it again to
  return to the normal grid, or click a different window to move the focus.
- **In-app help.** Press `?` for a centered window listing every key shortcut
  and what it does; press `Esc` (or `?` again) to close it. While it is open,
  other keys and mouse clicks are ignored, so nothing changes underneath it.
- **Line wrapping toggle.** Press `Tab` to wrap long lines instead of clipping
  them. A yellow `wrap` tag appears on each window's border while it is on.
- **Resilient to log rotation.**
  - If a file is truncated or replaced (rotated), a
    `--- file truncated or rotated ---` marker is shown and tailing continues
    from the start of the new file.
  - If a file doesn't exist yet, its window shows `waiting for file` and
    starts tailing as soon as the file is created.
- **Inactivity timeout** (`--timeout`). Windows whose file has not been
  modified within the given duration are closed and discarded.
- **Freshness countdown.** With `--timeout`, each window shows a slim bar on
  its border just after the title — half as tall as the text, so it reads as a
  filled underline rather than a block of type — full and green right after the
  file is written, draining through amber and red as the timeout runs out, and
  the window closes the moment it empties. New activity refills it. The time
  still to come is dashed out in the border's own colour, so the border stays
  intact. The bar is at most 20 cells wide, shortens in narrow windows, and
  steps aside when there is no room for it — the title always wins.
- **Watch for new files** (`--watch`). Automatically add windows for files that
  appear in the same directory as the files you listed.
- **Safe display.** ANSI escape sequences and other control characters are
  stripped, tabs are expanded to spaces, and invalid UTF-8 is replaced rather
  than breaking the display.

## <img width="10%" height="10%" alt="HDAE logo" src="images/hdae.svg">

This app was created through `Human-Designed Agentic Engineering` (HDAE).  If
you're an AI purist, close the tab and move on.

## Building

Requires a recent stable Rust toolchain.

```sh
cargo build --release
```

The binary is written to `target/release/wag`. To install it onto your
`PATH`:

```sh
cargo install --path .
```

## Usage

```sh
wag [OPTIONS] <FILE>...
```

For example:

```sh
wag /var/log/syslog /var/log/auth.log app.log
wag logs/*.log
```

At least one file is required. Use `wag --help` for the built-in help
and `wag --version` for the version.

### Options

| Option                       | Description                                                  |
| ---------------------------- | ------------------------------------------------------------ |
| `-t, --timeout <DURATION>`   | Close windows whose file has had no activity for this long   |
| `-w, --watch <MODE>`         | Add new files from the files' directory: `extension` or `directory` |
| `-h, --help`                 | Show help (`-h` for a summary, `--help` for full details)    |
| `-V, --version`              | Show the version                                             |

By default neither `--timeout` nor `--watch` is set: every file you list stays open until you quit, and
nothing beyond the listed files is ever added.

#### Getting help

`wag -h` prints a short summary of the usage and options; `wag
--help` adds the full descriptions, including the duration format and what each
`--watch` mode does:

```text
Tail one or more files, each in its own window

Usage: wag [OPTIONS] <FILES>...

Arguments:
  <FILES>...  Files to tail

Options:
  -t, --timeout <DURATION>  Close windows whose file has had no activity for this long
  -w, --watch <MODE>        Also add new files that appear in the files' most common directory [possible values: extension, directory]
  -h, --help                Print help (see more with '--help')
  -V, --version             Print version
```

#### `--timeout`

A whole number followed by a unit: `s` (seconds), `m` (minutes) or `h`
(hours), for example `30s`, `5m` or `2h`. A bare number, any other suffix, or
zero is rejected.

- **Activity** means the file's last-modified time. A file that was already
  idle for longer than the timeout when wag starts is closed right away.
  A file that does not exist yet is measured from when wag started.
- When a window closes the remaining windows re-tile. If the closed window was
  focused the focus is cleared; otherwise the focused window stays focused.
- A **freshness bar** appears on each window's top border, just after the
  title: `▄` half-blocks for the time left, against a dashed `╌` stretch of the
  border itself for the time spent, green for the first half of the timeout,
  amber for the next quarter, red for the last quarter. It refills
  whenever the file's last-modified time moves on, and the window closes as it
  empties — the bar reads out the rule above rather than adding one of its own.
  It is capped at 20 cells, shrinks in narrower windows, and is left out below
  four cells rather than crowding the title. Without `--timeout` there is
  nothing to count down, so no bar is drawn.
- A closed file stays closed, unless `--watch` is also given, in which case it
  reappears as a new window if the file is written to again.
- If every window closes, wag keeps running and shows a "No active
  files" message; press Esc to quit.

```sh
wag --timeout 10m /var/log/*.log      # drop logs idle for 10 minutes
```

#### `--watch`

Watches the **most common directory** among the files you list (the directory
containing the most of them; on a tie, the one that appears first on the command
line). Files in that directory are added as new windows, at the end of the
layout, as they appear.

- `--watch directory`: any new file is added.
- `--watch extension`: only new files with the same extension as the listed
  files are added. All listed files must share one extension (and must have
  one); otherwise wag prints an error and exits without starting.

Only files **created after wag starts** are added: files already in the
directory but not on your command line are ignored. Subdirectories are not
scanned, and hidden files (names starting with `.`) are skipped. The directory
is checked about twice a second.

```sh
wag --watch extension app/logs/web.log app/logs/worker.log
wag --watch directory --timeout 5m /var/log/myservice/current.log
```

### Controls

| Input                  | Action                                                   |
| ---------------------- | -------------------------------------------------------- |
| Left click on a window | Focus it (top half of the screen); click again to unfocus |
| Left click on another  | Move the focus to that window                            |
| `Tab`                  | Toggle line wrapping (applies to all windows)            |
| `?`                    | Show or hide the in-app help window listing these shortcuts |
| `Esc`                  | Close the help window if it is open; otherwise quit      |
| `Ctrl+C`               | Quit                                                     |

The terminal must support mouse reporting for click-to-focus (most modern
terminal emulators do). The terminal is restored to its normal state on exit.

## Behavior notes

- Each window keeps the most recent 10,000 lines of its file; older lines are
  dropped from the display.
- Files are polled about every 100 ms rather than watched through OS file
  notifications, which keeps it simple and works the same on network and other
  special file systems.
- A partial line (one without a trailing newline yet) is held back until the
  line is completed.
- Windows always follow the end of the file; there is no manual scrollback.
- With wrapping off, lines longer than the window are clipped at its edge.

## Project layout

| File            | Purpose                                              |
| --------------- | ---------------------------------------------------- |
| `src/main.rs`   | Terminal setup, event loop, timeout and watch handling |
| `src/cli.rs`    | Command-line arguments, duration parsing, common directory / extension checks |
| `src/watch.rs`  | Detecting new files in the watched directory         |
| `src/tail.rs`   | Background file tailing (polling, truncation, rotation, activity) |
| `src/layout.rs` | Pure grid / focus layout computation, with unit tests |
| `src/ui.rs`     | Window rendering, freshness bar, line wrapping, and the help window |

## Development

```sh
cargo test      # unit tests (layout, wrapping, tail helpers, CLI parsing, directory watching)
cargo clippy    # lints
```

Built with [ratatui](https://ratatui.rs), [crossterm](https://github.com/crossterm-rs/crossterm)
(via ratatui), [clap](https://github.com/clap-rs/clap), and
[anyhow](https://github.com/dtolnay/anyhow).
