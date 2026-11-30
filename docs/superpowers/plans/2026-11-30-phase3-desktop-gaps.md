# Phase 3: Closing Desktop Gaps — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The things people expect from a desktop that Ochre lacks: a notification centre, accessibility (larger text, high contrast), a lock screen, and dragging files between apps.

**Architecture:** Notifications and the lock screen live in the window server (it owns the screen and input); apps post notifications through one new system call and read the list back for the tray panel. Accessibility settings are config keys the window server and `libs/ui` read: `libs/ui` scales its fonts and metrics by a factor and swaps to a high-contrast theme. Drag and drop is mediated by the window server: an app starts a drag with paths, the server draws it under the pointer and hands the target a drop.

**Spec:** `docs/superpowers/specs/2026-11-28-ux-mouse-browser-design.md`, Phase 3 (and "Calls made by the designer": lock over the running session; notification actions launch an app with an argument).

## Global Constraints

- New system calls / config keys / event kinds only; `abi::Event` unchanged in size.
- Both arches; every existing case stays green; `idle.test` stays green (no timers while nothing changes).
- Notifications: at most 50 kept, title ≤ 100 chars, body ≤ 500, action ≤ 256 bytes; a process may post at most 10 per minute (more are dropped and logged).
- Lock screen: the password check is the kernel's existing `users` check with its delay after a wrong password; while locked no window gets input and no window content is drawn.
- Text scale: 100, 125, 150 % only (other values refused by the kernel); high contrast: on/off.
- Strings through `tr` with Thai; one commit per task; docs at the end.

## Review Focus

1. A notification flood from one app (1000 posts): the screen stays usable, at most 10 per minute shown. → Task 1 boot step with `selftest notify-flood`.
2. Locking while a popup menu or the Alt+Tab switcher is open: they close; nothing shows through the lock. → Task 3 boot step.
3. A wrong password typed 5 times: still locked, each try delayed, no crash; the right one unlocks. → Task 3 boot step.
4. Text scale 150 % with long Thai labels: Settings and Files stay usable (text not cut mid-glyph, rows taller). → Task 2 screenshot steps.
5. Dropping files onto a window that does not accept drops: nothing happens, the drag ends cleanly. → Task 4 boot step.

---

### Task 1: Notification centre

**Files:** `libs/abi` (`sys::NOTIFY = 66` `(title, title_len, body, body_len, action, action_len)`, `sys::NOTIFY_LIST = 67` `(*mut NotifyInfo, max) -> n`, `sys::NOTIFY_CLEAR = 68`, `config::DND = 12`, `ev::NOTIFICATIONS_CHANGED`), `kernel/src/wm/notify.rs` (list, rate limit, toast drawing: top-right, glass, 5 s, stacked up to 3, click → spawn the action `app arg` as the posting user; Do Not Disturb keeps them in the list without toasts), `kernel/src/wm/mod.rs` (hooks), `libs/rt/src/win.rs` (`notify`, `notifications`, `clear_notifications`), `apps/desktop/src/panels.rs` (a Notifications section at the top of Quick Settings with Clear all and a Do Not Disturb toggle), `apps/shot` (posts instead of its own toast window), `apps/browser` (downloads post "Downloaded <name>" with action `files /home/Downloads`), `apps/clock` (alarm), `kernel` crash reports (post through the same path).
- [ ] Boot case `notifications.test`: screenshot posts a notification (log `wm: notify "Screenshot"`), a toast is visible (`changed` top-right), clicking it opens Photos (`wait apps/imageview`); Quick Settings lists it; `selftest notify-flood` → log `wm: notify rate limited`; DND on → a post shows no toast (`changed` fails → use log `wm: notify (quiet)`).

### Task 2: Accessibility: text size and high contrast

**Files:** `libs/abi` (`config::TEXT_SCALE = 13` (100/125/150), `config::HIGH_CONTRAST = 14`), kernel config validation, `libs/gfx` (`Theme::high_contrast(dark)`), `libs/ui` (`ui::scale()`, `ui::font_size()`, `ui::px(v)` scaling helper; widgets' fixed heights / paddings through `px`; `FONT_SIZE` kept as the base), window server title bars and dock labels scaled, Settings → Accessibility page (Text size: 100 / 125 / 150 %, High contrast toggle).
- [ ] Host tests for `Theme::high_contrast` contrast ratios (≥ 7:1 text on background). Boot case `accessibility.test`: set 150 % and high contrast through Settings, screenshots of Settings and Files (`changed` vs before), self-test `ui: scale 150` log; reset to 100 % at the end (the suite's home image is shared).

### Task 3: Lock screen

**Files:** `kernel/src/wm/lock.rs` (state, drawing: blurred wallpaper, clock, user name, password field with masked dots, message after a wrong password), `kernel/src/wm/mod.rs` (Win+L, idle lock after `config::LOCK_AFTER` minutes (0 = never, default 0), input routed only to the lock while locked, popups and the switcher closed, windows not composited), `kernel/src/users.rs` (check a password for the desktop user without elevating), Settings → Accounts gains "Lock after" (never, 5, 15, 30 min).
- [ ] Boot case `lock-screen.test`: set a password (`passwd` in the Terminal as other cases do), Win+L (log `wm: locked`), screenshot shows no window content, typing into a window does nothing, 5 wrong passwords (log `wm: unlock refused` ×5), the right one (log `wm: unlocked`); then remove the password again.

### Task 4: Drag and drop of files

**Files:** `libs/abi` (`sys::DRAG_START = 69` `(paths joined by '\n', len)`, `sys::DROP_GET = 70` `(drop id, *mut u8, len)`, `ev::DROP` with `code` = drop id, x/y = client position; `win::ACCEPTS_DROPS` flag), `kernel/src/wm/dnd.rs` (drag state, a small label "n files" following the pointer, drop to the window under the pointer if it accepts drops, else cancelled), `libs/ui` (`ui::start_drag(paths)`, `ui::drop_paths(e) -> Vec<String>`), `apps/files` (drag selected items out; drop into a folder copies, Shift moves), `apps/desktop` (drop on the desktop copies to /home), `apps/notepad`, `apps/imageview`, `apps/browser` (drop opens the file).
- [ ] Boot case `drag-drop.test`: drag a file from Files onto Notepad (log `notepad: opened /home/Documents/...`), onto a window without drops (log `wm: drop cancelled`), and onto another Files folder (copy appears; `post: home-file`).

### Task 5: Suite, docs, review

- [ ] `cargo gom suite --arch all`; README / ROADMAP / TESTING / Help (English and Thai); final review; push.
