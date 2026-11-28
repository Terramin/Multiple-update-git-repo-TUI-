use std::path::Path;
use std::time::Instant;

use crate::display::Display;
use crate::git::{count_before, fetch_progress, git_branch, git_out, parse_progress, reset_and_clean};
use crate::state::{SharedState, Status};

pub fn update_repo(state: &SharedState, display: &Display) {
    let (idx, path) = {
        let s = state.lock().unwrap();
        (s.idx, s.path.clone())
    };
    let start = Instant::now();

    if let Err(error) = update_repo_inner(state, display, &path, idx, start) {
        {
            let mut s = state.lock().unwrap();
            s.status = Status::Error;
            s.error = error;
            s.elapsed = start.elapsed().as_secs_f64();
        }
        display.request_redraw(idx, true);
        display.report_plain(idx);
    }
}

fn update_repo_inner(
    state: &SharedState,
    display: &Display,
    repo: &Path,
    idx: usize,
    start: Instant,
) -> Result<(), String> {
    let branch = git_branch(repo);
    if branch.is_empty() {
        return Err("не удалось определить ветку".to_string());
    }

    {
        let mut s = state.lock().unwrap();
        s.status = Status::Running;
        s.spin = 0;
    }
    display.request_redraw(idx, true);
    display.report_plain(idx);

    let old_sha = git_out(repo, &["rev-parse", "HEAD"])?;

    let (code, err_tail) = fetch_progress(repo, |text| {
        if let Some(new_pct) = parse_progress(text) {
            let mut s = state.lock().unwrap();
            if new_pct > s.percent {
                s.percent = new_pct;
                let i = s.idx;
                drop(s);
                display.request_redraw(i, false);
            }
        }
    })?;

    if code != 0 {
        let detail = if err_tail.is_empty() {
            format!("код {code}")
        } else {
            err_tail.join("; ")
        };
        return Err(format!("git fetch: {detail}"));
    }

    {
        state.lock().unwrap().percent = 100;
    }
    display.request_redraw(idx, true);

    let origin_ref = format!("origin/{branch}");
    let new_sha = git_out(repo, &["rev-parse", &origin_ref])?;
    let changed = !old_sha.is_empty() && !new_sha.is_empty() && old_sha != new_sha;

    if changed {
        let shortstat = git_out(
            repo,
            &["diff", "--shortstat", old_sha.as_str(), new_sha.as_str()],
        )?;
        let plus = count_before(&shortstat, "insertion");
        let minus = count_before(&shortstat, "deletion");
        let mut s = state.lock().unwrap();
        s.plus = plus;
        s.minus = minus;
        s.changed = true;
    }

    reset_and_clean(repo, &branch)?;

    {
        let mut s = state.lock().unwrap();
        s.status = Status::Done;
        s.elapsed = start.elapsed().as_secs_f64();
    }
    display.request_redraw(idx, true);
    display.report_plain(idx);
    Ok(())
}
