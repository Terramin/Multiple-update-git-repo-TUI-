mod consts;
mod display;
mod git;
mod input;
mod platform;
mod state;
mod updater;

use std::env;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::display::Display;
use crate::git::{find_repos, git_available};
use crate::state::{RepoState, Status};
use crate::updater::update_repo;

const SPIN_INTERVAL: Duration = Duration::from_millis(125);

fn default_jobs() -> usize {
    let cpus = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    cpus.saturating_mul(4).clamp(8, 32)
}

fn print_help() {
    println!("Параллельное обновление git-репозиториев.\n");
    println!("Использование: git-update-tui [OPTIONS]\n");
    println!("  -j, --jobs N   Число параллельных fetch (по умолчанию: авто).");
    println!("      --no-tui   Отключить TUI, печатать построчно.");
    println!("  -h, --help     Показать эту справку.");
}

fn wait_enter(prompt: &str) {
    if io::stdin().is_terminal() {
        print!("{prompt}");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
    }
}

fn main() {
    platform::install_ctrl_c();
    let ansi_ok = platform::enable_ansi();

    let args: Vec<String> = env::args().skip(1).collect();
    let mut jobs: Option<usize> = None;
    let mut no_tui = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "--no-tui" => no_tui = true,
            "-j" | "--jobs" => {
                i += 1;
                if i < args.len() {
                    jobs = args[i].parse().ok();
                }
            }
            s if s.starts_with("--jobs=") => jobs = s[7..].parse().ok(),
            s if s.starts_with("-j") && s.len() > 2 => jobs = s[2..].parse().ok(),
            _ => {}
        }
        i += 1;
    }

    if !git_available() {
        println!("git не найден в PATH. Установите Git и повторите.");
        return;
    }

    let jobs = match jobs {
        Some(j) if j > 0 => j,
        _ => env::var("JOBS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&j| j > 0)
            .unwrap_or_else(default_jobs),
    };

    println!("Поиск git-репозиториев (потоков: {jobs})...");
    let t0 = Instant::now();
    let root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repos = find_repos(&root);
    let total = repos.len();
    println!("Найдено репозиториев: {total}.");
    println!();

    if total == 0 {
        println!("Готово.");
        wait_enter("Нажмите Enter для выхода...");
        return;
    }

    let (term_h, term_w) = platform::terminal_size().unwrap_or((24, 80));
    let use_tui =
        !no_tui && io::stdout().is_terminal() && ansi_ok && term_w >= 60 && term_h >= 6;

    let states: Vec<_> = repos
        .into_iter()
        .enumerate()
        .map(|(i, p)| Arc::new(Mutex::new(RepoState::new(i, p))))
        .collect();
    let display = Arc::new(Display::new(states.clone(), use_tui, term_h));
    display.start();

    let stop_ticker = Arc::new(AtomicBool::new(false));
    let quit = Arc::new(AtomicBool::new(false));
    input::spawn(display.clone(), quit.clone());
    {
        let stop_t = stop_ticker.clone();
        let display_t = display.clone();
        thread::spawn(move || {
            while !stop_t.load(Ordering::Relaxed) {
                thread::sleep(SPIN_INTERVAL);
                if !display_t.use_tui {
                    continue;
                }
                let mut d = display_t.inner.lock().unwrap();
                if !d.bars_drawn {
                    continue;
                }
                for st in &display_t.states {
                    let mut s = st.lock().unwrap();
                    if s.status == Status::Running {
                        s.spin += 1;
                        d.pending.insert(s.idx);
                    }
                }
                display_t.render_locked(&mut d);
            }
        });
    }

    let (tx, rx) = mpsc::channel::<usize>();
    let rx = Arc::new(Mutex::new(rx));
    let mut handles = Vec::new();
    for _ in 0..jobs.min(total) {
        let rx = rx.clone();
        let display = display.clone();
        let states = states.clone();
        handles.push(thread::spawn(move || loop {
            let i = match rx.lock().unwrap().recv() {
                Ok(i) => i,
                Err(_) => break,
            };
            update_repo(&states[i], &display);
        }));
    }
    for i in 0..total {
        let _ = tx.send(i);
    }
    drop(tx);
    for h in handles {
        let _ = h.join();
    }

    stop_ticker.store(true, Ordering::Relaxed);
    if use_tui {
        while !quit.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
    }
    display.finalize();
    input::restore_input();

    let elapsed = t0.elapsed().as_secs_f64();
    let mut updated = 0usize;
    let mut errors: Vec<(String, String)> = Vec::new();
    for st in &states {
        let s = st.lock().unwrap();
        if s.changed {
            updated += 1;
        }
        if s.status == Status::Error {
            let name = s
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            errors.push((name, s.error.clone()));
        }
    }

    println!(
        "\nГотово за {elapsed:.1}s: всего {total}, обновлено {updated}, ошибок {}.",
        errors.len()
    );
    if !errors.is_empty() {
        println!("Ошибки:");
        for (name, err) in &errors {
            println!("  {name}: {err}");
        }
    }
    if !use_tui {
        wait_enter("\nНажмите Enter для выхода...");
    }
}
