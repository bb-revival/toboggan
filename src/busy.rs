// The loading animation: a sign that the program works while it cannot draw.
//
// Most of what the browser waits for (git over a kernel history, reading branches, moving the base)
// runs between two frames, and the screen stands still meanwhile. `Busy` owns a thread that paints
// one strip of the last frame, the bar at the foot of the commit list, whenever the work between
// frames takes longer than `GRACE`, and puts the strip back as it was before the next frame is
// written. `Line` does the same with one line of stderr before the browser has the screen.
//
// The fill runs from empty to full in `CYCLE` and starts over; it measures nothing.

use std::io::{IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

/// One pass of the fill, empty to full.
pub const CYCLE: Duration = Duration::from_secs(5);
/// Work shorter than this shows nothing.
pub const GRACE: Duration = Duration::from_millis(150);
/// Time between two paints.
const TICK: Duration = Duration::from_millis(80);

/// How many of `width` columns are filled `elapsed` into the work.
pub fn filled(elapsed: Duration, width: usize) -> usize {
    let cycle = CYCLE.as_millis();
    let at = elapsed.as_millis() % cycle;
    // The last step of a pass shows the strip full.
    (((width as u128 + 1) * at) / cycle) as usize
}

/// Colour one cell of the strip: black on yellow where filled, yellow on dark gray elsewhere. The
/// text of the strip stays readable.
fn paint(cell: &mut Cell, on: bool) {
    let (fg, bg) = if on {
        (Color::Black, Color::Yellow)
    } else {
        (Color::Yellow, Color::DarkGray)
    };
    cell.modifier = Modifier::empty();
    cell.set_fg(fg).set_bg(bg);
}

/// Draw the animation over `area` (one row) of a frame's buffer, for work that runs in the
/// background while the browser keeps drawing.
pub fn paint_strip(buf: &mut Buffer, area: Rect, elapsed: Duration) {
    let n = filled(elapsed, area.width as usize);
    for i in 0..area.width {
        if let Some(c) = buf.cell_mut((area.x + i, area.y)) {
            paint(c, (i as usize) < n);
        }
    }
}

/// The cells of the strip as the last frame left them, with their positions.
type Strip = Vec<(u16, u16, Cell)>;

#[derive(Default)]
struct State {
    /// When the work under way began; `None` between works.
    since: Option<Instant>,
    strip: Strip,
    painted: bool,
    stop: bool,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Write `cells` to the terminal past ratatui's own frame.
fn write_cells(cells: &Strip) {
    let mut backend = CrosstermBackend::new(std::io::stdout());
    let _ = backend.draw(cells.iter().map(|(x, y, c)| (*x, *y, c)));
    let _ = Backend::flush(&mut backend);
}

/// Animates the strip while the owner works between `begin` and `end`.
pub struct Busy {
    shared: Shared,
    thread: Option<JoinHandle<()>>,
}

impl Default for Busy {
    fn default() -> Self {
        Self::start()
    }
}

impl Busy {
    pub fn start() -> Busy {
        let shared: Shared = Arc::default();
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut st = lock(&s);
            while !st.stop {
                let wait = match st.since.map(|t| t.elapsed()) {
                    None => Duration::from_secs(3600),
                    Some(e) if e < GRACE => GRACE - e,
                    Some(e) => {
                        if !st.strip.is_empty() {
                            let n = filled(e - GRACE, st.strip.len());
                            let mut cells = st.strip.clone();
                            for (i, (_, _, c)) in cells.iter_mut().enumerate() {
                                paint(c, i < n);
                            }
                            // Written with the lock held, so `end` returns only once no paint
                            // is under way.
                            write_cells(&cells);
                            st.painted = true;
                        }
                        TICK
                    }
                };
                st =
                    s.1.wait_timeout(st, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
            }
        });
        Busy {
            shared,
            thread: Some(thread),
        }
    }

    /// Work begins; the strip is painted once it has lasted `GRACE`. Work already under way
    /// goes on.
    pub fn begin(&self) {
        let mut st = lock(&self.shared);
        if st.since.is_none() {
            st.since = Some(Instant::now());
            self.shared.1.notify_one();
        }
    }

    /// The work is over: whatever was painted is put back as the last frame had it, and nothing
    /// is painted until the next `begin`. Must be called before a frame is written, and before the
    /// terminal is given to another program.
    pub fn end(&self) {
        let mut st = lock(&self.shared);
        st.since = None;
        if std::mem::take(&mut st.painted) {
            write_cells(&st.strip);
        }
    }

    /// Take the strip from a frame just written: row `area` of `buf`.
    pub fn frame(&self, buf: &Buffer, area: Option<Rect>) {
        let mut st = lock(&self.shared);
        st.strip.clear();
        if let Some(a) = area {
            for x in a.x..a.x.saturating_add(a.width) {
                if let Some(c) = buf.cell((x, a.y)) {
                    st.strip.push((x, a.y, c.clone()));
                }
            }
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.end();
        lock(&self.shared).stop = true;
        self.shared.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The animation on one line of stderr with `text` beside it, until dropped; the line is then
/// cleared. Nothing is written when stderr is not a terminal, or when the work ends within
/// `GRACE`.
pub struct Line {
    shared: Shared,
    thread: Option<JoinHandle<()>>,
}

impl Line {
    pub fn start(text: &str) -> Line {
        const WIDTH: usize = 24;
        let shared: Shared = Arc::default();
        if !std::io::stderr().is_terminal() {
            return Line {
                shared,
                thread: None,
            };
        }
        let s = shared.clone();
        let text = text.to_string();
        let began = Instant::now();
        let thread = std::thread::spawn(move || {
            let mut st = lock(&s);
            let mut wait = GRACE;
            while !st.stop {
                st =
                    s.1.wait_timeout(st, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                if st.stop {
                    break;
                }
                let e = began.elapsed();
                if e < GRACE {
                    wait = GRACE - e;
                    continue;
                }
                let n = filled(e - GRACE, WIDTH);
                let mut err = std::io::stderr();
                let _ = write!(
                    err,
                    "\r\x1b[33m{}\x1b[90m{}\x1b[0m {text}\x1b[K",
                    "█".repeat(n),
                    "░".repeat(WIDTH - n),
                );
                let _ = err.flush();
                st.painted = true;
                wait = TICK;
            }
            if st.painted {
                let _ = write!(std::io::stderr(), "\r\x1b[K");
                let _ = std::io::stderr().flush();
            }
        });
        Line {
            shared,
            thread: Some(thread),
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fill_runs_from_empty_to_full_in_one_cycle_and_starts_over() {
        assert_eq!(filled(Duration::ZERO, 40), 0);
        assert_eq!(filled(CYCLE / 2, 40), 20);
        assert_eq!(filled(CYCLE - Duration::from_millis(1), 40), 40);
        assert_eq!(filled(CYCLE, 40), 0);
        assert_eq!(filled(CYCLE * 3 + CYCLE / 2, 40), 20);
        assert_eq!(filled(CYCLE / 2, 0), 0);
    }

    #[test]
    fn the_strip_keeps_its_text_and_splits_at_the_fill() {
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, "left 3 cve", ratatui::style::Style::new());
        paint_strip(&mut buf, area, CYCLE / 2);
        let text: String = (0..10).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(text, "left 3 cve");
        assert_eq!(buf[(0, 0)].bg, Color::Yellow);
        assert_eq!(buf[(4, 0)].bg, Color::Yellow);
        assert_eq!(buf[(5, 0)].bg, Color::DarkGray);
    }
}
