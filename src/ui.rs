//! Rendering of the tiled windows.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use unicode_width::UnicodeWidthChar;

use crate::tail::Tailer;

/// Width of the ` wrap ` tag drawn at the right end of the border.
const WRAP_TAG_W: u16 = 6;
/// Narrowest window that still gets the ` wrap ` tag.
const WRAP_TAG_MIN_WIDTH: u16 = 20;
/// Longest freshness bar; anything narrower shrinks, and a bar that would come
/// out under `BAR_MIN_W` cells is left out entirely rather than squeezed.
const BAR_MAX_W: u16 = 20;
const BAR_MIN_W: u16 = 4;
/// Blank cells between the title and the bar (and between the bar and the tag).
const BAR_GAP: u16 = 1;
/// Never redraw sooner than this just to move a bar.
const BAR_MIN_TICK: Duration = Duration::from_millis(50);
/// Bar glyphs. The filled part is a lower half block: half the height of the
/// text, but with its top edge on the middle of the cell, where the border line
/// is drawn, so the border stays visually continuous. The track is a dash, in
/// the tile's own border colour, so the empty part of the bar looks like the
/// border it sits on rather than a widget of its own.
const BAR_FILLED: char = '\u{2584}';
const BAR_EMPTY: char = '\u{254C}';

/// Split `line` into chunks no wider than `width` display cells.
/// An empty line yields one empty chunk so blank lines keep their row.
fn wrap_line(line: &str, width: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (i, c) in line.char_indices() {
        let w = c.width().unwrap_or(0);
        if used + w > width && used > 0 {
            out.push(&line[start..i]);
            start = i;
            used = 0;
        }
        used += w;
    }
    out.push(&line[start..]);
    out
}

/// The last `rows` display rows of the buffer after wrapping to `width`.
fn tail_rows_wrapped(tailer: &Tailer, width: usize, rows: usize) -> Vec<Line<'_>> {
    let mut out: Vec<Line> = Vec::with_capacity(rows);
    for l in tailer.lines.iter().rev() {
        let parts = wrap_line(l, width);
        for part in parts.into_iter().rev() {
            out.push(Line::raw(part));
            if out.len() == rows {
                out.reverse();
                return out;
            }
        }
    }
    out.reverse();
    out
}

/// Display width of `s` in terminal cells (wide characters count as two).
fn display_width(s: &str) -> u16 {
    let w: usize = s.chars().map(|c| c.width().unwrap_or(0)).sum();
    w.min(usize::from(u16::MAX)) as u16
}

/// The longest prefix of `s` that fits in `room` display cells.
fn clip_width(s: &str, room: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        let w = c.width().unwrap_or(0);
        if used + w > room {
            return &s[..i];
        }
        used += w;
    }
    s
}

/// Pick a title that fits in `room` display cells: the full path if possible,
/// else just the file name (itself clipped rather than left to be cut off).
fn title_for(tailer: &Tailer, room: usize) -> String {
    let full = tailer.path.display().to_string();
    if usize::from(display_width(&full)) <= room {
        return full;
    }
    let name = tailer
        .path
        .file_name()
        .map_or(full, |n| n.to_string_lossy().into_owned());
    clip_width(&name, room).to_string()
}

/// Cells available for the title text on a border `width` cells wide, leaving
/// room for the ` wrap ` tag (and a gap) while it is shown.
fn title_room(width: u16, show_wrap: bool) -> u16 {
    let tag = u16::from(show_wrap) * (WRAP_TAG_W + BAR_GAP);
    // Border corners (2) + one space of padding on each side of the title (2).
    width.saturating_sub(4).saturating_sub(tag)
}

/// Where the freshness bar goes on a border `width` cells wide, given the title
/// line occupies `title_w` cells (its padding included).
///
/// The bar takes the space to the right of the title, never more than
/// [`BAR_MAX_W`] cells, and gives up entirely (returning a width of 0) when
/// fewer than [`BAR_MIN_W`] cells are left: the title and the ` wrap ` tag
/// always win, so nothing on the border ever overlaps.
fn bar_slot(width: u16, show_wrap: bool, title_w: u16) -> (u16, u16) {
    let tag = u16::from(show_wrap) * (WRAP_TAG_W + BAR_GAP);
    let bar_x = 1u16.saturating_add(title_w).saturating_add(BAR_GAP);
    // Last cell the bar may use; the tag occupies the `tag` cells before the
    // right border.
    let right_edge = width.saturating_sub(2).saturating_sub(tag);
    let bar_w = right_edge
        .saturating_add(1)
        .saturating_sub(bar_x)
        .min(BAR_MAX_W);
    if bar_w < BAR_MIN_W {
        (bar_x, 0)
    } else {
        (bar_x, bar_w)
    }
}

/// The fraction of the timeout still to run before a window is closed: 1.0 the
/// moment the file is written, 0.0 when it is due to be dropped. It is derived
/// from the very same idle time the timeout uses, so the bar and the removal can
/// never disagree.
fn freshness(idle: Duration, timeout: Duration) -> f64 {
    if timeout.is_zero() {
        return 0.0;
    }
    1.0 - idle.min(timeout).as_secs_f64() / timeout.as_secs_f64()
}

/// Filled cells of a bar `bar_w` cells wide that is `fraction` full.
fn bar_cells(fraction: f64, bar_w: u16) -> usize {
    let cells = (fraction.clamp(0.0, 1.0) * f64::from(bar_w)).round();
    (cells.max(0.0) as usize).min(usize::from(bar_w))
}

/// Colour of the filled part: green, amber for the last half of the timeout,
/// red for the last quarter.
fn bar_color(fraction: f64) -> Color {
    if fraction > 0.5 {
        Color::Green
    } else if fraction >= 0.25 {
        Color::Yellow
    } else {
        Color::Red
    }
}

/// How long until the filled part of the bar changes width (or the window is
/// closed, whichever comes first). `None` when there is no bar to animate.
fn bar_next_change(idle: Duration, timeout: Duration, bar_w: u16) -> Option<Duration> {
    if bar_w == 0 || timeout.is_zero() {
        return None;
    }
    let cell = timeout / u32::from(bar_w);
    if cell.is_zero() {
        return Some(Duration::ZERO);
    }
    let remaining = timeout.saturating_sub(idle).as_secs_f64();
    // The bar loses a cell when `remaining` drops below `cell * (n + 0.5)`.
    let steps = remaining / cell.as_secs_f64();
    let threshold = ((steps - 0.5).floor() + 0.5) * cell.as_secs_f64();
    let until = (remaining - threshold).max(0.0).min(remaining);
    Some(Duration::from_secs_f64(until))
}

/// The moment the bar must be drawn again, no sooner than [`BAR_MIN_TICK`].
/// `None` means nothing needs redrawing until something else changes.
fn next_bar_update(idle: Duration, timeout: Duration, bar_w: u16, now: Instant) -> Option<Instant> {
    let until = bar_next_change(idle, timeout, bar_w)?.max(BAR_MIN_TICK);
    now.checked_add(until)
}

/// Draw the countdown bar onto the top border of `rect`, at `bar_x`.
///
/// The track is drawn in `track_style`, the style of the border it replaces, so
/// it reads as part of the frame; only the filled part is coloured.
fn draw_bar(
    frame: &mut Frame,
    rect: Rect,
    bar_x: u16,
    bar_w: u16,
    idle: Duration,
    timeout: Duration,
    track_style: Style,
) {
    let fraction = freshness(idle, timeout);
    let filled = bar_cells(fraction, bar_w);
    let bar = Line::from(vec![
        Span::styled(
            BAR_FILLED.to_string().repeat(filled),
            Style::new().fg(bar_color(fraction)),
        ),
        Span::styled(
            BAR_EMPTY.to_string().repeat(usize::from(bar_w) - filled),
            track_style,
        ),
    ]);
    frame.render_widget(
        bar,
        Rect::new(rect.x.saturating_add(bar_x), rect.y, bar_w, 1),
    );
}

/// Shown when every window has been closed (e.g. by `--timeout`).
fn draw_empty(frame: &mut Frame, watching: bool) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let first = if watching {
        "No active files - waiting for activity"
    } else {
        "No active files"
    };
    let dim = Style::new().add_modifier(Modifier::DIM);
    let lines = vec![
        Line::styled(first, dim).centered(),
        Line::styled("Esc to quit", dim).centered(),
    ];
    let y = area.y + area.height.saturating_sub(2) / 2;
    let rect = Rect::new(area.x, y, area.width, 2.min(area.height));
    frame.render_widget(Paragraph::new(lines), rect);
}

/// Key shortcuts shown in the help window: (key, description).
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Click window", "Focus it (top half of the screen)"),
    (
        "Click again",
        "Un-focus; click another window to move focus",
    ),
    ("Tab", "Toggle line wrapping"),
    ("?", "Show / hide this help"),
    ("Esc", "Close this help; quit when help is closed"),
    ("Ctrl+C", "Quit"),
];

/// Draw everything: the windows, then the help overlay if requested.
///
/// Returns the moment the freshness bars must be drawn again, or `None` when
/// nothing is counting down (`--timeout` was not given).
#[allow(clippy::too_many_arguments)] // one flag per independent display option
pub fn draw(
    frame: &mut Frame,
    tailers: &[Tailer],
    rects: &[Rect],
    focused: Option<usize>,
    wrap: bool,
    watching: bool,
    show_help: bool,
    timeout: Option<Duration>,
) -> Option<Instant> {
    let next_update = if tailers.is_empty() {
        draw_empty(frame, watching);
        None
    } else {
        draw_windows(frame, tailers, rects, focused, wrap, timeout)
    };
    if show_help {
        draw_help(frame);
    }
    next_update
}

/// A centered window listing the key shortcuts, drawn over everything else.
fn draw_help(frame: &mut Frame) {
    let area = frame.area();
    let key_w = SHORTCUTS
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let body_w = SHORTCUTS
        .iter()
        .map(|(_, d)| d.chars().count())
        .max()
        .unwrap_or(0);

    let mut lines: Vec<Line> = vec![Line::raw("")];
    for (key, desc) in SHORTCUTS {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {key:<key_w$}  "),
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("{desc}  ")),
        ]));
    }
    lines.push(Line::raw(""));

    // Borders (2) + key column padding (2 + 2) + trailing padding (2).
    let want_w = (key_w + body_w + 8) as u16;
    let want_h = lines.len() as u16 + 2;
    let w = want_w.min(area.width);
    let h = want_h.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(Color::Yellow))
        .title(Line::styled(
            " Keyboard shortcuts ",
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(
            Line::styled(" Esc to close ", Style::new().add_modifier(Modifier::DIM)).centered(),
        );
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

/// Draw the tiled windows, returning the earliest moment a freshness bar must
/// be drawn again (`None` when no window has one).
#[allow(clippy::too_many_arguments)]
fn draw_windows(
    frame: &mut Frame,
    tailers: &[Tailer],
    rects: &[Rect],
    focused: Option<usize>,
    wrap: bool,
    timeout: Option<Duration>,
) -> Option<Instant> {
    let now = Instant::now();
    let mut next_update: Option<Instant> = None;
    for (i, (tailer, &rect)) in tailers.iter().zip(rects).enumerate() {
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        let is_focused = focused == Some(i);
        let border_style = if is_focused {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::DarkGray)
        };
        let title_style = if is_focused {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::BOLD)
        };
        let show_wrap = wrap && rect.width > WRAP_TAG_MIN_WIDTH;
        let title = title_for(tailer, usize::from(title_room(rect.width, show_wrap)));
        // The title line is " text ", so two cells of padding on top of the text.
        let title_w = display_width(&title)
            .saturating_add(2)
            .min(rect.width.saturating_sub(2));
        let (bar_x, bar_w) = match timeout {
            Some(_) => bar_slot(rect.width, show_wrap, title_w),
            None => (0, 0),
        };

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(Line::styled(format!(" {title} "), title_style));
        if show_wrap {
            block =
                block.title(Line::styled(" wrap ", Style::new().fg(Color::Yellow)).right_aligned());
        }

        let inner = block.inner(rect);
        frame.render_widget(block, rect);

        // The bar lives on the border row, so it is drawn after (and therefore
        // over) the border line itself.
        let idle = tailer.idle_for();
        if let Some(limit) = timeout {
            if bar_w > 0 {
                draw_bar(frame, rect, bar_x, bar_w, idle, limit, border_style);
            }
            if let Some(at) = next_bar_update(idle, limit, bar_w, now) {
                next_update = Some(next_update.map_or(at, |next: Instant| next.min(at)));
            }
        }

        if inner.width == 0 || inner.height == 0 {
            continue;
        }

        // Follow the end of the file: show the last lines that fit, reserving
        // the bottom row for a status message if there is one.
        let status_rows = usize::from(tailer.status.is_some());
        let body_rows = usize::from(inner.height).saturating_sub(status_rows);
        let mut lines: Vec<Line> = if wrap {
            tail_rows_wrapped(tailer, usize::from(inner.width), body_rows)
        } else {
            let skip = tailer.lines.len().saturating_sub(body_rows);
            tailer
                .lines
                .iter()
                .skip(skip)
                .map(|l| Line::raw(l.as_str()))
                .collect()
        };
        if let Some(status) = &tailer.status {
            lines.push(Line::styled(
                status.as_str(),
                Style::new().fg(Color::Red).add_modifier(Modifier::DIM),
            ));
        }
        // Lines are pre-wrapped when wrap is on; otherwise Paragraph clips at the window edge.
        frame.render_widget(Paragraph::new(lines), inner);
    }
    next_update
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_by_display_width() {
        assert_eq!(wrap_line("abcdefg", 3), vec!["abc", "def", "g"]);
        assert_eq!(wrap_line("", 3), vec![""]);
        assert_eq!(wrap_line("ab", 5), vec!["ab"]);
        // Wide chars (2 cells) never split across a boundary.
        assert_eq!(wrap_line("日本語", 4), vec!["日本", "語"]);
        // A char wider than the window still makes progress.
        assert_eq!(wrap_line("日日", 1), vec!["日", "日"]);
    }
}

#[cfg(test)]
mod freshness_tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(60);

    /// Time left before a window that has been idle for `idle` is closed.
    fn remaining(idle: Duration, timeout: Duration) -> Duration {
        timeout.saturating_sub(idle)
    }

    #[test]
    fn bar_glyphs_are_a_half_block_and_a_dash() {
        // Pinned so that changing how the bar looks is a deliberate decision.
        assert_eq!(BAR_FILLED, '\u{2584}'); // lower half block
        assert_eq!(BAR_EMPTY, '\u{254C}'); // light dashed
        // Both are single-cell glyphs, so none of the bar maths is affected.
        assert_eq!(BAR_FILLED.width(), Some(1));
        assert_eq!(BAR_EMPTY.width(), Some(1));
    }

    #[test]
    fn bar_cells_tracks_the_fraction() {
        assert_eq!(bar_cells(1.0, 20), 20);
        assert_eq!(bar_cells(0.75, 20), 15);
        assert_eq!(bar_cells(0.5, 20), 10);
        assert_eq!(bar_cells(0.25, 20), 5);
        assert_eq!(bar_cells(0.0, 20), 0);
        // Out-of-range fractions clamp rather than overflow.
        assert_eq!(bar_cells(2.0, 20), 20);
        assert_eq!(bar_cells(-1.0, 20), 0);
        assert_eq!(bar_cells(0.5, 0), 0);
    }

    #[test]
    fn freshness_clamps_to_the_timeout() {
        assert_eq!(freshness(Duration::ZERO, TIMEOUT), 1.0);
        assert_eq!(freshness(TIMEOUT / 2, TIMEOUT), 0.5);
        assert_eq!(freshness(TIMEOUT, TIMEOUT), 0.0);
        // Idle past the timeout (about to be closed) stays at zero.
        assert_eq!(freshness(TIMEOUT * 3, TIMEOUT), 0.0);
        // A nonsense timeout must not divide by zero.
        assert_eq!(freshness(Duration::ZERO, Duration::ZERO), 0.0);
    }

    #[test]
    fn bar_only_shrinks_as_a_file_goes_quiet() {
        let widths: Vec<usize> = (0..=60)
            .map(|secs| bar_cells(freshness(Duration::from_secs(secs), TIMEOUT), 20))
            .collect();
        for pair in widths.windows(2) {
            assert!(pair[1] <= pair[0], "bar grew: {widths:?}");
        }
        assert_eq!(widths.first(), Some(&20));
        assert_eq!(widths.last(), Some(&0));
    }

    #[test]
    fn colour_shifts_green_amber_red() {
        assert_eq!(bar_color(1.0), Color::Green);
        assert_eq!(bar_color(0.51), Color::Green);
        assert_eq!(bar_color(0.5), Color::Yellow);
        assert_eq!(bar_color(0.25), Color::Yellow);
        assert_eq!(bar_color(0.24), Color::Red);
        assert_eq!(bar_color(0.0), Color::Red);
    }

    #[test]
    fn bar_is_full_width_when_there_is_room() {
        // Title " app.log " is 9 cells, so the bar starts at column 11.
        assert_eq!(bar_slot(200, false, 9), (11, BAR_MAX_W));
        assert_eq!(bar_slot(80, false, 9), (11, BAR_MAX_W));
        assert_eq!(bar_slot(80, true, 9), (11, BAR_MAX_W));
    }

    #[test]
    fn bar_shrinks_then_vanishes_in_narrow_windows() {
        assert_eq!(bar_slot(32, false, 9).1, 20);
        assert_eq!(bar_slot(30, false, 9).1, 18);
        assert_eq!(bar_slot(24, false, 9).1, 12);
        assert_eq!(bar_slot(16, false, 9).1, BAR_MIN_W); // smallest bar drawn
        assert_eq!(bar_slot(15, false, 9).1, 0); // below that: no bar at all
        // The ` wrap ` tag costs 7 cells, so the bar gives way earlier.
        assert_eq!(bar_slot(40, true, 9).1, 20);
        assert_eq!(bar_slot(30, true, 9).1, 11);
        assert_eq!(bar_slot(23, true, 9).1, BAR_MIN_W);
        assert_eq!(bar_slot(22, true, 9).1, 0);
        // And it only ever shrinks as the window does.
        let widths: Vec<u16> = (0..=120).map(|w| bar_slot(w, false, 9).1).collect();
        for pair in widths.windows(2) {
            assert!(
                pair[1] >= pair[0],
                "bar shrank as the window grew: {widths:?}"
            );
        }
    }

    #[test]
    fn long_titles_hide_the_bar_rather_than_overlap() {
        // A title that uses the whole border leaves nothing: the bar is dropped
        // instead of being squeezed onto the title or over the border.
        for width in 0..=80u16 {
            let title_w = width.saturating_sub(2);
            assert_eq!(bar_slot(width, false, title_w).1, 0, "width {width}");
        }
        // A long-but-not-full title still gets a bar, just a shorter one.
        assert_eq!(bar_slot(40, false, 30).1, 7);
    }

    #[test]
    fn bar_never_overlaps_the_title_or_the_tag() {
        for width in 0..=120u16 {
            for show_wrap in [false, true] {
                for title_w in [0u16, 1, 5, 9, 20, 40, 200] {
                    // The caller clamps the title to the border, as draw does.
                    let title_w = title_w.min(width.saturating_sub(2));
                    let (bar_x, bar_w) = bar_slot(width, show_wrap, title_w);
                    let what = format!("width {width} wrap {show_wrap} title {title_w}");
                    if bar_w == 0 {
                        continue;
                    }
                    assert!((BAR_MIN_W..=BAR_MAX_W).contains(&bar_w), "{what}");
                    // The title sits in columns 1..=title_w.
                    assert!(bar_x > title_w, "{what}: bar overlaps the title");
                    // Column width - 1 is the right border.
                    assert!(
                        bar_x.saturating_add(bar_w) <= width.saturating_sub(1),
                        "{what}: bar crosses the right border"
                    );
                    if show_wrap {
                        // The tag occupies the last WRAP_TAG_W cells before it.
                        assert!(
                            bar_x.saturating_add(bar_w) <= width.saturating_sub(WRAP_TAG_W + 1),
                            "{what}: bar overlaps the wrap tag"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn title_room_reserves_space_for_the_tag() {
        assert_eq!(title_room(80, false), 76);
        assert_eq!(title_room(80, true), 80 - 4 - WRAP_TAG_W - BAR_GAP);
        assert_eq!(title_room(4, true), 0);
        assert_eq!(title_room(0, false), 0);
    }

    #[test]
    fn clip_width_keeps_wide_characters_whole() {
        assert_eq!(clip_width("abcdef", 3), "abc");
        assert_eq!(clip_width("ab", 9), "ab");
        assert_eq!(clip_width("ab", 0), "");
        // A two-cell character is never cut in half.
        assert_eq!(clip_width("日本語", 3), "日");
        assert_eq!(clip_width("日本語", 5), "日本");
        assert_eq!(clip_width("日本語", 6), "日本語");
    }

    #[test]
    fn bar_update_waits_for_the_next_cell() {
        for bar_w in [1u16, 4, 7, 20] {
            for idle in [
                Duration::ZERO,
                Duration::from_millis(500),
                Duration::from_secs(30),
                TIMEOUT - Duration::from_millis(1),
            ] {
                let until = bar_next_change(idle, TIMEOUT, bar_w).expect("a bar is drawn");
                let cell = TIMEOUT / u32::from(bar_w);
                assert!(until <= cell, "{until:?} is more than a {cell:?} cell");
                // Never scheduled later than the window closing, and never in
                // the past (a zero wait means the redraw is due right now).
                assert!(
                    until <= remaining(idle, TIMEOUT),
                    "{until:?} is scheduled after the window closes"
                );
            }
        }
    }

    #[test]
    fn no_update_without_a_bar_to_move() {
        assert_eq!(bar_next_change(Duration::ZERO, TIMEOUT, 0), None);
        assert_eq!(
            bar_next_change(Duration::ZERO, Duration::ZERO, BAR_MAX_W),
            None
        );
        let now = Instant::now();
        assert_eq!(next_bar_update(Duration::ZERO, TIMEOUT, 0, now), None);
    }

    #[test]
    fn due_window_is_redrawn_on_the_next_tick() {
        let now = Instant::now();
        // Already past its timeout: the removal itself is imminent, so just
        // redraw at the floor rate rather than spinning.
        let at = next_bar_update(TIMEOUT * 2, TIMEOUT, BAR_MAX_W, now).expect("deadline");
        assert_eq!(at - now, BAR_MIN_TICK);
    }

    #[test]
    fn enormous_timeouts_never_panic_or_look_backwards() {
        // `--timeout` accepts durations far larger than the clock can represent.
        let huge = Duration::from_secs(u64::MAX / 2);
        let now = Instant::now();
        match next_bar_update(Duration::ZERO, huge, BAR_MAX_W, now) {
            // Either the clock cannot represent the deadline, so nothing is
            // scheduled (the bar cannot move within the age of the universe) ...
            None => {}
            // ... or it is a deadline, and it must lie in the future.
            Some(at) => assert!(at > now),
        }
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use std::path::PathBuf;

    const TIMEOUT: Duration = Duration::from_secs(60);
    /// The title is the whole path whenever it fits, so the tests know exactly
    /// how many cells it takes: one space, the path, one space.
    const PATH: &str = "/nonexistent/wag-tests/app.log";
    const TITLE_W: usize = PATH.len() + 2;
    /// The column the bar starts in: one cell right of the title.
    const BAR_X: usize = TITLE_W + 2;

    /// A tailer for a file that does not exist: its idle time is measured from
    /// creation (so it is fresh) and no file system access is involved.
    fn fresh_tailer() -> Tailer {
        Tailer::spawn(PathBuf::from(PATH))
    }

    /// Render one window of `width` cells into a test buffer.
    fn render(width: u16, tailer: &Tailer, wrap: bool, timeout: Option<Duration>) -> Buffer {
        render_focused(width, tailer, None, wrap, timeout)
    }

    /// As [`render`], but choosing which window (if any) holds the focus.
    fn render_focused(
        width: u16,
        tailer: &Tailer,
        focused: Option<usize>,
        wrap: bool,
        timeout: Option<Duration>,
    ) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, 6)).expect("test terminal");
        let rect = Rect::new(0, 0, width, 6);
        terminal
            .draw(|frame| {
                draw(
                    frame,
                    std::slice::from_ref(tailer),
                    &[rect],
                    focused,
                    wrap,
                    false,
                    false,
                    timeout,
                );
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    /// The top border row of a rendered window, as a string.
    fn border_row(width: u16, tailer: &Tailer, wrap: bool, timeout: Option<Duration>) -> String {
        let buffer = render(width, tailer, wrap, timeout);
        row(&buffer)
    }

    fn row(buffer: &Buffer) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, 0)].symbol().to_string())
            .collect()
    }

    /// The column `needle` starts at in a rendered border row.
    fn column(row: &str, needle: &str) -> usize {
        let byte = row
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from {row:?}"));
        row[..byte].chars().count()
    }

    #[test]
    fn full_bar_sits_just_right_of_the_title() {
        let tailer = fresh_tailer();
        let row = border_row(80, &tailer, false, Some(TIMEOUT));
        let bar = BAR_FILLED.to_string().repeat(BAR_MAX_W as usize);
        assert!(row.contains(&format!(" {PATH} ")), "{row:?}");
        assert!(row.contains(&bar), "{row:?}");
        assert_eq!(column(&row, &bar), BAR_X, "{row:?}");
    }

    #[test]
    fn filled_cells_are_green_while_fresh() {
        let tailer = fresh_tailer();
        let buffer = render(80, &tailer, false, Some(TIMEOUT));
        let cell = &buffer[(BAR_X as u16, 0)];
        assert_eq!(cell.symbol(), BAR_FILLED.to_string());
        assert_eq!(cell.style().fg, Some(Color::Green));
    }

    /// Render a full-width bar that has been idle for `idle` against the border
    /// style of an unfocused tile, cell by cell.
    fn bar_cells_at(idle: Duration) -> Vec<(String, Style)> {
        bar_at(idle, Style::new().fg(Color::DarkGray))
    }

    /// As [`bar_cells_at`], with the border style the track is drawn in.
    fn bar_at(idle: Duration, track_style: Style) -> Vec<(String, Style)> {
        let mut terminal = Terminal::new(TestBackend::new(BAR_MAX_W, 1)).expect("test terminal");
        terminal
            .draw(|frame| {
                draw_bar(
                    frame,
                    Rect::new(0, 0, BAR_MAX_W, 1),
                    0,
                    BAR_MAX_W,
                    idle,
                    TIMEOUT,
                    track_style,
                );
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..BAR_MAX_W)
            .map(|x| {
                let cell = &buffer[(x, 0)];
                (cell.symbol().to_string(), cell.style())
            })
            .collect()
    }

    /// How many of the rendered cells show `glyph`.
    fn count(glyph: char, cells: &[(String, Style)]) -> usize {
        cells.iter().filter(|(s, _)| s.starts_with(glyph)).count()
    }

    #[test]
    fn a_quiet_bar_shrinks_against_its_track() {
        // Three quarters of the timeout gone: a quarter of the bar left, amber,
        // the rest of the 20 cells the dim track it drains into.
        let cells = bar_cells_at(TIMEOUT * 3 / 4);
        assert_eq!(count(BAR_FILLED, &cells), 5, "{cells:?}");
        assert_eq!(count(BAR_EMPTY, &cells), 15, "{cells:?}");
        assert_eq!(cells[0].1.fg, Some(Color::Yellow));
        assert_eq!(cells[5].1.fg, Some(Color::DarkGray));
        assert_eq!(cells[5].0, BAR_EMPTY.to_string());
        // Under a quarter left it turns red; the bar keeps at least one cell
        // until the very end, when only the track is left.
        let low = bar_cells_at(TIMEOUT * 4 / 5);
        assert_eq!(count(BAR_FILLED, &low), 4, "{low:?}");
        assert_eq!(low[0].1.fg, Some(Color::Red));
        let done = bar_cells_at(TIMEOUT - Duration::from_millis(1));
        assert_eq!(count(BAR_FILLED, &done), 0, "{done:?}");
    }

    #[test]
    fn track_is_a_dash_in_the_border_colour_of_its_tile() {
        // Half the timeout gone, so there is a filled part and a track to look at.
        let unfocused = bar_at(TIMEOUT / 2, Style::new().fg(Color::DarkGray));
        assert_eq!(unfocused[15].0, BAR_EMPTY.to_string());
        assert_eq!(unfocused[15].1.fg, Some(Color::DarkGray));
        // The dashes are the border itself, not a dimmed widget on top of it.
        assert!(!unfocused[15].1.add_modifier.contains(Modifier::DIM));
        // A focused window has a bright border, and its track follows it.
        let focused = bar_at(
            TIMEOUT / 2,
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        );
        assert_eq!(focused[15].1.fg, Some(Color::Cyan));
        assert!(focused[15].1.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn a_focused_tile_keeps_its_border_colour_around_the_bar() {
        let tailer = fresh_tailer();
        let buffer = render_focused(80, &tailer, Some(0), false, Some(TIMEOUT));
        // The border of a focused tile is cyan ...
        assert_eq!(buffer[(0, 0)].style().fg, Some(Color::Cyan));
        // ... the bar sits on top of it in its own freshness colour ...
        assert_eq!(buffer[(BAR_X as u16, 0)].symbol(), BAR_FILLED.to_string());
        assert_eq!(buffer[(BAR_X as u16, 0)].style().fg, Some(Color::Green));
        // ... and the border carries on past the bar, still cyan.
        let past_bar = (BAR_X + BAR_MAX_W as usize + 1) as u16;
        assert_eq!(buffer[(past_bar, 0)].symbol(), "\u{2500}");
        assert_eq!(buffer[(past_bar, 0)].style().fg, Some(Color::Cyan));
    }

    #[test]
    fn no_bar_without_a_timeout() {
        let tailer = fresh_tailer();
        let row = border_row(80, &tailer, false, None);
        assert!(row.contains(&format!(" {PATH} ")), "{row:?}");
        assert!(
            !row.contains(BAR_FILLED),
            "bar drawn with no timeout: {row:?}"
        );
        assert!(
            !row.contains(BAR_EMPTY),
            "track drawn with no timeout: {row:?}"
        );
    }

    #[test]
    fn bar_and_wrap_tag_coexist() {
        let tailer = fresh_tailer();
        let row = border_row(80, &tailer, true, Some(TIMEOUT));
        let bar = BAR_FILLED.to_string().repeat(BAR_MAX_W as usize);
        assert!(row.contains(&format!(" {PATH} ")), "{row:?}");
        assert!(row.contains(&bar), "{row:?}");
        assert!(row.contains(" wrap "), "wrap tag lost: {row:?}");
        assert!(
            column(&row, &bar) + BAR_MAX_W as usize <= column(&row, " wrap "),
            "bar overlaps the wrap tag: {row:?}"
        );
    }

    #[test]
    fn narrow_windows_drop_the_bar_but_keep_the_title() {
        let tailer = fresh_tailer();
        // Room for the path and a short bar.
        let roomy = border_row(40, &tailer, false, Some(TIMEOUT));
        assert!(roomy.contains(&format!(" {PATH} ")), "{roomy:?}");
        assert!(roomy.contains(BAR_FILLED), "{roomy:?}");
        // Too narrow for the path, so the file name is shown and the bar is gone.
        let tight = border_row(14, &tailer, false, Some(TIMEOUT));
        assert!(!tight.contains(BAR_FILLED), "{tight:?}");
        assert!(
            tight.contains(" app.log "),
            "title lost in a narrow window: {tight:?}"
        );
    }

    #[test]
    fn bar_does_not_disturb_the_window_body() {
        // The bar lives on the border row, so the text area is untouched.
        let tailer = fresh_tailer();
        for timeout in [None, Some(TIMEOUT)] {
            let buffer = render(80, &tailer, false, timeout);
            let body: String = (1..79)
                .map(|x| buffer[(x, 1)].symbol().to_string())
                .collect();
            assert!(body.trim().is_empty(), "row 1 changed: {body:?}");
        }
    }
}

#[cfg(test)]
mod help_tests {
    use super::*;

    #[test]
    fn shortcuts_cover_every_binding() {
        let keys: Vec<&str> = SHORTCUTS.iter().map(|(k, _)| *k).collect();
        for expected in ["Tab", "?", "Esc", "Ctrl+C"] {
            assert!(keys.contains(&expected), "missing {expected}");
        }
        assert!(SHORTCUTS.iter().any(|(k, _)| k.starts_with("Click")));
    }
}
