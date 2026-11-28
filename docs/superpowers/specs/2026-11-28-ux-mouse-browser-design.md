# UX: mouse comfort, a Browser that works, closing the gap with other systems

Date: 2026-11-28. Status: approved by the owner (approach A, order agreed, Browser scope "serious").

## Intent and the why

The owner's complaint, in their words: day-to-day use is not as comfortable as
macOS / Windows / Linux, the system is **not flexible with the mouse** and feels
worse in real use, and the **Browser does not really work**: it must be rebuilt
into something usable like Chrome. The remaining gaps with other systems should
shrink too.

Success: someone used to another desktop can work with the mouse without
stumbling (resize from any edge, the pointer says what will happen, right-click
does something everywhere, double/triple click selects), and the Browser can be
used for ordinary sites: read, search, log in, fill forms, several tabs.

## Goals

### Phase 1 — mouse and windows (window server + `libs/ui`, every app benefits)

1. **Resize from every edge and corner** of a resizable window (today: a 14 px
   bottom-right corner only, `kernel/src/wm/mod.rs` `mouse_down`). An invisible
   grab band of ~6 px outside the frame plus the frame itself; corners larger.
   Minimum window size respected; snapped/maximized windows unsnap when resized.
2. **Pointer shapes**: arrow, resize (↔ ↕ ⤡ ⤢), text I-beam, hand (link), move,
   busy, not-allowed. The window server picks shapes over frames itself; a client
   sets the shape for its client area with a new `WIN_SET_CURSOR` call (shape id,
   not a bitmap). `libs/ui` widgets set it (TextBox/TextArea → I-beam, links and
   buttons optional hand). Shapes drawn as vector/bitmap like today's arrow, both
   themes, hot spots correct.
3. **Click count** in mouse events: the server counts double/triple clicks
   (same button, time and distance threshold shared with the title bar) and puts
   the count in `Event` (an existing spare field, no ABI size change). Widgets:
   double-click selects a word (Thai-aware via the dictionary word break),
   triple-click selects a line/paragraph.
4. **Horizontal scrolling and smoother wheel**: horizontal wheel / Shift+wheel
   delivered as its own axis; touchpad-style high-resolution deltas kept if the
   input device gives them.
5. **Right-click context menus in every app** through one helper in `libs/ui`
   (`ContextMenu` built on the existing `Menu`): text fields get Cut / Copy /
   Paste / Select all / Undo; apps add their own entries (Files, Notepad, Browser,
   Terminal, Photos, desktop). Keyboard shortcut text shown in menus.
6. **Title bar**: right-click on the title bar gives Minimize / Maximize /
   Always on top / Close; middle-click on the title bar sends a window to the back.
7. **Tooltips** for icon-only buttons in `libs/ui` (hover delay ~600 ms, a
   NO_FOCUS popup window), used by toolbars (Browser, Files, Paint, ...).
8. **Middle-click**: paste-free semantics only (Browser: open link in new tab;
   dock: open a new window of the app). No X11-style primary selection.

### Phase 2 — the Browser (approach A: our own engine, rebuilt where needed)

Network and data:
1. HTTP: `POST` (urlencoded and multipart for forms), `HEAD`, request headers
   (`Accept-Language`, `Referer`, `Content-Type`), cookies (RFC 6265: domain/path
   matching, `Secure`, `HttpOnly`, `SameSite=Lax` default, expiry, a size cap;
   kept per user under `/home/.ochre/browser/cookies`), keep-alive connection
   reuse per host for page sub-resources, `deflate` / `br` only if cheap.
2. Loading off the UI thread: fetches run on worker threads (`rt::thread`), the
   window stays responsive, a progress indicator and a **Stop** button; images
   and style sheets load in parallel and the page re-lays out as they arrive.

Engine (`libs/web`):
3. Layout: `float` / `clear`, `position: relative | absolute | fixed | sticky`
   with `z-index` stacking, `overflow` clipping + scrollable boxes, `min-/max-`
   sizes everywhere, the rest of flexbox (wrap, order, grow/shrink basis), a
   basic CSS grid (explicit tracks, `fr`, `repeat`, gaps, line placement),
   `box-sizing`, `calc()`, CSS variables, `@media` (width, prefers-color-scheme),
   `display: none` toggled by scripts, `visibility`, `opacity`, `border-radius`,
   `box-shadow` (simple), `transform: translate/scale` (paint-time only).
4. Forms: `input` (text, password, email, search, number, checkbox, radio,
   hidden, submit, button), `textarea`, `select`, `button`, `label`; focus,
   typing (reusing `ui::EditBuf`), Tab order, Enter submits, GET and POST
   submission with the form's encoding, autofocus.
5. Text: selection with the mouse across the page (drag, double, triple click),
   Copy, Select all, Find in page (Ctrl+F with highlights), page zoom
   (Ctrl +/-/0, Ctrl+wheel).

JavaScript (`libs/js`, `libs/web/src/script.rs`):
6. Keyboard, input, change, submit and focus events; form element properties
   (`value`, `checked`, `selectedIndex`, `form.submit()`); `fetch` and
   `XMLHttpRequest` (same-origin by default, CORS for simple requests),
   `document.cookie` (non-HttpOnly), `history.pushState`, `setInterval`
   robustness, `requestAnimationFrame` (driven by the window timer), generators
   and real `async`/`await` suspension (needed by most modern bundles).

Browser app (`apps/browser`, split into modules):
7. Tabs (new, close, switch, reorder by drag, middle-click a link → new tab,
   Ctrl+T / Ctrl+W / Ctrl+Tab), address bar with suggestions from history and
   bookmarks, bookmarks (star, bar, manager page), history page, downloads
   (non-HTML responses saved to `/home/Downloads` with a progress row), page
   context menu (Back, Reload, Copy, Open link in new tab, Copy link, Save image),
   error pages kept, the certificate UI kept.

### Phase 3 — closing other gaps

1. Notification centre: a `NOTIFY` call (title, body, app icon, optional action),
   toasts in a corner, a history panel from the tray, Do Not Disturb.
   Screenshot, downloads, alarms, App Store updates and crash reports use it.
2. Accessibility: text size (scale factor for `libs/ui` fonts and metrics) and a
   high-contrast theme, in Settings.
3. Lock screen with the user's password (Win+L, after idle, at boot if a password
   is set), reusing `ELEVATE`-style checks.
4. Drag and drop of files: Files ↔ desktop ↔ apps that open files (Notepad,
   Photos, Browser), via a server-mediated drag carrying paths.

## Non-goals

- Chrome-level web compatibility (heavy web apps like YouTube or Google Docs).
  The target is ordinary sites: articles, search, forums, simple shops, logins.
- Porting Servo/Blitz/Chromium or any C++ engine (approach B rejected: needs a
  C++ runtime, GPU stack and thread model this system does not have).
- A remote-rendering browser (sends users' pages through someone else's server).
- Video/audio in pages, WebGL, WebAssembly, web fonts beyond a later small step,
  extensions, sync, multiple user profiles.
- New input hardware drivers (touchscreens, precision touchpads beyond what the
  existing drivers report).

## Anti-goals (would make it a failure even if it "works")

- The UI freezing while a page loads, or a page being able to hang, crash or
  exhaust memory of the Browser: the existing limits on input size, nesting,
  steps and objects stay and cover every new feature (`browser-hostile`,
  `libs/web/tests/hostile.rs` extended).
- Weakening security: cookies leaking across sites, `HttpOnly` readable from
  scripts, cross-origin `fetch` reading responses without CORS, forms posting
  passwords over plain HTTP without the "not secure" warning, certificate checks
  relaxed.
- Breaking the existing suite: every current host test and boot case keeps
  passing on **both** architectures; no new `BUG: sleeping lock`.
- ABI breakage for existing programs: new calls and fields only, `Event` size
  unchanged.
- Thai regressions: word break, mark placement, Kedmanee input in every new
  text field.

## Constraints

- Everything written by us from the standards (the project's rule: HTML, CSS,
  ECMAScript, RFCs), `no_std`+`alloc` where the libraries are today.
- Both x86_64 and AArch64; tested in QEMU (`cargo gom suite`). This container
  has QEMU without KVM, so boot cases run under TCG (slow): host tests carry
  most of the checking, boot cases cover the integration.
- Existing commit and test style: each feature lands with host tests and, where
  it touches the running system, a `tests/cases/*.test` boot case; ROADMAP and
  README updated.
- Work is pushed to branch `ccr-b7da26fa-71bf6q` in reviewable steps (one
  commit per feature group), not one giant commit.

## Approaches considered

| | Approach | Trade-off | Decision |
|---|---|---|---|
| A | Rebuild on our own engine (`libs/web`, `libs/js`, `apps/browser`) | Feasible on this OS, consistent with the project; ordinary sites work, heavy web apps do not | **Chosen** (owner agreed) |
| B | Port Servo / Blitz | Closer to Chrome, but needs C++ (SpiderMonkey), GPU (WebRender) and a large crate tree; very likely not to finish | Rejected |
| C | Remote rendering | Fast to "look" like Chrome; sends users' browsing elsewhere, needs a server | Rejected |

Order agreed: Phase 1 (mouse/windows) → Phase 2 (Browser) → Phase 3 (gaps).

## Decided by the owner

- Approach A for the Browser.
- Mouse and window comfort first, then the Browser, then the other gaps.

## Browser scope: serious

The owner asked for the Browser to be done seriously. So Phase 2 includes
rebuilding the JavaScript evaluator into one that can suspend (generators,
`async`/`await` waiting on pending promises, microtask queue per the
specification), because modern sites and their bundles depend on it. The
existing limits (steps, depth, objects, string and array sizes) must hold in the
new evaluator. Even so, heavy web apps are not promised (see Non-goals); the
measure is ordinary and moderately modern sites.

## Calls made by the designer (owner may correct)

- **Delivery**: all on branch `ccr-b7da26fa-71bf6q`, pushed after each phase;
  the owner reviews at the end of every phase before the next starts. No merge to
  `main` unless the owner asks.
- **Lock screen** (Phase 3) is a lock over the running `user` session, not a
  multi-account login: the window server grabs input and hides every window's
  content until the password checks out. A real login is a later project.
- **Notification action** launches an app with an argument (a path or URL), so it
  works after the posting app has exited; the server keeps no link to the poster.
- **Browser data** (cookies, history, bookmarks) lives in `/home/.browser`,
  owned by the desktop user, mode 0700; downloads go to `/home/Downloads`.
- **Real sites**: this container's network cannot reach public sites, so tests
  use pages saved as fixtures and served by the existing fixture server; real-site
  checks need the owner to allow those hosts or to test on their machine.

## Left to the builder

- Exact pixel sizes of grab bands, pointer artwork, menu wording (English + Thai
  strings through `tr`).
- How `WIN_SET_CURSOR` and the click count are encoded (within ABI rules above).
- Internal module split of `apps/browser` and `libs/web`; which CSS features land
  first inside Phase 2 (driven by which real pages break most).
- Cookie store format; download folder UI details.
- Which boot cases to add vs extend (e.g. `window-drag.test` for edge resize,
  `browser-forms.test` with the fixture server for POST and cookies).
