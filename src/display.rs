use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::consts::{
    cursor_down, cursor_up, out, BAR_WIDTH, BOLD, CYAN, CLEAR_EOL, DIM, GREEN, HIDE_CURSOR,
    NAME_WIDTH, RED, RESET, SHOW_CURSOR, SPINNER, TAIL_WIDTH,
};
use crate::state::{RepoState, SharedState, Status};

const REDRAW_INTERVAL: Duration = Duration::from_millis(50);

pub enum Action {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Auto,
}

pub struct DisplayInner {
    rendered_order: Vec<usize>,
    rendered_lines: Vec<String>,
    rendered_header: String,
    rendered_footer: String,
    pub pending: HashSet<usize>,
    last_render: Option<Instant>,
    pub bars_drawn: bool,
    cursor_hidden: bool,
    manual: bool,
    scroll: usize,
}

pub struct Display {
    pub states: Vec<SharedState>,
    pub use_tui: bool,
    pub inner: Mutex<DisplayInner>,
    num_bars: usize,
    view_height: usize,
    max_scroll: usize,
}

impl Display {
    pub fn new(states: Vec<SharedState>, use_tui: bool, term_h: usize) -> Self {
        let num_bars = states.len();
        let view_height = term_h.saturating_sub(3).max(1);
        Self {
            states,
            use_tui,
            inner: Mutex::new(DisplayInner {
                rendered_order: Vec::new(),
                rendered_lines: Vec::new(),
                rendered_header: String::new(),
                rendered_footer: String::new(),
                pending: HashSet::new(),
                last_render: None,
                bars_drawn: false,
                cursor_hidden: false,
                manual: false,
                scroll: 0,
            }),
            num_bars,
            max_scroll: num_bars.saturating_sub(view_height),
            view_height,
        }
    }

    fn bar(pct: u32) -> String {
        let filled = (BAR_WIDTH as u32 * pct / 100) as usize;
        if filled >= BAR_WIDTH {
            "=".repeat(BAR_WIDTH)
        } else if filled == 0 {
            format!(">{}", "-".repeat(BAR_WIDTH - 1))
        } else {
            format!(
                "{}>{}",
                "=".repeat(filled),
                "-".repeat(BAR_WIDTH - filled - 1)
            )
        }
    }

    fn tail(s: &RepoState) -> (String, String) {
        let (plain, ansi) = match s.status {
            Status::Done if s.changed => (
                format!("[+{} -{}]", s.plus, s.minus),
                format!(
                    "[{}+{}{} {}-{}{}]",
                    GREEN, s.plus, RESET, RED, s.minus, RESET
                ),
            ),
            Status::Done => ("[ok]".to_string(), format!("{DIM}[ok]{RESET}")),
            Status::Error => ("[ERR]".to_string(), format!("{RED}{BOLD}[ERR]{RESET}")),
            Status::Running => {
                let ch = SPINNER[s.spin % SPINNER.len()] as char;
                (format!("[{ch}]"), format!("{CYAN}[{ch}]{RESET}"))
            }
            Status::Waiting => ("[wait]".to_string(), format!("{DIM}[wait]{RESET}")),
        };
        let pad = " ".repeat(TAIL_WIDTH.saturating_sub(plain.chars().count()));
        (plain, format!("{ansi}{pad}"))
    }

    fn bar_line(s: &RepoState) -> String {
        let full_name = s
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let chars: Vec<char> = full_name.chars().collect();
        let name = if chars.len() > NAME_WIDTH {
            let mut n: String = chars[..NAME_WIDTH - 3].iter().collect();
            n.push_str("...");
            n
        } else {
            full_name
        };
        let color = match s.status {
            Status::Error => RED,
            Status::Done => GREEN,
            Status::Running => CYAN,
            Status::Waiting => DIM,
        };
        let pct = format!("{:>3}%", s.percent);
        let bar = Self::bar(s.percent);
        let (_, tail) = Self::tail(s);
        format!(
            "{color}{name:<width$} {pct} [{bar}]{RESET} {tail}",
            width = NAME_WIDTH
        )
    }

    fn header_line(&self) -> String {
        let (mut running, mut done, mut errors, mut wait) = (0usize, 0usize, 0usize, 0usize);
        for st in &self.states {
            let s = st.lock().unwrap();
            match s.status {
                Status::Running => running += 1,
                Status::Done => done += 1,
                Status::Error => errors += 1,
                Status::Waiting => wait += 1,
            }
        }
        format!(
            "{BOLD}Progress{RESET}: total {}, running {}, done {}, waiting {}, errors {}",
            self.num_bars, running, done, wait, errors
        )
    }

    fn finished(&self) -> bool {
        self.states.iter().all(|st| {
            matches!(
                st.lock().unwrap().status,
                Status::Done | Status::Error
            )
        })
    }

    fn footer_line(&self, d: &DisplayInner) -> String {
        let done = self.finished();
        if done {
            if d.manual {
                let start = d.scroll.min(self.max_scroll);
                let end = (start + self.view_height).min(self.num_bars);
                format!(
                    "{DIM}view {}-{}/{} | q: exit{RESET}",
                    start + 1,
                    end,
                    self.num_bars
                )
            } else {
                format!("{DIM}q: exit | ^v/PgUp/PgDn/Home/End{RESET}")
            }
        } else if d.manual {
            let start = d.scroll.min(self.max_scroll);
            let end = (start + self.view_height).min(self.num_bars);
            format!(
                "{DIM}view {}-{}/{} | a: auto{RESET}",
                start + 1,
                end,
                self.num_bars
            )
        } else {
            format!("{DIM}^v/PgUp/PgDn/Home/End: scroll | a: manual{RESET}")
        }
    }

    fn visible_indices(&self, d: &DisplayInner) -> Vec<usize> {
        if d.manual && self.max_scroll > 0 {
            let start = d.scroll.min(self.max_scroll);
            return (start..(start + self.view_height).min(self.num_bars)).collect();
        }
        if self.view_height >= self.num_bars {
            return (0..self.num_bars).collect();
        }
        let mut v: Vec<(u8, usize)> = self
            .states
            .iter()
            .map(|st| {
                let s = st.lock().unwrap();
                (s.status.priority(), s.idx)
            })
            .collect();
        v.sort_unstable();
        v.into_iter()
            .take(self.view_height)
            .map(|(_, i)| i)
            .collect()
    }

    fn lines_for(&self, order: &[usize]) -> Vec<String> {
        order
            .iter()
            .map(|&i| {
                let s = self.states[i].lock().unwrap();
                Self::bar_line(&s)
            })
            .collect()
    }

    fn write_initial(&self, d: &mut DisplayInner) {
        let header = self.header_line();
        let order = self.visible_indices(d);
        let lines = self.lines_for(&order);
        let footer = self.footer_line(d);
        let mut buf = String::new();
        buf.push_str(&header);
        buf.push('\n');
        for ln in &lines {
            buf.push_str(ln);
            buf.push('\n');
        }
        buf.push_str(&footer);
        buf.push('\n');
        out(&buf);
        d.rendered_order = order;
        d.rendered_lines = lines;
        d.rendered_header = header;
        d.rendered_footer = footer;
        d.bars_drawn = true;
        d.pending.clear();
    }

    fn redraw_full(&self, d: &mut DisplayInner) {
        let header = self.header_line();
        let new_order = self.visible_indices(d);
        let lines = self.lines_for(&new_order);
        let footer = self.footer_line(d);
        let up = d.rendered_order.len() + 2;
        let mut buf = String::new();
        buf.push_str(&cursor_up(up));
        buf.push_str(CLEAR_EOL);
        buf.push_str(&header);
        buf.push('\n');
        for ln in &lines {
            buf.push_str(CLEAR_EOL);
            buf.push_str(ln);
            buf.push('\n');
        }
        buf.push_str(CLEAR_EOL);
        buf.push_str(&footer);
        buf.push('\n');
        out(&buf);
        d.rendered_order = new_order;
        d.rendered_lines = lines;
        d.rendered_header = header;
        d.rendered_footer = footer;
        d.pending.clear();
    }

    fn update_header(&self, d: &mut DisplayInner) {
        let header = self.header_line();
        if header == d.rendered_header {
            return;
        }
        let up = d.rendered_order.len() + 1;
        out(&format!(
            "{}{}{}{}",
            cursor_up(up),
            CLEAR_EOL,
            header,
            cursor_down(up)
        ));
        d.rendered_header = header;
    }

    pub fn render_locked(&self, d: &mut DisplayInner) {
        if !d.bars_drawn {
            return;
        }
        let new_order = self.visible_indices(d);
        if new_order != d.rendered_order || self.footer_line(d) != d.rendered_footer {
            self.redraw_full(d);
            return;
        }
        if !d.pending.is_empty() {
            let n = d.rendered_order.len();
            let row_map: HashMap<usize, usize> = d
                .rendered_order
                .iter()
                .enumerate()
                .map(|(row, &idx)| (idx, row))
                .collect();
            let mut updates = Vec::new();
            for &idx in &d.pending {
                if let Some(&row) = row_map.get(&idx) {
                    let s = self.states[idx].lock().unwrap();
                    let line = Self::bar_line(&s);
                    if line != d.rendered_lines[row] {
                        updates.push((row, line));
                    }
                }
            }
            updates.sort_by_key(|(row, _)| *row);
            if !updates.is_empty() {
                let mut buf = String::new();
                for (row, line) in updates {
                    let up = n - row + 1;
                    buf.push_str(&cursor_up(up));
                    buf.push_str(CLEAR_EOL);
                    buf.push_str(&line);
                    buf.push_str(&cursor_down(up));
                    d.rendered_lines[row] = line;
                }
                out(&buf);
            }
            d.pending.clear();
        }
        self.update_header(d);
    }

    pub fn start(&self) {
        if !self.use_tui {
            return;
        }
        let mut d = self.inner.lock().unwrap();
        if !d.cursor_hidden {
            out(HIDE_CURSOR);
            d.cursor_hidden = true;
        }
        self.write_initial(&mut d);
    }

    pub fn request_redraw(&self, idx: usize, force: bool) {
        if !self.use_tui {
            return;
        }
        let mut d = self.inner.lock().unwrap();
        d.pending.insert(idx);
        let now = Instant::now();
        if !force && d.last_render.is_some_and(|t| now.duration_since(t) < REDRAW_INTERVAL) {
            return;
        }
        d.last_render = Some(now);
        self.render_locked(&mut d);
    }

    fn enter_manual(&self, d: &mut DisplayInner) -> usize {
        if d.manual {
            d.scroll
        } else {
            d.manual = true;
            d.rendered_order.first().copied().unwrap_or(0)
        }
    }

    pub fn apply(&self, action: Action) {
        if !self.use_tui {
            return;
        }
        let mut d = self.inner.lock().unwrap();
        if self.max_scroll == 0 && !matches!(action, Action::Auto) {
            return;
        }
        match action {
            Action::Auto => {
                d.manual = false;
                d.scroll = 0;
            }
            Action::Up => {
                let s = self.enter_manual(&mut d);
                d.scroll = s.saturating_sub(1).min(self.max_scroll);
            }
            Action::Down => {
                let s = self.enter_manual(&mut d);
                d.scroll = s.saturating_add(1).min(self.max_scroll);
            }
            Action::PageUp => {
                let s = self.enter_manual(&mut d);
                d.scroll = s.saturating_sub(self.view_height).min(self.max_scroll);
            }
            Action::PageDown => {
                let s = self.enter_manual(&mut d);
                d.scroll = s.saturating_add(self.view_height).min(self.max_scroll);
            }
            Action::Home => {
                self.enter_manual(&mut d);
                d.scroll = 0;
            }
            Action::End => {
                self.enter_manual(&mut d);
                d.scroll = self.max_scroll;
            }
        }
        self.render_locked(&mut d);
    }

    pub fn report_plain(&self, idx: usize) {
        if self.use_tui {
            return;
        }
        let _d = self.inner.lock().unwrap();
        let s = self.states[idx].lock().unwrap();
        out(&format!("{}\n", Self::bar_line(&s)));
    }

    pub fn finalize(&self) {
        if !self.use_tui {
            return;
        }
        let mut d = self.inner.lock().unwrap();
        if d.bars_drawn {
            self.redraw_full(&mut d);
        }
        if d.cursor_hidden {
            out(SHOW_CURSOR);
            d.cursor_hidden = false;
        }
    }
}
