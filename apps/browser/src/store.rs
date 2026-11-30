//! History and bookmarks on disk, in /home/.browser (the user's, mode 0700).
//! Files are written whole to a temporary name and renamed, so a file is
//! never seen half-written; with two Browser windows the last save wins.

use alloc::format;
use alloc::string::String;

use browserdata::{Bookmarks, History};

const DIR: &str = "/home/.browser";
const HISTORY: &str = "/home/.browser/history.tsv";
const BOOKMARKS: &str = "/home/.browser/bookmarks.tsv";

pub struct Store {
    pub history: History,
    pub bookmarks: Bookmarks,
}

fn read(path: &str) -> String {
    rt::fs::read(path).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()
}

fn write(path: &str, text: &str) {
    if !rt::fs::exists(DIR) {
        let _ = rt::fs::mkdir(DIR);
    }
    let _ = rt::user::chmod(DIR, 0o700);
    let tmp = format!("{path}.tmp");
    match rt::fs::write(&tmp, text.as_bytes()).and_then(|_| rt::fs::rename(&tmp, path)) {
        Ok(()) => {}
        Err(e) => rt::println!("browser: cannot save {}: {}", path, abi::err::name(e)),
    }
}

impl Store {
    pub fn load() -> Store {
        Store { history: History::parse(&read(HISTORY)), bookmarks: Bookmarks::parse(&read(BOOKMARKS)) }
    }
    pub fn save_history(&self) {
        write(HISTORY, &self.history.serialize());
    }
    pub fn save_bookmarks(&self) {
        write(BOOKMARKS, &self.bookmarks.serialize());
    }
}
