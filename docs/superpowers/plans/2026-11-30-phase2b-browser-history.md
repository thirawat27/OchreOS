# Phase 2b: Browser History, Bookmarks, Suggestions, Downloads — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Browser remembers where you have been and what you saved: history, bookmarks (star, bar, pages), address-bar suggestions while typing, and files that are not pages are downloaded to `/home/Downloads`.

**Architecture:** The data model (records, file format, suggestion ranking, download names) is a new host-tested `no_std` crate `libs/browserdata`; the Browser keeps the lists in memory, saves them to `/home/.browser/` (owned by the user, mode 0700), and adds UI: a star in the address bar, a bookmarks bar, a suggestions drop-down, `about:history` / `about:bookmarks` / `about:downloads` pages.

**Tech Stack:** Rust 2024 `no_std` + `alloc`; `rt::fs`, `rt::user::chmod`; `libs/ui`.

**Spec:** `docs/superpowers/specs/2026-11-28-ux-mouse-browser-design.md` (Phase 2 item 7: "address bar with suggestions from history and bookmarks, bookmarks (star, bar, manager page), history page, downloads"; "Calls made by the designer": Browser data in `/home/.browser`, mode 0700, downloads to `/home/Downloads`).

## Global Constraints

- Both arches; every existing case stays green.
- Files: `/home/.browser/history.tsv`, `/home/.browser/bookmarks.tsv`; directory mode 0700; one record per line, tab-separated, tabs / newlines / backslashes in fields escaped (`\t`, `\n`, `\\`); unknown or broken lines are skipped, never fatal.
- History keeps at most 2000 entries (least recently visited dropped); bookmarks at most 1000; a title at most 300 chars, a URL at most 4096 bytes (longer: not stored).
- `about:` pages, `file://` pages and error pages are not recorded in history.
- Downloads: never overwrite — `name.ext`, `name (1).ext`, …; names cleaned of `/`, control characters and leading dots; at most 16 MiB (the HTTP client's limit).
- Strings through `tr` with Thai entries; one commit per task; docs in the last task.

## Review Focus

1. A history or bookmarks file that is corrupt (binary garbage, a 1 MB line, missing fields): the Browser starts, skips bad lines. → Task 1 test `parse_skips_garbage`.
2. Two Browser windows saving at once: the last writer wins, the file is never half-written (write to `*.tmp` then rename). → Task 2 step.
3. A download whose name comes from the server (`Content-Disposition: attachment; filename="../../x"`): the file lands in `/home/Downloads` with a clean name. → Task 1 test `download_names_are_clean`.
4. Typing in the address bar with thousands of history entries: suggestions stay instant (ranking is linear, at most 6 shown). → Task 1 test `suggest_is_bounded`.
5. A page whose title contains a tab or newline: stored and read back unchanged. → Task 1 test `round_trip_escapes`.

---

### Task 1: `libs/browserdata` (host-tested model)

**Files:** Create `libs/browserdata/{Cargo.toml,src/lib.rs}`, `libs/browserdata/tests/data.rs`; add to the workspace (`libs/*` already covers it) and to `apps/browser/Cargo.toml`.

**Interfaces (produced):**
- `pub struct Visit { pub url: String, pub title: String, pub visits: u32, pub last: u64 }`
- `pub struct History { pub entries: Vec<Visit> }`: `parse(&str) -> History`, `serialize(&self) -> String`, `record(&mut self, url, title, now_secs)` (moves to most recent, counts visits, caps at 2000), `remove(&mut self, url)`, `clear(&mut self)`, `recent(&self, n) -> &[Visit]` order newest first.
- `pub struct Bookmark { pub url: String, pub title: String, pub added: u64 }`; `pub struct Bookmarks { pub items: Vec<Bookmark> }`: `parse`, `serialize`, `contains(url)`, `toggle(url, title, now) -> bool` (true = now bookmarked), `remove(url)`; cap 1000.
- `pub struct Suggestion { pub url: String, pub title: String, pub bookmarked: bool }`; `pub fn suggest(query: &str, h: &History, b: &Bookmarks, max: usize) -> Vec<Suggestion>` — case-insensitive; score: URL host starts with query (after `https://`, `www.`) 3, title or URL contains every word 1; bookmarks +1, visits as tie-break, then recency; duplicates merged; empty query → none.
- `pub fn download_name(url: &str, content_disposition: Option<&str>, content_type: Option<&str>) -> String` and `pub fn unique_name(dir_names: &[String], name: &str) -> String`.
- `pub fn is_page(content_type: Option<&str>, content_disposition: Option<&str>) -> bool` — HTML, text, XHTML, and missing types are pages; `attachment` never.

- [ ] Tests first (`round_trip_escapes`, `parse_skips_garbage`, `record_moves_to_front_and_caps`, `toggle_bookmark`, `suggest_ranks_host_prefix_first`, `suggest_merges_bookmark_and_history`, `suggest_is_bounded` (10 000 entries, < 1 s debug, ≤ max results), `download_names_are_clean` (`../../x` → `x`, `.hidden` → `hidden`, empty → `download`, extension from content type when the URL has none), `unique_name_counts_up`, `is_page_cases`); run `cargo test -p browserdata` — FAIL; implement; PASS; commit `browserdata: history, bookmarks, suggestions, download names`.

### Task 2: History and bookmarks in the Browser

**Files:** Create `apps/browser/src/store.rs` (load / save `/home/.browser/*`, atomic write, 0700 dir); modify `tab.rs` (record a visit when a page shows), `main.rs` (star in the address bar, Ctrl+D, bookmarks bar under the toolbar when there are bookmarks, `about:history` (Ctrl+H) and `about:bookmarks` pages written by `pages.rs`, both with a remove link per entry handled as `about:history?remove=<url>` / `about:bookmarks?remove=<url>` and a "Clear history" link), `pages.rs`.

- [ ] Boot case `browser-history.test`: open two fixture pages, Ctrl+D on one (log `browser: bookmarked <url>`), restart the Browser (close the window, open it again), Ctrl+H shows both (log `browser: history 2 entries` when the page is written), the bookmarks bar shows the bookmark (`changed` under the toolbar), clicking it opens the page; `host` step reads `history.tsv` from the disk image (`debugfs`, as other cases do) and checks the URLs are there. RED, implement, GREEN both arches, commit `browser: history and bookmarks`.

### Task 3: Address-bar suggestions

**Files:** Create `apps/browser/src/suggest.rs` (drop-down under the address bar: up to 6 rows, title and URL, a star for bookmarks; Up / Down / Enter / Escape / click; `want_cursor(HAND)` over rows); modify `main.rs`.

- [ ] Boot case: after visiting `/next.html`, Ctrl+L, type `next`, Down, Enter → loads `/next.html` (log), RED then GREEN both arches; commit `browser: suggestions while typing an address`.

### Task 4: Downloads

**Files:** `net.rs` (`FetchOutcome::Download { url, name, data }` when `!is_page(...)`), `tab.rs` / `main.rs` (save into `/home/Downloads` with `unique_name`, status `Downloaded name` with "Open folder" link-action via `about:downloads`, log `browser: downloaded /home/Downloads/<name> (<n> bytes)`), fixture route `/file.zip` (`Content-Disposition: attachment; filename="report.zip"`) and `/evil` (`filename="../../etc/passwd"`).

- [ ] Boot case `browser-download.test`: both routes; `post:` checks `home-file /Downloads/report.zip` and that `/Downloads/passwd` exists while nothing is written outside; RED, GREEN both arches; commit `browser: downloads`.

### Task 5: Suite, docs, review

- [ ] `cargo test -p browserdata -p web`; `cargo gom suite --arch all`; README / ROADMAP / TESTING / Help; final review; push.
