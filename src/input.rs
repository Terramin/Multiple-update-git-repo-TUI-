#[cfg(unix)]
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
#[cfg(windows)]
use std::time::Duration;

use crate::display::{Action, Display};

#[derive(Clone, Copy)]
enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Auto,
    Quit,
    None,
}

#[cfg(windows)]
#[link(name = "msvcrt")]
extern "C" {
    fn _kbhit() -> i32;
    fn _getch() -> i32;
}

#[cfg(unix)]
mod term {
    #[cfg(not(target_os = "macos"))]
    const CC_LEN: usize = 32;
    #[cfg(target_os = "macos")]
    const CC_LEN: usize = 20;

    #[cfg(not(target_os = "macos"))]
    const VMIN: usize = 6;
    #[cfg(not(target_os = "macos"))]
    const VTIME: usize = 5;
    #[cfg(target_os = "macos")]
    const VMIN: usize = 16;
    #[cfg(target_os = "macos")]
    const VTIME: usize = 17;

    const ICANON: u32 = 0x0002;
    const ECHO: u32 = 0x0008;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Termios {
        c_iflag: u32,
        c_oflag: u32,
        c_cflag: u32,
        c_lflag: u32,
        #[cfg(not(target_os = "macos"))]
        c_line: u8,
        c_cc: [u8; CC_LEN],
        c_ispeed: u32,
        c_ospeed: u32,
    }

    extern "C" {
        fn tcgetattr(fd: i32, t: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, action: i32, t: *const Termios) -> i32;
    }

    static mut SAVED: Option<Termios> = None;

    pub fn setup() {
        unsafe {
            let mut t: Termios = std::mem::zeroed();
            if tcgetattr(0, &mut t) != 0 {
                return;
            }
            SAVED = Some(t);
            let mut n = t;
            n.c_lflag &= !(ICANON | ECHO);
            n.c_cc[VMIN] = 0;
            n.c_cc[VTIME] = 1;
            tcsetattr(0, 0, &n);
        }
    }

    pub fn restore() {
        unsafe {
            let saved = SAVED;
            if let Some(t) = saved {
                SAVED = None;
                tcsetattr(0, 0, &t);
            }
        }
    }
}

#[cfg(unix)]
pub fn restore_input() {
    term::restore();
}

#[cfg(not(unix))]
pub fn restore_input() {}

#[cfg(unix)]
fn read_byte() -> u8 {
    let mut b = [0u8; 1];
    let n = std::io::stdin().lock().read(&mut b).unwrap_or(0);
    if n == 0 {
        0
    } else {
        b[0]
    }
}

#[cfg(unix)]
fn next_key() -> Key {
    let mut b = [0u8; 1];
    let n = std::io::stdin().lock().read(&mut b).unwrap_or(0);
    if n == 0 {
        return Key::None;
    }
    match b[0] {
        b'w' | b'k' => Key::Up,
        b's' | b'j' => Key::Down,
        b'u' => Key::PageUp,
        b'd' => Key::PageDown,
        b'g' => Key::Home,
        b'G' => Key::End,
        b'a' | b'A' => Key::Auto,
        b'q' | b'Q' | b'\n' | b'\r' => Key::Quit,
        27 => {
            if read_byte() != b'[' {
                return Key::Auto;
            }
            match read_byte() {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'5' => {
                    read_byte();
                    Key::PageUp
                }
                b'6' => {
                    read_byte();
                    Key::PageDown
                }
                b'1' | b'H' => {
                    read_byte();
                    Key::Home
                }
                b'4' | b'F' => {
                    read_byte();
                    Key::End
                }
                _ => Key::Auto,
            }
        }
        _ => Key::None,
    }
}

#[cfg(windows)]
fn next_key() -> Key {
    if unsafe { _kbhit() } == 0 {
        return Key::None;
    }
    let c = unsafe { _getch() };
    match c {
        224 | 0 => match unsafe { _getch() } {
            72 => Key::Up,
            80 => Key::Down,
            73 => Key::PageUp,
            81 => Key::PageDown,
            71 => Key::Home,
            79 => Key::End,
            _ => Key::None,
        },
        27 => Key::Auto,
        c if c == b'w' as i32 || c == b'k' as i32 => Key::Up,
        c if c == b's' as i32 || c == b'j' as i32 => Key::Down,
        c if c == b'u' as i32 => Key::PageUp,
        c if c == b'd' as i32 => Key::PageDown,
        c if c == b'g' as i32 => Key::Home,
        c if c == b'G' as i32 => Key::End,
        c if c == b'a' as i32 || c == b'A' as i32 => Key::Auto,
        c if c == b'q' as i32 || c == b'Q' as i32 || c == 13 || c == 10 => Key::Quit,
        _ => Key::None,
    }
}

pub fn spawn(display: Arc<Display>, quit: Arc<AtomicBool>) {
    if !display.use_tui {
        return;
    }
    thread::spawn(move || {
        #[cfg(unix)]
        term::setup();
        while !quit.load(Ordering::Relaxed) {
            let key = next_key();
            let action = match key {
                Key::Up => Some(Action::Up),
                Key::Down => Some(Action::Down),
                Key::PageUp => Some(Action::PageUp),
                Key::PageDown => Some(Action::PageDown),
                Key::Home => Some(Action::Home),
                Key::End => Some(Action::End),
                Key::Auto => Some(Action::Auto),
                Key::Quit => None,
                Key::None => None,
            };
            if matches!(key, Key::Quit) {
                quit.store(true, Ordering::Relaxed);
            } else if let Some(a) = action {
                display.apply(a);
            }
            #[cfg(windows)]
            if matches!(key, Key::None) {
                thread::sleep(Duration::from_millis(25));
            }
        }
        #[cfg(unix)]
        term::restore();
    });
}
