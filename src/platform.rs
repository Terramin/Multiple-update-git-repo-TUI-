#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const INVALID_HANDLE: Handle = usize::MAX as *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: i32) -> Handle;
        fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(h: Handle, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(h: Handle, info: *mut Csbi) -> i32;
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }

    type Handler = extern "system" fn(u32) -> i32;

    #[repr(C)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }

    #[repr(C)]
    struct Csbi {
        size: Coord,
        cursor: Coord,
        attributes: u16,
        window: SmallRect,
        max_size: Coord,
    }

    pub fn enable_ansi() -> bool {
        unsafe {
            let mut ok = false;
            for hid in [-11i32, -12] {
                let h = GetStdHandle(hid);
                if h.is_null() || h == INVALID_HANDLE {
                    continue;
                }
                let mut mode = 0u32;
                if GetConsoleMode(h, &mut mode) != 0 && SetConsoleMode(h, mode | 0x0004) != 0 {
                    ok = true;
                }
            }
            ok
        }
    }

    pub fn terminal_size() -> Option<(usize, usize)> {
        unsafe {
            let h = GetStdHandle(-11);
            if h.is_null() || h == INVALID_HANDLE {
                return None;
            }
            let mut info: Csbi = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(h, &mut info) == 0 {
                return None;
            }
            let rows = (info.window.bottom - info.window.top + 1) as usize;
            let cols = (info.window.right - info.window.left + 1) as usize;
            Some((rows, cols))
        }
    }

    pub fn install_ctrl_c() {
        extern "system" fn on_ctrl(_: u32) -> i32 {
            std::process::exit(130)
        }
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    struct WinSize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    extern "C" {
        fn ioctl(fd: i32, request: usize, ...) -> i32;
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> *const c_void;
        #[link_name = "write"]
        fn c_write(fd: i32, buf: *const u8, count: usize) -> isize;
    }

    #[cfg(target_os = "macos")]
    const TIOCGWINSZ: usize = 0x4008_7468;
    #[cfg(not(target_os = "macos"))]
    const TIOCGWINSZ: usize = 0x5413;

    pub fn enable_ansi() -> bool {
        true
    }

    pub fn terminal_size() -> Option<(usize, usize)> {
        unsafe {
            let mut ws: WinSize = std::mem::zeroed();
            if ioctl(1, TIOCGWINSZ, &mut ws) == 0 && ws.ws_row > 0 && ws.ws_col > 0 {
                Some((ws.ws_row as usize, ws.ws_col as usize))
            } else {
                None
            }
        }
    }

    pub fn install_ctrl_c() {
        extern "C" fn on_sigint(_: i32) {
            let msg = crate::consts::SHOW_CURSOR.as_bytes();
            unsafe {
                c_write(1, msg.as_ptr(), msg.len());
            }
            crate::input::restore_input();
            std::process::exit(130);
        }
        unsafe {
            signal(2, on_sigint);
        }
    }
}

pub use imp::*;
