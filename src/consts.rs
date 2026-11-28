use std::io::{self, Write};

pub const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".venv",
    "venv",
    "target",
    "build",
    "dist",
    "__pycache__",
    ".cache",
];

pub const BAR_WIDTH: usize = 20;
pub const NAME_WIDTH: usize = 20;
pub const TAIL_WIDTH: usize = 16;

pub const SPINNER: &[u8] = b"|/-\\";

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const GREEN: &str = "\x1b[32m";
pub const RED: &str = "\x1b[31m";
pub const CYAN: &str = "\x1b[36m";
pub const DIM: &str = "\x1b[90m";
pub const CLEAR_EOL: &str = "\x1b[K";
pub const CLEAR_SCREEN: &str = "\x1b[2J";
pub const HOME: &str = "\x1b[H";
pub const HIDE_CURSOR: &str = "\x1b[?25l";
pub const SHOW_CURSOR: &str = "\x1b[?25h";

pub fn cursor_up(n: usize) -> String {
    format!("\x1b[{n}F")
}

pub fn cursor_down(n: usize) -> String {
    format!("\x1b[{n}E")
}

pub fn out(s: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(s.as_bytes());
    let _ = stdout.flush();
}
