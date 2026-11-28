#!/usr/bin/env python3
"""Параллельное обновление git-репозиториев (TUI).

Одна строка на репозиторий, обновляется на месте. Изменённые репозитории
помечаются ``[+N -M]`` (плюсы зелёные, минусы красные).
Работает в Linux/macOS-терминале, Windows Terminal и cmd.exe (Windows 10+).

Если репозиториев больше, чем влезает в терминал — показывается «окно»
из самых активных с заголовком-счётчиком.
"""

import argparse
import ctypes
import os
import re
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# ---------------------------------------------------------------------------
# Настройки
# ---------------------------------------------------------------------------
SKIP_DIRS = {
    "node_modules", ".venv", "venv", "target", "build", "dist",
    "__pycache__", ".cache",
}

PROGRESS_RE      = re.compile(
    r"(Receiving objects|Resolving deltas|Checking out files):\s+(\d+)%"
)
STAGE_RANGE = {
    "Receiving objects":   (0,  75),
    "Resolving deltas":    (75, 95),
    "Checking out files":  (95, 100),
}
SEP_RE           = re.compile(rb"[\r\n]")
SHORTSTAT_INS_RE = re.compile(r"(\d+)\s+insertion")
SHORTSTAT_DEL_RE = re.compile(r"(\d+)\s+deletion")

BAR_WIDTH       = 20
NAME_WIDTH      = 20
TAIL_WIDTH      = 16
REDRAW_INTERVAL = 0.05
SPIN_INTERVAL   = 0.125

_SPINNER = "|/-\\"

RESET       = "\033[0m"
BOLD        = "\033[1m"
GREEN       = "\033[32m"
RED         = "\033[31m"
CYAN        = "\033[36m"
DIM         = "\033[90m"
CLEAR_EOL   = "\033[K"
CURSOR_UP   = "\033[{}F"
CURSOR_DOWN = "\033[{}E"
HIDE_CURSOR = "\033[?25l"
SHOW_CURSOR = "\033[?25h"

_ANSI_OK = True


# ---------------------------------------------------------------------------
# Windows: включение VT
# ---------------------------------------------------------------------------
def _enable_ansi_windows():
    global _ANSI_OK
    if os.name != "nt":
        return
    _ANSI_OK = False
    try:
        k32 = ctypes.windll.kernel32
        for hid in (-11, -12):
            h = k32.GetStdHandle(hid)
            mode = ctypes.c_uint32()
            if k32.GetConsoleMode(h, ctypes.byref(mode)):
                if k32.SetConsoleMode(h, mode.value | 0x0004):
                    _ANSI_OK = True
    except Exception:
        pass


# ---------------------------------------------------------------------------
# Состояние репозитория
# ---------------------------------------------------------------------------
class RepoState:
    __slots__ = ("idx", "path", "percent", "status",
                 "plus", "minus", "changed", "error", "elapsed", "spin")

    def __init__(self, idx, path):
        self.idx     = idx
        self.path    = path
        self.percent = 0
        self.status  = "waiting"      # waiting | running | done | error
        self.plus    = 0
        self.minus   = 0
        self.changed = False
        self.error   = ""
        self.elapsed = 0.0
        self.spin    = 0


# ---------------------------------------------------------------------------
# Дисплей: «оконный» TUI или построчный лог
# ---------------------------------------------------------------------------
class Display:
    def __init__(self, states, use_tui, term_h=24):
        self.states   = states
        self.use_tui  = use_tui
        self.lock     = threading.RLock()
        self.num_bars = len(states)

        # 1 строка — заголовок, 1 — «дно» блока (туда встаёт курсор)
        self.view_height = max(1, term_h - 2)

        self.rendered_order = []   # индексы состояний в порядке строк
        self.rendered_lines = []   # кэш строк
        self.rendered_header = ""
        self.pending = set()
        self.last_render = 0.0
        self.bars_drawn = False
        self._cursor_hidden = False

    # ---- форматирование ------------------------------------------------
    @staticmethod
    def _bar(pct):
        filled = int(BAR_WIDTH * pct / 100)
        if filled >= BAR_WIDTH:
            return "=" * BAR_WIDTH
        if filled <= 0:
            return ">" + "-" * (BAR_WIDTH - 1)
        return "=" * filled + ">" + "-" * (BAR_WIDTH - filled - 1)

    def _tail(self, s):
        if s.status == "done" and s.changed:
            plain = f"[+{s.plus} -{s.minus}]"
            ansi  = f"[{GREEN}+{s.plus}{RESET} {RED}-{s.minus}{RESET}]"
        elif s.status == "done":
            plain = "[ok]"
            ansi  = f"{DIM}[ok]{RESET}"
        elif s.status == "error":
            plain = "[ERR]"
            ansi  = f"{RED}{BOLD}[ERR]{RESET}"
        elif s.status == "running":
            ch = _SPINNER[s.spin % len(_SPINNER)]
            plain = f"[{ch}]"
            ansi  = f"{CYAN}[{ch}]{RESET}"
        else:
            plain = "[wait]"
            ansi  = f"{DIM}[wait]{RESET}"
        pad = " " * max(0, TAIL_WIDTH - len(plain))
        return plain, ansi + pad

    def _bar_line(self, s):
        name = s.path.name
        if len(name) > NAME_WIDTH:
            name = name[: NAME_WIDTH - 3] + "..."
        color = {
            "error":   RED,
            "done":    GREEN,
            "running": CYAN,
            "waiting": DIM,
        }.get(s.status, DIM)
        pct = f"{s.percent:>3}%"
        bar = self._bar(s.percent)
        _, tail = self._tail(s)
        return f"{color}{name:<{NAME_WIDTH}} {pct} [{bar}]{RESET} {tail}"

    def _header_line(self):
        running = sum(1 for s in self.states if s.status == "running")
        done    = sum(1 for s in self.states if s.status == "done")
        errors  = sum(1 for s in self.states if s.status == "error")
        wait    = sum(1 for s in self.states if s.status == "waiting")
        return (f"{BOLD}Progress{RESET}: total {self.num_bars}, "
                f"running {running}, done {done}, "
                f"waiting {wait}, errors {errors}")

    # ---- выбор видимых строк ------------------------------------------
    def _visible_indices(self):
        if self.view_height >= self.num_bars:
            return list(range(self.num_bars))
        prio = {"running": 0, "error": 1, "waiting": 2, "done": 3}
        return [s.idx for s in sorted(
            self.states,
            key=lambda s: (prio.get(s.status, 9), s.idx)
        )[: self.view_height]]

    # ---- отрисовка -----------------------------------------------------
    def _write_initial(self):
        header = self._header_line()
        order  = self._visible_indices()
        lines  = [self._bar_line(self.states[i]) for i in order]
        buf = [header, "\n"]
        for ln in lines:
            buf.extend([ln, "\n"])
        sys.stdout.write("".join(buf))
        sys.stdout.flush()
        self.rendered_order  = order
        self.rendered_lines  = lines
        self.rendered_header = header
        self.bars_drawn = True
        self.pending.clear()

    def _redraw_full(self):
        header   = self._header_line()
        new_order = self._visible_indices()
        lines    = [self._bar_line(self.states[i]) for i in new_order]
        n  = len(self.rendered_order)
        up = n + 1
        buf = [CURSOR_UP.format(up), CLEAR_EOL, header, "\n"]
        for ln in lines:
            buf.extend([CLEAR_EOL, ln, "\n"])
        sys.stdout.write("".join(buf))
        sys.stdout.flush()
        self.rendered_order  = new_order
        self.rendered_lines  = lines
        self.rendered_header = header
        self.pending.clear()

    def _update_header(self):
        header = self._header_line()
        if header == self.rendered_header:
            return
        n  = len(self.rendered_order)
        up = n + 1
        sys.stdout.write(
            CURSOR_UP.format(up) + CLEAR_EOL + header + CURSOR_DOWN.format(up)
        )
        sys.stdout.flush()
        self.rendered_header = header

    def _render(self):
        """Отрисовать всё pending. Вызывать только под self.lock."""
        if not self.bars_drawn:
            return

        new_order = self._visible_indices()
        if new_order != self.rendered_order:
            self._redraw_full()
            return

        if self.pending:
            n = len(self.rendered_order)
            row_map = {idx: row for row, idx in enumerate(self.rendered_order)}
            updates = []
            for idx in self.pending:
                row = row_map.get(idx)
                if row is None:
                    continue
                line = self._bar_line(self.states[idx])
                if line == self.rendered_lines[row]:
                    continue
                updates.append((row, line))
            if updates:
                updates.sort()
                buf = []
                for row, line in updates:
                    up = n - row
                    buf.append(CURSOR_UP.format(up))
                    buf.append(CLEAR_EOL)
                    buf.append(line)
                    buf.append(CURSOR_DOWN.format(up))
                    self.rendered_lines[row] = line
                sys.stdout.write("".join(buf))
                sys.stdout.flush()
            self.pending.clear()

        self._update_header()

    # ---- публичное API -------------------------------------------------
    def start(self):
        if not self.use_tui:
            return
        with self.lock:
            if not self._cursor_hidden:
                sys.stdout.write(HIDE_CURSOR)
                sys.stdout.flush()
                self._cursor_hidden = True
            self._write_initial()

    def request_redraw(self, i, force=False):
        if not self.use_tui:
            return
        with self.lock:
            self.pending.add(i)
            now = time.monotonic()
            if not force and now - self.last_render < REDRAW_INTERVAL:
                return
            self.last_render = now
            self._render()

    def report_plain(self, state):
        if self.use_tui:
            return
        with self.lock:
            sys.stdout.write(self._bar_line(state) + "\n")
            sys.stdout.flush()

    def finalize(self):
        if not self.use_tui:
            return
        with self.lock:
            if self.bars_drawn:
                self._redraw_full()
            if self._cursor_hidden:
                sys.stdout.write(SHOW_CURSOR)
                sys.stdout.flush()
                self._cursor_hidden = False


# ---------------------------------------------------------------------------
# Спиннер: отдельный поток, гоняет кадры у running-репо и перерисовывает
# ---------------------------------------------------------------------------
def _spinner_ticker(display, stop_event):
    while not stop_event.wait(SPIN_INTERVAL):
        if not display.use_tui:
            continue
        with display.lock:
            if not display.bars_drawn:
                continue
            for s in display.states:
                if s.status == "running":
                    s.spin += 1
                    display.pending.add(s.idx)
            display._render()


# ---------------------------------------------------------------------------
# Поиск репозиториев
# ---------------------------------------------------------------------------
def find_repos(root):
    root  = Path(root)
    repos = []

    def has_git(p):
        g = p / ".git"
        try:
            return g.is_dir() or g.is_file()
        except OSError:
            return False

    if has_git(root):
        repos.append(root)

    def walk(path):
        try:
            with os.scandir(path) as it:
                entries = list(it)
        except (PermissionError, OSError):
            return
        for entry in entries:
            try:
                if entry.is_symlink() or not entry.is_dir(follow_symlinks=False):
                    continue
            except OSError:
                continue
            if entry.name in SKIP_DIRS or entry.name == ".git":
                continue
            p = Path(entry.path)
            if has_git(p):
                repos.append(p)
            walk(p)

    walk(root)
    return repos


# ---------------------------------------------------------------------------
# Парсер прогресса git
# ---------------------------------------------------------------------------
def _iter_git_lines(stream):
    buf = b""
    while True:
        try:
            chunk = stream.read1(1024) if hasattr(stream, "read1") else stream.read(1024)
        except (ValueError, OSError):
            break
        if not chunk:
            break
        buf += chunk
        while True:
            m = SEP_RE.search(buf)
            if not m:
                break
            yield buf[: m.start()].decode("utf-8", errors="replace")
            buf = buf[m.end():]
    if buf:
        yield buf.decode("utf-8", errors="replace")


def _git_branch(repo):
    out = subprocess.run(
        ["git", "-C", repo, "branch", "--show-current"],
        capture_output=True, text=True, stdin=subprocess.DEVNULL,
    ).stdout.strip()
    if out:
        return out
    out = subprocess.run(
        ["git", "-C", repo, "rev-parse", "--abbrev-ref", "HEAD"],
        capture_output=True, text=True, stdin=subprocess.DEVNULL,
    ).stdout.strip()
    return "" if out == "HEAD" else out


def _reset_and_clean(repo, branch):
    reset = subprocess.run(
        ["git", "-C", repo, "reset", "--hard", f"origin/{branch}"],
        capture_output=True, text=True, stdin=subprocess.DEVNULL,
    )
    if reset.returncode != 0:
        return False, f"reset --hard origin/{branch}: {reset.stderr.strip()}"
    clean = subprocess.run(
        ["git", "-C", repo, "clean", "-fd"],
        capture_output=True, text=True, stdin=subprocess.DEVNULL,
    )
    if clean.returncode != 0:
        return False, f"clean -fd: {clean.stderr.strip()}"
    return True, ""


# ---------------------------------------------------------------------------
# Обновление одного репозитория
# ---------------------------------------------------------------------------
def update_repo(state, display):
    repo  = str(state.path)
    start = time.monotonic()
    try:
        branch = _git_branch(repo)
        if not branch:
            state.status  = "error"
            state.error   = "не удалось определить ветку"
            state.elapsed = time.monotonic() - start
            display.request_redraw(state.idx, force=True)
            display.report_plain(state)
            return

        state.status = "running"
        state.spin   = 0
        display.request_redraw(state.idx, force=True)
        # В plain-режиме сразу показываем, что репо пошло в работу
        display.report_plain(state)

        old_sha = subprocess.run(
            ["git", "-C", repo, "rev-parse", "HEAD"],
            capture_output=True, text=True, stdin=subprocess.DEVNULL,
        ).stdout.strip()

        proc = subprocess.Popen(
            ["git", "-C", repo, "fetch", "--progress", "origin"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL,
        )

        err_tail = []
        if proc.stderr is not None:
            for text in _iter_git_lines(proc.stderr):
                if text.strip():
                    err_tail.append(text.strip())
                    if len(err_tail) > 3:
                        err_tail.pop(0)
                m = PROGRESS_RE.search(text)
                if m:
                    stage, pct = m.group(1), int(m.group(2))
                    lo, hi = STAGE_RANGE.get(stage, (0, 100))
                    new_pct = lo + (hi - lo) * pct // 100
                    if new_pct > state.percent:
                        state.percent = new_pct
                        display.request_redraw(state.idx)

        proc.wait()

        if proc.returncode != 0:
            state.status  = "error"
            state.error   = "git fetch: " + ("; ".join(err_tail) or f"код {proc.returncode}")
            state.elapsed = time.monotonic() - start
            display.request_redraw(state.idx, force=True)
            display.report_plain(state)
            return

        state.percent = 100
        display.request_redraw(state.idx, force=True)

        new_sha = subprocess.run(
            ["git", "-C", repo, "rev-parse", f"origin/{branch}"],
            capture_output=True, text=True, stdin=subprocess.DEVNULL,
        ).stdout.strip()

        changed = bool(old_sha) and bool(new_sha) and old_sha != new_sha

        if changed:
            shortstat = subprocess.run(
                ["git", "-C", repo, "diff", "--shortstat", old_sha, new_sha],
                capture_output=True, text=True, stdin=subprocess.DEVNULL,
            ).stdout.strip()
            mi = SHORTSTAT_INS_RE.search(shortstat)
            md = SHORTSTAT_DEL_RE.search(shortstat)
            state.plus    = int(mi.group(1)) if mi else 0
            state.minus   = int(md.group(1)) if md else 0
            state.changed = True

        ok, err = _reset_and_clean(repo, branch)
        if not ok:
            state.status  = "error"
            state.error   = err
            state.elapsed = time.monotonic() - start
            display.request_redraw(state.idx, force=True)
            display.report_plain(state)
            return

        state.status  = "done"
        state.elapsed = time.monotonic() - start
        display.request_redraw(state.idx, force=True)
        display.report_plain(state)

    except Exception as e:  # noqa: BLE001
        state.status  = "error"
        state.error   = str(e)
        state.elapsed = time.monotonic() - start
        display.request_redraw(state.idx, force=True)
        display.report_plain(state)


# ---------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------
def _check_git() -> bool:
    try:
        subprocess.run(["git", "--version"], capture_output=True, check=True,
                       stdin=subprocess.DEVNULL)
        return True
    except (FileNotFoundError, subprocess.CalledProcessError):
        return False


def _default_jobs() -> int:
    """Сеть — не CPU-bound, но и не стоит забивать remote.
    Разумный диапазон 8..32 — чтобы загрузки шли реально параллельно."""
    cpus = os.cpu_count() or 4
    return max(8, min(32, cpus * 4))


def main():
    parser = argparse.ArgumentParser(
        description="Параллельное обновление git-репозиториев."
    )
    parser.add_argument("-j", "--jobs", type=int, default=None,
                        help="Число параллельных fetch (по умолчанию: авто).")
    parser.add_argument("--no-tui", action="store_true",
                        help="Отключить TUI, печатать построчно.")
    args = parser.parse_args()

    _enable_ansi_windows()

    if not _check_git():
        print("git не найден в PATH. Установите Git и повторите.")
        return

    root = os.getcwd()

    if args.jobs and args.jobs > 0:
        jobs = args.jobs
    else:
        jobs_env = os.environ.get("JOBS", "").strip()
        if jobs_env.isdigit() and int(jobs_env) > 0:
            jobs = int(jobs_env)
        else:
            jobs = _default_jobs()

    print(f"Поиск git-репозиториев (потоков: {jobs})...")
    t0 = time.monotonic()
    repos = find_repos(root)
    total = len(repos)
    print(f"Найдено репозиториев: {total}.")
    print()

    if total == 0:
        print("Готово.")
        if sys.stdin.isatty():
            try:
                input("Нажмите Enter для выхода...")
            except EOFError:
                pass
        return

    try:
        term_size = os.get_terminal_size(sys.stdout.fileno())
        term_h, term_w = term_size.lines, term_size.columns
    except (OSError, ValueError):
        term_h, term_w = 24, 80

    # TUI теперь включается даже если репозиториев много — просто
    # показываем «окно» из самых активных.
    use_tui = (
        not args.no_tui
        and sys.stdout.isatty()
        and _ANSI_OK
        and term_w >= 60
        and term_h >= 6
    )

    states  = [RepoState(i, p) for i, p in enumerate(repos)]
    display = Display(states, use_tui, term_h=term_h)
    display.start()

    stop_event = threading.Event()
    ticker = threading.Thread(
        target=_spinner_ticker,
        args=(display, stop_event),
        daemon=True,
    )
    ticker.start()

    pool = ThreadPoolExecutor(max_workers=jobs)
    try:
        for st in states:
            pool.submit(update_repo, st, display)
        pool.shutdown(wait=True)
    except KeyboardInterrupt:
        display.finalize()
        sys.stdout.flush()
        os._exit(130)
    finally:
        stop_event.set()

    display.finalize()

    elapsed = time.monotonic() - t0
    updated = sum(1 for s in states if s.changed)
    errors  = [s for s in states if s.status == "error"]

    print(f"\nГотово за {elapsed:.1f}s: всего {total}, "
          f"обновлено {updated}, ошибок {len(errors)}.")
    if errors:
        print("Ошибки:")
        for s in errors:
            print(f"  {s.path.name}: {s.error}")

    if sys.stdin.isatty():
        try:
            input("\nНажмите Enter для выхода...")
        except EOFError:
            pass


if __name__ == "__main__":
    main()