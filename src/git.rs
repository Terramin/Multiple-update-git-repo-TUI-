use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::consts::SKIP_DIRS;

fn has_git(p: &Path) -> bool {
    p.join(".git").exists()
}

pub fn find_repos(root: &Path) -> Vec<PathBuf> {
    fn walk(path: &Path, repos: &mut Vec<PathBuf>) {
        let entries = match fs::read_dir(path) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if SKIP_DIRS.contains(&name.as_ref()) || name == ".git" {
                continue;
            }
            let p = entry.path();
            if has_git(&p) {
                repos.push(p.clone());
            }
            walk(&p, repos);
        }
    }

    let mut repos = Vec::new();
    if has_git(root) {
        repos.push(root.to_path_buf());
    }
    walk(root, &mut repos);
    repos
}

fn run_git(args: &[&str]) -> io::Result<Output> {
    Command::new("git")
        .args(args)
        .stdin(Stdio::null())
        .output()
}

pub fn git_out(repo: &Path, args: &[&str]) -> Result<String, String> {
    let r = repo.to_string_lossy();
    let mut full: Vec<&str> = vec!["-C", r.as_ref()];
    full.extend_from_slice(args);
    let out = run_git(&full).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn git_branch(repo: &Path) -> String {
    let branch = git_out(repo, &["branch", "--show-current"]).unwrap_or_default();
    if !branch.is_empty() {
        return branch;
    }
    let branch = git_out(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if branch == "HEAD" {
        String::new()
    } else {
        branch
    }
}

pub fn reset_and_clean(repo: &Path, branch: &str) -> Result<(), String> {
    let target = format!("origin/{branch}");
    let out = run_git(&[
        "-C",
        repo.to_string_lossy().as_ref(),
        "reset",
        "--hard",
        &target,
    ])
    .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "reset --hard {}: {}",
            target,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let out =
        run_git(&["-C", repo.to_string_lossy().as_ref(), "clean", "-fd"]).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "clean -fd: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

pub fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn parse_progress(text: &str) -> Option<u32> {
    const STAGES: [(&str, u32, u32); 3] = [
        ("Receiving objects", 0, 75),
        ("Resolving deltas", 75, 95),
        ("Checking out files", 95, 100),
    ];
    for (name, lo, hi) in STAGES {
        if let Some(pos) = text.find(name) {
            if let Some(rest) = text[pos + name.len()..].trim_start().strip_prefix(':') {
                let digits: String = rest
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(pct) = digits.parse::<u32>() {
                    return Some(lo + (hi - lo) * pct / 100);
                }
            }
        }
    }
    None
}

pub fn count_before(text: &str, keyword: &str) -> u32 {
    if let Some(pos) = text.find(keyword) {
        let before = text[..pos].trim_end();
        let reversed: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let digits: String = reversed.chars().rev().collect();
        return digits.parse().unwrap_or(0);
    }
    0
}

fn handle_git_line<F: FnMut(&str)>(text: &str, err_tail: &mut Vec<String>, on_line: &mut F) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        err_tail.push(trimmed.to_string());
        if err_tail.len() > 3 {
            err_tail.remove(0);
        }
    }
    on_line(text);
}

pub fn fetch_progress<F>(repo: &Path, mut on_line: F) -> Result<(i32, Vec<String>), String>
where
    F: FnMut(&str),
{
    let r = repo.to_string_lossy();
    let mut child = Command::new("git")
        .args(["-C", r.as_ref(), "fetch", "--progress", "origin"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stderr = child.stderr.take().unwrap();
    let mut err_tail: Vec<String> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];

    loop {
        let n = stderr.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        loop {
            let sep = buf.iter().position(|&b| b == b'\r' || b == b'\n');
            match sep {
                Some(p) => {
                    let raw: Vec<u8> = buf.drain(..=p).collect();
                    let text = String::from_utf8_lossy(&raw[..raw.len() - 1]).into_owned();
                    handle_git_line(&text, &mut err_tail, &mut on_line);
                }
                None => break,
            }
        }
    }
    if !buf.is_empty() {
        let text = String::from_utf8_lossy(&buf).into_owned();
        handle_git_line(&text, &mut err_tail, &mut on_line);
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    Ok((status.code().unwrap_or(-1), err_tail))
}
