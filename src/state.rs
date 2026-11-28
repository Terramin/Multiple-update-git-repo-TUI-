use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Running,
    Done,
    Error,
}

impl Status {
    pub fn priority(self) -> u8 {
        match self {
            Status::Running => 0,
            Status::Error => 1,
            Status::Waiting => 2,
            Status::Done => 3,
        }
    }
}

pub struct RepoState {
    pub idx: usize,
    pub path: PathBuf,
    pub percent: u32,
    pub status: Status,
    pub plus: u32,
    pub minus: u32,
    pub changed: bool,
    pub error: String,
    #[allow(dead_code)]
    pub elapsed: f64,
    pub spin: usize,
}

impl RepoState {
    pub fn new(idx: usize, path: PathBuf) -> Self {
        Self {
            idx,
            path,
            percent: 0,
            status: Status::Waiting,
            plus: 0,
            minus: 0,
            changed: false,
            error: String::new(),
            elapsed: 0.0,
            spin: 0,
        }
    }
}

pub type SharedState = Arc<Mutex<RepoState>>;
