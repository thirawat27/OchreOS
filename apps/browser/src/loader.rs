//! Loader threads: documents, scripts, style sheets and images are fetched
//! (and images decoded) away from the UI thread, so the window keeps
//! answering while a page loads. Every job carries the generation of the
//! load it belongs to (each load of each tab has its own); the UI thread
//! hands results to the tab loading that generation, and [`Pool::cancel`]
//! makes workers skip jobs of a load nobody wants any more.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use rt::sync::{Mutex, Notify};

use crate::engine;
use crate::net::{self, FetchOutcome};

/// Loader threads, and the stack each gets (TLS handshakes and image
/// decoding need more than the default).
const WORKERS: usize = 4;
const STACK: usize = 1 << 20;
/// External scripts fetched for one page at most (style sheets and images:
/// the engine's limits).
pub const MAX_SCRIPTS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Script,
    Sheet,
    Image,
}

/// A resource of a page: `key` as the document wrote it (images are drawn
/// by it), `url` resolved.
#[derive(Clone)]
pub struct Resource {
    pub key: String,
    pub url: String,
    pub kind: Kind,
}

pub enum Job {
    Document(String),
    Resource(Resource),
}

pub enum Done {
    /// The document, and the resources it names (found by parsing it here).
    Document(FetchOutcome, Vec<Resource>),
    /// A script or style sheet's text, or a decoded image; `Err` holds what
    /// to log after the resource's name (empty: it could not be fetched,
    /// which is not logged).
    Text(Resource, Result<String, String>),
    Image(Resource, Result<engine::Decoded, String>),
}

struct Shared {
    jobs: Mutex<VecDeque<(u64, Job)>>,
    done: Mutex<Vec<(u64, Done)>>,
    work: Notify,
    /// Recently cancelled generations: their jobs are skipped.
    cancelled: Mutex<VecDeque<u64>>,
}

/// Cancelled generations remembered (older ones have no jobs left).
const CANCELLED_KEPT: usize = 64;

/// Held while an image is decoded.
static DECODE: Mutex<()> = Mutex::new(());

pub struct Pool {
    shared: &'static Shared,
}

impl Pool {
    pub fn new() -> Pool {
        let shared: &'static Shared = Box::leak(Box::new(Shared {
            jobs: Mutex::new(VecDeque::new()),
            done: Mutex::new(Vec::new()),
            work: Notify::new(),
            cancelled: Mutex::new(VecDeque::new()),
        }));
        for _ in 0..WORKERS {
            if let Err(e) = rt::thread::spawn_with_stack(STACK, move || worker(shared)) {
                rt::println!("browser: cannot start a loader thread: {}", abi::err::name(e));
            }
        }
        Pool { shared }
    }

    pub fn submit(&self, generation: u64, job: Job) {
        self.shared.jobs.lock().push_back((generation, job));
        self.shared.work.notify_all();
    }

    /// Drop the queued jobs of a load and skip those not started yet.
    pub fn cancel(&self, generation: u64) {
        {
            let mut c = self.shared.cancelled.lock();
            if c.len() >= CANCELLED_KEPT {
                c.pop_front();
            }
            c.push_back(generation);
        }
        self.shared.jobs.lock().retain(|(g, _)| *g != generation);
    }

    /// Results finished since the last call.
    pub fn take_done(&self) -> Vec<(u64, Done)> {
        core::mem::take(&mut *self.shared.done.lock())
    }
}

fn worker(s: &'static Shared) {
    loop {
        let seen = s.work.seq();
        let next = s.jobs.lock().pop_front();
        let Some((generation, job)) = next else {
            s.work.wait(seen);
            continue;
        };
        if !s.cancelled.lock().contains(&generation) {
            let done = run(job);
            s.done.lock().push((generation, done));
        }
    }
}

fn run(job: Job) -> Done {
    match job {
        Job::Document(url) => {
            let outcome = net::fetch_document(&url);
            let res = match &outcome {
                FetchOutcome::Page { url, html, .. } => resources(html, url),
                _ => Vec::new(),
            };
            Done::Document(outcome, res)
        }
        Job::Resource(r) => {
            let data = engine::fetch_bytes(&r.url);
            match r.kind {
                Kind::Image => {
                    // One full decode at a time: four large images decoded at
                    // once would need four times the memory.
                    let got = data.ok_or_else(String::new).and_then(|d| {
                        let _one = DECODE.lock();
                        engine::decode_image(&d)
                    });
                    Done::Image(r, got)
                }
                _ => {
                    let got = data.map(|d| String::from_utf8_lossy(&d).into_owned()).ok_or_else(String::new);
                    Done::Text(r, got)
                }
            }
        }
    }
}

/// The scripts, linked style sheets and images a document names (before its
/// scripts run), resolved against its base, within the page limits.
fn resources(html: &str, page_url: &str) -> Vec<Resource> {
    let doc = web::parse_html(html, &web::Limits::default());
    let base = doc.base_href().map(|b| net::resolve(page_url, b)).unwrap_or_else(|| String::from(page_url));
    let mut out: Vec<Resource> = Vec::new();
    let mut add = |key: String, kind: Kind, cap: usize| {
        let inline = key.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:"));
        let url = if inline { key.clone() } else { net::resolve(&base, &key) };
        if out.iter().filter(|r| r.kind == kind).count() < cap && !out.iter().any(|r| r.kind == kind && r.key == key) {
            out.push(Resource { key, url, kind });
        }
    };
    for s in doc.script_sources() {
        add(s, Kind::Script, MAX_SCRIPTS);
    }
    for s in doc.style_sources() {
        if let web::StyleSource::Link(h) = s {
            add(h, Kind::Sheet, engine::MAX_SHEETS);
        }
    }
    for s in doc.image_sources() {
        add(s, Kind::Image, engine::MAX_IMAGES);
    }
    out
}
