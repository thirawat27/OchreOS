# Phase 1: Mouse and Windows Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Ochre comfortable with the mouse: resize from every edge, pointer shapes, double/triple-click selection, right-click menus everywhere, title-bar menu, tooltips, horizontal wheel, middle-click.

**Architecture:** Pure geometry and cursor artwork live in host-tested crates (`libs/gfx/src/pointer.rs`, `libs/text`); the window server (`kernel/src/wm`) uses them for edge resizing and per-window pointer shapes set through one new system call; `libs/ui` gains click counts on events, a desired-pointer mechanism, a popup context menu and tooltips, so every app built on it inherits them.

**Tech Stack:** Rust 2024, `no_std` + `alloc` kernel and libs, `cargo gom` (build, QEMU suite).

**Spec:** `docs/superpowers/specs/2026-11-28-ux-mouse-browser-design.md` (Phase 1).

## Global Constraints

- Both x86_64 and AArch64; every existing host test and boot case keeps passing; no `BUG: sleeping lock`.
- ABI: new system calls / constants / event kinds only; `abi::Event` size and field meanings unchanged for existing kinds.
- Strings shown to users go through `ui::tr` and get Thai entries (`assets/strings` or wherever `tr` reads; follow the existing pattern).
- Windows keep a minimum size of 160 × 100 (today's `DragKind::Resize` floor).
- Work on branch `ccr-b7da26fa-71bf6q`; one commit per task; README/ROADMAP updated in the last task.
- Host tests: `cargo test -p gfx -p text -p abi -p gom`. Boot cases: `cargo gom suite --arch all --only <names>` (TCG in this container: slow, run targeted cases).

## Review Focus

1. Grabbing a window edge right next to another window: the topmost window under the pointer (including its outer band) wins; a click inside a window's client area is never stolen by a neighbour's band. → Task 3 test `topmost_band_wins`.
2. Resizing from the left/top edge below the minimum size: the opposite edge stays put (window must not slide). → Task 1 test `left_edge_clamps_without_moving_right`.
3. A popup context menu near the screen's right/bottom edge stays fully on screen. → Task 7 test step (boot case `context-menu` right-click at 1590,880).
4. Pointer shape after a window under the pointer closes or the app crashes: falls back to the arrow, no stale I-beam. → Task 4 (`destroy` resets) + boot case check.
5. Thai double-click: selects one dictionary word, not the whole Thai run (Thai has no spaces). → Task 6 test `thai_word_bounds`.

---

### Task 1: Pointer geometry and artwork (`libs/gfx/src/pointer.rs`)

**Files:**
- Create: `libs/gfx/src/pointer.rs`
- Modify: `libs/gfx/src/lib.rs` (add `pub mod pointer;`)
- Modify: `libs/abi/src/lib.rs` (add `pub mod cursor`)

**Interfaces:**
- Produces (abi): `pub mod cursor { pub const ARROW: u32 = 0; TEXT = 1; HAND = 2; MOVE = 3; RESIZE_EW = 4; RESIZE_NS = 5; RESIZE_NWSE = 6; RESIZE_NESW = 7; BUSY = 8; NOT_ALLOWED = 9; pub const COUNT: u32 = 10; }`
- Produces (gfx::pointer):
  - `pub struct Edge(pub u8)` with consts `LEFT = 1, RIGHT = 2, TOP = 4, BOTTOM = 8`, `fn is_empty(self) -> bool`, `fn shape(self) -> u32` (L/R → `RESIZE_EW`, T/B → `RESIZE_NS`, TL/BR → `RESIZE_NWSE`, TR/BL → `RESIZE_NESW`).
  - `pub const GRAB: i32 = 6;` (band outside the frame) `pub const CORNER: i32 = 16;` (corner zone length along each side)
  - `pub fn resize_edge(r: Rect, x: i32, y: i32) -> Edge` — empty unless `(x, y)` is in `r` grown by `GRAB` on every side and not more than `GRAB` inside `r`'s border on that side (i.e. the band is `GRAB` outside + 4 px inside); within `CORNER` of a corner both sides are set.
  - `pub fn resize_rect(start: Rect, e: Edge, dx: i32, dy: i32, min_w: i32, min_h: i32) -> Rect` — moves the dragged sides by dx/dy; clamps to the minimum by keeping the opposite side fixed.
  - `pub fn shape_art(shape: u32) -> (&'static [&'static str], (i32, i32))` — ASCII art (`'1'` outline, `'2'` fill, space transparent, ≤ 32×32) and hot spot; unknown ids give the arrow. Move today's `ARROW` art from `kernel/src/wm/draw.rs` here.

- [ ] **Step 1: Write failing tests** in `pointer.rs` `#[cfg(test)] mod tests`:

```rust
#[test] fn edges_and_corners() {
    let r = Rect::new(100, 100, 400, 300);
    assert_eq!(resize_edge(r, 97, 250).0, Edge::LEFT);
    assert_eq!(resize_edge(r, 502, 250).0, Edge::RIGHT);
    assert_eq!(resize_edge(r, 300, 96).0, Edge::TOP);
    assert_eq!(resize_edge(r, 300, 403).0, Edge::BOTTOM);
    assert_eq!(resize_edge(r, 98, 98).0, Edge::LEFT | Edge::TOP);
    assert_eq!(resize_edge(r, 503, 398).0, Edge::RIGHT | Edge::BOTTOM);
    assert!(resize_edge(r, 300, 250).is_empty());
    assert!(resize_edge(r, 80, 250).is_empty());
}
#[test] fn resize_each_side() {
    let s = Rect::new(100, 100, 400, 300);
    assert_eq!(resize_rect(s, Edge(Edge::RIGHT), 50, 0, 160, 100), Rect::new(100, 100, 450, 300));
    assert_eq!(resize_rect(s, Edge(Edge::LEFT), -30, 0, 160, 100), Rect::new(70, 100, 430, 300));
    assert_eq!(resize_rect(s, Edge(Edge::TOP | Edge::LEFT), 10, 20, 160, 100), Rect::new(110, 120, 390, 280));
}
#[test] fn left_edge_clamps_without_moving_right() {
    let s = Rect::new(100, 100, 400, 300);
    let r = resize_rect(s, Edge(Edge::LEFT), 1000, 0, 160, 100);
    assert_eq!((r.w, r.right()), (160, 500));
    let r = resize_rect(s, Edge(Edge::TOP), 0, 1000, 160, 100);
    assert_eq!((r.h, r.bottom()), (100, 400));
}
#[test] fn every_shape_has_art_and_hot_spot_inside() {
    for s in 0..abi::cursor::COUNT {
        let (art, (hx, hy)) = shape_art(s);
        assert!(!art.is_empty() && art.len() <= 32 && art.iter().all(|r| r.len() <= 32));
        assert!(hy >= 0 && (hy as usize) < art.len() && hx >= 0 && (hx as usize) < art[0].len().max(1));
    }
}
```

- [ ] **Step 2: Run** `cargo test -p gfx pointer` — expected: FAIL (module missing).
- [ ] **Step 3: Implement** the interfaces above; draw art for every shape (I-beam 9×18, hand 16×20, four double arrows 17×17, move cross 19×19, busy hourglass 13×20, not-allowed circle 17×17).
- [ ] **Step 4: Run** `cargo test -p gfx -p abi` — expected: PASS.
- [ ] **Step 5: Commit** `gfx: pointer shapes and edge-resize geometry`.

---

### Task 2: `WIN_SET_CURSOR` system call and per-window pointer shapes

**Files:**
- Modify: `libs/abi/src/lib.rs` (`sys::WIN_SET_CURSOR: usize = 65;`)
- Modify: `kernel/src/syscall.rs:123` (range `sys::WIN_CREATE..=sys::WIN_SET_CURSOR`)
- Modify: `kernel/src/wm/mod.rs` (Window field `cursor: u32`; `Wm` field `shape: u32`; syscall arm; `pointer_shape(&self, x, y) -> u32`; call from `move_cursor`, `mouse_down/up`, `destroy`)
- Modify: `kernel/src/wm/draw.rs` (`cursor(c, x, y, shape)` drawing `gfx::pointer::shape_art`; `cursor_image(shape)` for the hardware cursor; delete the local `ARROW`, keep the `/sys/icons/cursor-32.png` bitmap only for `ARROW`)
- Modify: `libs/rt/src/win.rs` (`pub fn set_cursor(id: u32, shape: u32)`)

**Interfaces:**
- Consumes: Task 1 (`abi::cursor`, `gfx::pointer::{shape_art, resize_edge, Edge}`).
- Produces: `rt::win::set_cursor(id: u32, shape: u32)`; kernel refuses ids ≥ `cursor::COUNT` with `EINVAL` and windows of other processes with the existing `get_owned_mut` error.

- [ ] **Step 1:** Add the syscall: `a[0]` window id, `a[1]` shape; store into `Window::cursor`; if the pointer is over that window's client area, recompute and damage the cursor rect.
- [ ] **Step 2:** `pointer_shape`: a resize drag → `edge.shape()`; a move drag → `ARROW` (as other systems do); else (added in Task 3) the resize band of the topmost window → its shape; else client area of `capture.or(window_at)` → that window's `cursor`; else `ARROW`.
- [ ] **Step 3:** `cursor_rect` covers 34×34 around the current shape's hot spot (shapes have different hot spots: use `shape_art(self.shape).1`). With `hw_cursor`, call `display.set_cursor(&draw::cursor_image(shape), hot)` when the shape changes.
- [ ] **Step 4:** `destroy(id)` and `process_exited` recompute the shape (Review Focus 4).
- [ ] **Step 5:** Build both arches: `cargo gom build --arch all` — expected: success, no warnings added.
- [ ] **Step 6: Commit** `wm: pointer shapes chosen per window (WIN_SET_CURSOR)`.

---

### Task 3: Resize windows from every edge and corner

**Files:**
- Modify: `kernel/src/wm/mod.rs` (`DragKind::Resize(Edge)`; `mouse_down`, `move_cursor` resize branch, `mouse_up`; `window_at_band(x, y) -> Option<(u32, Edge)>`)
- Create: `tests/cases/window-resize.test`

**Interfaces:**
- Consumes: Task 1 `resize_edge`, `resize_rect`; Task 2 `pointer_shape`.
- Produces: kernel log line `wm: resize start <edge bits>` on a resize grab (for boot cases).

- [ ] **Step 1:** `window_at_band`: walk windows top-down (`self.windows.iter().rev()`, skipping minimized); for each, if `(x, y)` is inside `w.rect` → return `None` unless `resize_edge` is non-empty (inner 4 px band) and the window is framed, resizable and not maximized; if inside the grown rect only (outer band) → return that window with its edge; continue otherwise. This makes the topmost window win (Review Focus 1). Add host coverage by extracting the walk into `gfx::pointer::band_owner(rects_top_down: &[(Rect, bool)], x, y) -> Option<(usize, Edge)>` with test `topmost_band_wins` (two overlapping rects, point in the upper one's client area next to the lower one's edge → `None`; point in the upper one's band → index 0).
- [ ] **Step 2:** `mouse_down` (left button) checks `window_at_band` before `window_at`: raise + focus the window, start `Drag { kind: Resize(edge), start: rect, ox: x, oy: y }`, log the line above. Remove the two 14 px / 10 px corner checks.
- [ ] **Step 3:** `move_cursor` resize: `let r = resize_rect(d.start, edge, x - d.ox, y - d.oy, 160, 100);` move the window to `r.x, r.y` when the left/top side moved, then `resize_client(r.w - 2*BORDER, r.h - TITLE_H - BORDER)`. A snapped or maximized window first restores its normal size (`toggle_maximize` / snap restore, as the move drag does).
- [ ] **Step 4:** Boot case `window-resize.test` (`arch: all`, `machine: usb-hid`): open Terminal (as `window-drag.test` does), `shot before`, drag its left edge 120 px left, `shot after-left`, `changed before after-left …` over the old left edge area, then drag the bottom-right corner, `changed`; markers `wm: resize start 1` and `wm: resize start 10`.
- [ ] **Step 5: Run** `cargo gom suite --arch x86_64 --only window-resize,window-drag` then `--arch aarch64` — expected: both PASS.
- [ ] **Step 6: Commit** `wm: resize windows from every edge and corner`.

---

### Task 4: Horizontal wheel, middle click, title-bar menu

**Files:**
- Modify: `libs/abi/src/lib.rs` (`ev::HWHEEL: u16 = 20;` `ev::TITLE_MENU` not needed)
- Modify: `kernel/src/input.rs` (`InputEvent::HWheel { d: i32 }`, `pub fn hwheel(d: i32)`)
- Modify: `kernel/src/drivers/virtio/input.rs` (`EV_REL` code 6 → `hwheel`)
- Modify: `kernel/src/drivers/usb/hid.rs` (usage `0x000C_0238` AC Pan parsed like the wheel field → `hwheel`)
- Modify: `kernel/src/wm/mod.rs` (`hwheel(d)` sends `ev::HWHEEL` like `wheel`; middle-click on a title bar → `lower(id)` (send to the bottom of its layer); middle-click a dock app → launch a new instance; right-click on a title bar → system menu)
- Modify: `gom/src/qmp.rs` (script steps `rclick [X Y]`, `mclick [X Y]`, `wheel N`, `hwheel N` using QMP `btn` `right` / `middle` / `wheel-up|down|left|right`)
- Create: `tests/cases/window-menu.test`

**Interfaces:**
- Produces: `ev::HWHEEL` (`code` = signed steps as `u32`, positive = right), consumed by Phase 2 (Browser).
- System menu: a server-owned popup window rendered like the message box (`render_msgbox` pattern): items Minimize, Maximize/Restore, Always on top (check mark), Close; Escape or a click elsewhere closes it. "Always on top" toggles `win::TOPMOST` and re-sorts layers.

- [ ] **Step 1:** Unit-test the new qmp script steps in `gom` (existing test pattern in `gom/src/qmp.rs` / `suite.rs`; at least: `rclick 10 20` parses, `wheel x` is reported as a bad step). Run `cargo test -p gom` — FAIL, then implement, PASS.
- [ ] **Step 2:** Implement input + wm parts above.
- [ ] **Step 3:** Boot case `window-menu.test` (`arch: all`): open Terminal, `rclick` its title, `shot menu`, `changed` around the click, click "Maximize" row, marker `wm: maximize` (add that log line in `toggle_maximize` if absent); `mclick` the title bar of a second window, marker `wm: lower`.
- [ ] **Step 4: Run** `cargo gom suite --arch all --only window-menu` — PASS.
- [ ] **Step 5: Commit** `wm: title-bar menu, middle click, horizontal wheel`.

---

### Task 5: Click counts and desired pointer in `libs/ui`

**Files:**
- Modify: `libs/ui/src/lib.rs` (`Window::track(&mut self, e: &mut Event)` writes the click count into `e.ch` for `MOUSE_DOWN`; `App::run` passes `&mut e`; `pub fn want_cursor(shape: u32)`; after each handler call `App::run` sends `rt::win::set_cursor` if the wanted shape changed; the wanted shape resets to `ARROW` before every `MOUSE_MOVE` is handled)
- Modify: `libs/ui/src/widgets.rs` (TextBox/TextArea `want_cursor(TEXT)` while hovered; ListView rows and links stay arrow)
- Modify: any app calling `track` directly (`grep -rn '\.track(' apps libs`)

**Interfaces:**
- Produces: `pub fn click_count(e: &Event) -> u32` (`e.ch.max(1)` for `MOUSE_DOWN`, else 0); `pub fn want_cursor(shape: u32)`.
- Keeps: `Window::click_count` and `is_double_click` (used by apps today).

- [ ] **Step 1:** Implement; keep the 400 ms / 5 px rule; a third click within the window of the second gives 3; a fourth wraps to 1.
- [ ] **Step 2:** `cargo gom build --arch all` — success.
- [ ] **Step 3: Commit** `ui: click counts on events; widgets ask for the I-beam`.

---

### Task 6: Word and line selection by double/triple click (Thai-aware)

**Files:**
- Modify: `libs/text/src/wordbreak.rs` (`pub fn word_bounds(text: &str, i: usize, dict: Option<&Dict>) -> (usize, usize)`)
- Modify: `libs/ui/src/widgets.rs` (`EditBuf::select_word_at(i)`, `EditBuf::select_line_at(i)`; TextBox: double → word, triple → all; TextArea: double → word, triple → line; Ctrl+Left/Right reuse `word_bounds` so Thai words are steps too)

**Interfaces:**
- Consumes: Task 5 `click_count`; `ui::dict()`.
- `word_bounds`: a run of letters/digits (Thai segmented by `breaks` with the dictionary), else a run of spaces, else the single punctuation character; at `i == len` the word before.

- [ ] **Step 1: Failing tests** in `libs/text` (`tests` module of `wordbreak.rs`):

```rust
#[test] fn latin_word_bounds() {
    assert_eq!(word_bounds("hello big world", 7, None), (6, 9));
    assert_eq!(word_bounds("hello  world", 6, None), (5, 7));
    assert_eq!(word_bounds("a,b", 1, None), (1, 2));
    assert_eq!(word_bounds("end", 3, None), (0, 3));
}
#[test] fn thai_word_bounds() {
    let d = Dict::new("สวัสดี\nครับ\n");
    let s = "สวัสดีครับ";
    let i = s.find("ครับ").unwrap();
    assert_eq!(word_bounds(s, i + 3, Some(&d)), (i, s.len()));
    assert_eq!(word_bounds(s, 0, Some(&d)), (0, i));
}
```

- [ ] **Step 2: Run** `cargo test -p text word_bounds` — FAIL; implement; PASS.
- [ ] **Step 3:** Wire into widgets; build both arches.
- [ ] **Step 4:** Extend `tests/cases/everyday-apps.test` or add `text-select.test`: Notepad with typed text, `dclick` on a word, Ctrl+C, paste into the Terminal line, marker of the pasted word appearing in the log (the Terminal echoes commands to the serial log only if it already does; otherwise use `shot` + `changed`).
- [ ] **Step 5: Commit** `ui: double-click selects a word (Thai by dictionary), triple-click a line`.

---

### Task 7: Popup context menus and keyboard hints

**Files:**
- Create: `libs/ui/src/popup.rs` (`pub fn popup_menu(e: &Event, items: &[&str]) -> Option<usize>`)
- Modify: `libs/ui/src/widgets.rs` (`Menu::draw` splits an item at `'\t'` and right-aligns the hint in `text_disabled` colour; width accounts for it; TextBox/TextArea right-click → `[Cut, Copy, Paste, -, Select all]` (Cut/Paste hidden when read-only or password; Copy hidden for password))
- Modify: `libs/ui/src/lib.rs` (`pub mod popup; pub use popup::popup_menu;`)
- Create: `tests/cases/context-menu.test`

**Interfaces:**
- `popup_menu(e, items)`: `e` is the right-click `MOUSE_DOWN` (`e.window`, `e.x`, `e.y` client coordinates). Finds the window's screen rect with `rt::win::windows()`, converts to screen coordinates (framed: `+BORDER`, `+TITLE_H`), creates a `BORDERLESS | POPUP | TOPMOST | NO_TASKBAR` window sized to the menu, clamped to the screen (flipped left/up if it would overflow — Review Focus 3), runs a nested loop like `dialog::message`; returns `Some(index)` on click or Enter, `None` on Escape / `CLOSE` (focus lost).

- [ ] **Step 1:** Implement `popup.rs` and the hint drawing.
- [ ] **Step 2:** Wire text widgets.
- [ ] **Step 3:** Boot case `context-menu.test` (`arch: all`, `machine: usb-hid`): open Notepad, type `hello`, `rclick` the text, `shot m1`, `changed` around the pointer; click "Select all", `rclick`, click "Copy"; open a second menu with the pointer at the far bottom-right corner (`move 1590 880` inside a maximized Notepad) and check by screenshot that the menu was drawn above-left of the pointer (`changed` over the area above-left; the area below-right is screen edge). Add log line `ui: popup menu at X,Y (N items)` in `popup_menu` and use it as a marker with the clamped coordinates.
- [ ] **Step 4: Run** `cargo gom suite --arch all --only context-menu` — PASS.
- [ ] **Step 5: Commit** `ui: right-click menus with shortcut hints; text fields get Cut/Copy/Paste`.

---

### Task 8: Tooltips

**Files:**
- Create: `libs/ui/src/tooltip.rs`
- Modify: `libs/ui/src/widgets.rs` (`Button::with_tooltip(self, s: &str) -> Button`; `Button::event` calls `tooltip::hover(win_id, rect, text)` on hover enter and `tooltip::leave()` on leave / mouse down)
- Modify: `libs/ui/src/lib.rs` (`App::run` forwards `TIMER` with code `tooltip::TIMER_ID` (`0x7fff_0001`) to `tooltip::fire()`; any `MOUSE_DOWN`, `KEY_DOWN`, `BLUR` hides it)

**Interfaces:**
- Show after 600 ms of hover at the pointer + (0, 24), clamped to the screen; window flags `BORDERLESS | TOPMOST | NO_TASKBAR | NO_FOCUS`; one tooltip per process; destroyed on hide.

- [ ] **Step 1:** Implement.
- [ ] **Step 2:** Add tooltips to icon-only buttons in `apps/browser`, `apps/files`, `apps/paint`, `apps/imageview`, `apps/notepad` toolbars (`grep -n 'with_icon' apps/*/src/*.rs`; only buttons with an empty label).
- [ ] **Step 3:** Boot case: extend `context-menu.test`: hover the Browser back button 1 s, `shot tip`, `changed` below it; marker `ui: tooltip "Back"` (log once per show).
- [ ] **Step 4: Commit** `ui: tooltips for icon buttons`.

---

### Task 9: Right-click menus in the apps

**Files:**
- Modify: `apps/terminal/src/main.rs` (Copy, Paste, Select all, Clear)
- Modify: `apps/browser/src/main.rs` (on a link: Open link, Copy link address; elsewhere: Back, Forward, Reload; Phase 2 replaces this with the full page menu)
- Modify: `apps/imageview/src/main.rs` (its existing actions only: zoom in/out/fit, rotate, open containing folder — whichever exist)
- Modify: `apps/notepad/src/main.rs` (TextArea gives Cut/Copy/Paste/Select all; add Undo/Redo at the top since Notepad has them)
- Modify: `apps/desktop/src/main.rs`, `apps/files/src/main.rs` (switch their in-window `Menu` context menus to `popup_menu` so they can extend past the window edge; same items)

- [ ] **Step 1:** Implement per app, using each app's existing action functions (no new features beyond menus).
- [ ] **Step 2:** `cargo gom build --arch all`; run `cargo gom suite --arch x86_64 --only everyday-apps,browser,context-menu,screenshot` — PASS.
- [ ] **Step 3: Commit** `apps: right-click menus in Terminal, Browser, Photos, Notepad; Files and desktop menus as popups`.

---

### Task 10: Whole-suite check and docs

**Files:**
- Modify: `README.md` (Keys line: right-click, middle-click, edge resize), `docs/ROADMAP.md` (a row for Phase 1 with tests listed), `docs/TESTING.md` (new cases and script steps `rclick`, `mclick`, `wheel`, `hwheel`)

- [ ] **Step 1: Run** `cargo test -p gfx -p text -p abi -p gom -p web -p js` — PASS.
- [ ] **Step 2: Run** `cargo gom suite --arch all` (long under TCG; run in the background) — expected: every case PASS; fix any regression at its root before continuing.
- [ ] **Step 3:** Update docs; commit `docs: mouse and window comfort (phase 1)`; push the branch.
