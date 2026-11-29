# Phase 2a: Browser Shell Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Browser that is comfortable to use: pages load without freezing the window (with a Stop button and progress), several tabs, text selection and copy, find in page, zoom, a draggable scroll bar and horizontal scrolling.

**Architecture:** Network work (the document, scripts, style sheets, image download and decoding) moves to a small pool of loader threads in `apps/browser`; the UI thread keeps the DOM, scripts and layout and polls finished jobs on a timer only while something loads. Selection, copy and find work on the display list and live in host-tested `libs/web/src/select.rs`. Tabs wrap today's single-page state.

**Tech Stack:** Rust 2024, `no_std` apps on `rt` (threads, futex mutexes), `libs/web`, `libs/ui`.

**Spec:** `docs/superpowers/specs/2026-11-28-ux-mouse-browser-design.md` (Phase 2: "Loading off the UI thread", "Text", "Browser app" tabs). Other Phase 2 parts are later plans: 2b history / bookmarks / suggestions / downloads, 2c POST + cookies + forms, 2d CSS layout, 2e JavaScript.

## Global Constraints

- Both x86_64 and AArch64; every existing host test and boot case keeps passing (in particular `browser`, `browser-css`, `browser-js`, `browser-hostile`, `idle`).
- The existing page limits stay (≤ 8 style sheets, ≤ 24 images, 8 MiB per resource, 40 MP header limit, 12 MP kept per page, script limits).
- Loader threads never call `ui` (its globals are single-threaded): they return typed results; error pages and every `tr()` string are built on the UI thread.
- No busy waiting: idle loader threads sleep in the kernel (futex); the UI timer runs only while a load is in flight (`idle.test` must stay green).
- User-visible strings through `tr` with Thai entries in `assets/lang/th.txt`.
- One commit per task on branch `ccr-b7da26fa-71bf6q`; README / ROADMAP / TESTING updated in the last task.

## Review Focus

1. Navigating (or closing the tab) while a page still loads: late results of the old load must never show in the new page or another tab. → Task 3 generation check + boot case step (navigate away from `/slow.html` before it finishes).
2. A selection that starts and ends in different text runs, dragged upwards (focus before anchor): copy yields the text in reading order. → Task 2 test `selection_backwards_across_runs`.
3. Find with a needle that differs only in case, and Thai text: found; an empty needle finds nothing. → Task 2 tests `find_is_case_insensitive`, `find_thai`, `find_empty`.
4. Closing the last tab: a fresh new-tab page, not an empty window or a crash. → Task 4 boot step.
5. Zoom changes keep the reading position (scroll scaled, not reset) and links stay clickable at the new scale. → Task 5 boot step (click a link after Ctrl+=).

---

### Task 1: `rt` primitives for worker pools

**Files:**
- Modify: `libs/rt/src/sync.rs` (`pub struct Notify`)
- Modify: `libs/rt/src/thread.rs` (`pub fn spawn_with_stack`)
- Modify: `apps/selftest/src/main.rs` (new check in its threads group)

**Interfaces:**
- Produces: `rt::sync::Notify { /* AtomicU32 */ }` with `pub const fn new() -> Notify`, `pub fn seq(&self) -> u32`, `pub fn wait(&self, seen: u32)` (sleeps in `FUTEX_WAIT` while the sequence is still `seen`), `pub fn notify_all(&self)` (bumps the sequence, `FUTEX_WAKE` all).
- Produces: `rt::thread::spawn_with_stack(stack: usize, f) -> Result<u32, isize>` (stack rounded up to pages, at least 64 KiB); `spawn` calls it with today's 256 KiB.

- [ ] **Step 1:** Add a self-test check `selftest: notify wakes a sleeping thread` to the threads group: a thread waits on a `Notify`, the main thread sets a flag and notifies, the waiter sees the flag within 2 s; a second thread started with `spawn_with_stack(1 << 20, ...)` touches 900 KiB of stack and finishes. Build: `cargo gom build --arch x86_64` — expected: compile error (missing items) = RED.
- [ ] **Step 2:** Implement; build both arches; `cargo gom suite --arch all --only boot,stress` — expected PASS (the self-test prints the new line).
- [ ] **Step 3: Commit** `rt: Notify and threads with a chosen stack size`.

---

### Task 2: Selection, copy and find over the display list (`libs/web/src/select.rs`)

**Files:**
- Create: `libs/web/src/select.rs`; Modify: `libs/web/src/lib.rs` (`pub mod select;` and re-exports)
- Create: `libs/web/tests/select.rs`

**Interfaces:**
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)] pub struct TextPos { pub item: usize, pub byte: usize }` — `item` indexes the display list; ordering is reading order because text items are emitted in reading order.
  - `pub fn text_at(items: &[DisplayItem], x: i32, y: i32, m: &mut dyn TextMeasure) -> Option<TextPos>` — the text run whose line box holds (x, y) (else the nearest run on that line, else the nearest line above), byte offset of the caret nearest x (on char boundaries).
  - `pub fn selected_text(items: &[DisplayItem], a: TextPos, b: TextPos) -> String` — order-insensitive; runs on the same line joined directly, a new line (`'\n'`) when a run starts on a lower line than the previous one ends.
  - `pub fn selection_rects(items: &[DisplayItem], a: TextPos, b: TextPos, m: &mut dyn TextMeasure) -> Vec<Rect>` — one rect per covered run, in page coordinates.
  - `pub fn find_all(items: &[DisplayItem], needle: &str) -> Vec<(TextPos, TextPos)>` — case-insensitive (Unicode simple lowercase), within one run; empty needle → empty.
  - `pub fn word_at(items: &[DisplayItem], p: TextPos, breaks: &mut dyn FnMut(&str) -> (usize, usize)) -> (TextPos, TextPos)` — the word around `p` using the caller's word-bounds function (the Browser passes `text::wordbreak::word_at_caret` with the dictionary).

- [ ] **Step 1: Failing tests** in `libs/web/tests/select.rs` using `common::Fake` (fixed-width measure) and hand-built `DisplayItem::Text` runs:
  - `hit_inside_and_beside_runs` (point in run → its byte; right of the last run on a line → end of it; below everything → last run end)
  - `selection_forward_and_backward_same_line` (`"hello world"`, bytes 0..5 → `"hello"` either order)
  - `selection_backwards_across_runs` (runs `"one two"` line 1, `"three"` line 2; a = (1,3), b = (0,4) → `"two\nthr"`)
  - `selection_rects_cover_each_run`
  - `find_is_case_insensitive` (`"Hello"` in `"say hello HELLO"` → 2 hits)
  - `find_thai` (`"ครับ"` in `"สวัสดีครับ"` → 1 hit at the right byte)
  - `find_empty` → none
  - `word_at_uses_callback`
- [ ] **Step 2: Run** `cargo test -p web --test select` — expected: FAIL (module missing).
- [ ] **Step 3: Implement** `select.rs`.
- [ ] **Step 4: Run** `cargo test -p web` — expected: PASS (all web tests).
- [ ] **Step 5: Commit** `web: selection, copy and find over the display list`.

---

### Task 3: Loading off the UI thread, Stop and progress

**Files:**
- Create: `apps/browser/src/loader.rs` (worker pool, jobs, results)
- Create: `apps/browser/src/net.rs` (document fetch moved out of `main.rs::fetch`, returning `FetchOutcome`; no `tr`)
- Modify: `apps/browser/src/engine.rs` (`prepare` takes prefetched resources; images from decoded results)
- Modify: `apps/browser/src/main.rs` (state machine: Idle / Loading{generation}; Stop button = the Reload button while loading, Esc stops; status bar shows "Loading… n of m"; 30 ms poll timer only while loading)
- Modify: `tests/fixtures/http_server.py` (`/slow.html`: a page with a 6 s image `/slow.png`; `/slow`: answers after 8 s)
- Create: `tests/cases/browser-async.test`

**Interfaces:**
- `net::FetchOutcome` = `Page { url: String, html: String, sec: Security }` | `CertError { url, kind: TlsErrorKind, detail: String }` | `Failed { url, error: FetchError }` where `FetchError` mirrors today's error arms (BadUrl, TooManyRedirects, NoNetwork, TimedOut, Refused, Incompatible, Tls(String), Net(isize), Other(String)); `main.rs` turns it into pages with `tr` exactly as today (`error_page`, `cert_error_page`, Google → DuckDuckGo fallback note).
- `loader::Pool::new(workers: usize) -> Pool` (4 workers, 1 MiB stacks), `pool.submit(gen: u64, job: Job)`, `pool.take_done() -> Vec<(u64, Done)>`, `pool.busy() -> bool`.
- `Job` = `Document(String)` | `Resource { url: String, kind: Kind }` with `Kind` = `Script | Sheet | Image`; `Done` = `Document(FetchOutcome, Vec<(String, Kind)>)` (the document plus the script, sheet and image URLs found by parsing it on the worker) | `Resource { url, kind, data: Result<Vec<u8>, ()>, image: Option<engine::Decoded> }` (images decoded and scaled on the worker; the page pixel budget is applied on the UI thread when kept).
- Flow: navigate → `gen += 1` → `Document` job. On `Done::Document`: submit every script and sheet and image URL (limits as today). When all scripts and sheets of that generation are back: `engine::prepare(html, base, viewport, &resources)` (scripts run with the prefetched sources; a script URL added by a script and not prefetched is skipped and logged `browser: script not prefetched <url>`), lay out, show. Images arriving later are kept and the page is laid out again. Results with an older `gen` are dropped.
- Stop: `gen += 1` (drops everything in flight), status "Stopped", log `browser: stopped <url>`.

- [ ] **Step 1:** Fixture endpoints + `browser-async.test` (`fixture: http`, `machine: usb-hid`): open `/slow.html`; while its image is still loading, type in the address bar, check `changed` on it within 1 s (the window answers); the text of the page shows before the image (`browser: loaded … slow.html` appears, then after the script `browser: image …/slow.png`); then open `/slow`, press Esc after 1 s → `browser: stopped`; open `/next.html` → `browser: loaded …/next.html` and no `browser: loaded …/slow ` afterwards (Review Focus 1: `forbidden:` the late page).
- [ ] **Step 2: Run** `cargo gom suite --arch x86_64 --only browser-async` — expected: FAIL (window blocked, no stop).
- [ ] **Step 3:** Implement `rt`-based pool (`Notify` for the job queue), `net.rs`, engine changes, main loop changes.
- [ ] **Step 4: Run** `cargo gom suite --arch all --only browser,browser-css,browser-js,browser-hostile,browser-async,idle,tls,http` — expected: PASS.
- [ ] **Step 5: Commit** `browser: pages load on worker threads; Stop and progress`.

---

### Task 4: Tabs

**Files:**
- Create: `apps/browser/src/tabs.rs` (`Tab` = today's `Browser` per-page state + its generation; `TabStrip` layout, drawing, hit-test, close buttons, "+")
- Modify: `apps/browser/src/main.rs`
- Create: `tests/cases/browser-tabs.test`

**Interfaces:**
- Strip of 34 px above the toolbar; tabs ≤ 220 px wide, shrink to fit, title + close ✕ (on hover and on the active tab), "+" at the end. Active tab highlighted. Each tab keeps its URL, page, layout, scroll, back / forward, loading state.
- Keys: Ctrl+T new tab (focus address), Ctrl+W close tab, Ctrl+Tab / Ctrl+Shift+Tab next / previous, Ctrl+1…8 tab n, Ctrl+9 last. Mouse: click selects, middle click closes, close button closes, "+" opens. Links: middle click or Ctrl+click opens in a new background tab; the link menu gains "Open link in new tab".
- Window title follows the active tab. Closing the last tab opens a fresh new-tab page (Review Focus 4). Log lines: `browser: tab opened <n>`, `browser: tab closed <n>`.

- [ ] **Step 1:** `browser-tabs.test`: open `/next.html` from the fixture's index by middle click → a second tab (log), Ctrl+Tab switches (title changes: `changed` on the strip), Ctrl+W twice → new-tab page shown (`changed`), no crash.
- [ ] **Step 2: Run** — expected FAIL. **Step 3:** Implement. **Step 4: Run** `--only browser-tabs,browser,browser-css,browser-async` both arches — PASS.
- [ ] **Step 5: Commit** `browser: tabs`.

---

### Task 5: Selection, copy, find, zoom, scroll bar, horizontal scroll

**Files:**
- Modify: `apps/browser/src/main.rs`, `apps/browser/src/engine.rs` (`paint(..., zoom: f32, selection: &[Rect], marks: &[Rect])`, `lay_out(page, width_css)`)
- Create: `apps/browser/src/findbar.rs` (find bar: text box, n of m, previous / next / close)
- Create: `tests/cases/browser-text.test`

**Interfaces:**
- Selection: left-drag on text selects (from `web::select::text_at`); double click selects a word, triple click a line run; Ctrl+A selects the page; Ctrl+C / menu "Copy" copies `selected_text`; selection painted with the accent at 35 % alpha; a click without drag on a link still follows it; the pointer is the I-beam over text (not over links: hand).
- Find: Ctrl+F (or menu "Find in page…") opens a bar under the toolbar; typing highlights all matches (yellow), the current one orange, Enter / Shift+Enter next / previous, scrolls to it, Esc closes; "n of m" or "No results".
- Zoom: Ctrl+= / Ctrl+− / Ctrl+0 and Ctrl+wheel, steps 50 67 80 90 100 110 125 150 175 200 %; layout width = view width / zoom; paint scales positions, sizes and font px; scroll keeps the same document position; percentage shown in the status bar while not 100 %; per tab.
- Scroll bar: a `ui::ScrollBar` on the right of the view (drag thumb, click track = page); horizontal: when the page is wider than the view, `HWHEEL` and Shift+wheel scroll sideways and a horizontal bar shows.
- Page menu gains Copy (with a selection), Select all, Find in page…, Zoom in / out / reset.

- [ ] **Step 1:** `browser-text.test`: on `/next.html` (fixture text) drag across a known phrase, Ctrl+C, paste into the address bar, Enter → log shows the search for that phrase; Ctrl+F `example` → status `1 of 1`-style log `browser: find "example": 1`; Ctrl+= twice then click a link → it opens (Review Focus 5).
- [ ] **Step 2: Run** — FAIL. **Step 3:** Implement. **Step 4: Run** `--only browser-text,browser,browser-css,browser-js,browser-tabs` both arches — PASS.
- [ ] **Step 5: Commit** `browser: select, copy, find in page, zoom, scroll bars`.

---

### Task 6: Whole suite, docs, review

- [ ] **Step 1:** `cargo test -p web -p js -p gfx -p text` — PASS.
- [ ] **Step 2:** `cargo gom suite --arch all` — every case PASS; fix regressions at the root.
- [ ] **Step 3:** README Browser row (tabs, find, zoom, async loading), ROADMAP row "Browser shell (UX phase 2a)", TESTING rows for `browser-async`, `browser-tabs`, `browser-text`; Help page for the Browser (`assets/help/*` if the Browser has one) gains the keys. Commit `docs: browser shell (phase 2a)`; push.
