//! Tooltips: a short label shown under the pointer after it has rested on
//! a control (an icon-only button) for a moment. One per program; any
//! click, key or leaving the control hides it.

use alloc::string::String;
use core::cell::UnsafeCell;

use crate::{Global, Window, color, measure};

/// Timer id the tooltip delay uses (`ev::TIMER` with this `code`).
pub const TIMER_ID: u32 = 0x7fff_0001;
/// How long the pointer rests before the tooltip shows.
pub const DELAY_MS: u64 = 600;

struct State {
    /// Text waiting for the delay to pass.
    pending: Option<String>,
    /// The tooltip on screen and its text.
    shown: Option<(String, Window)>,
}

static STATE: Global<State> = Global(UnsafeCell::new(None));

fn state() -> &'static mut State {
    unsafe { (*STATE.0.get()).get_or_insert_with(|| State { pending: None, shown: None }) }
}

/// The pointer came to rest on a control with this tooltip.
pub fn hover(text: &str) {
    hide();
    state().pending = Some(String::from(text));
    rt::win::timer_set(TIMER_ID, DELAY_MS);
}

/// The pointer left the control whose tooltip is `text`: hide it if it is
/// still that control's (moving straight onto a neighbour may already have
/// armed the neighbour's, which must stay).
pub fn leave(text: &str) {
    let st = state();
    let mine = st.pending.as_deref() == Some(text) || st.shown.as_ref().is_some_and(|(t, _)| t == text);
    if mine {
        hide();
    }
}

/// The user clicked or typed: no tooltip.
pub fn hide() {
    let st = state();
    if st.pending.take().is_some() {
        rt::win::timer_set(TIMER_ID, 0);
    }
    st.shown = None;
}

/// The delay passed: show the pending text below the pointer.
pub fn fire() {
    rt::win::timer_set(TIMER_ID, 0);
    let st = state();
    let Some(text) = st.pending.take() else { return };
    let (w, h) = (measure(&text) + 20, crate::line_height() + 10);
    let s = rt::win::screen_info();
    let (x, y) = gfx::pointer::tooltip_place(s.cursor_x, s.cursor_y, w, h, s.width as i32, s.height as i32);
    // Not glass: a plain borderless window is blended, so the pill keeps
    // its own round ends without the glass backdrop around them.
    let flags = abi::win::BORDERLESS | abi::win::TOPMOST | abi::win::NO_TASKBAR | abi::win::NO_FOCUS;
    let mut win = Window::with_flags("tooltip", x, y, w, h, flags);
    {
        let dark = win.theme.dark;
        let mut c = win.canvas();
        c.clear(0);
        let bg = if dark { color::hex(0xe8e4de) } else { color::hex(0x2b2a28) };
        let fg = if dark { color::hex(0x1c1b1a) } else { color::WHITE };
        c.round_rect(abi::Rect::new(0, 0, w, h), h / 2, bg);
        crate::text(&mut c, 10, 5, &text, fg);
    }
    win.present_all();
    rt::log(&alloc::format!("ui: tooltip \"{}\"", text));
    st.shown = Some((text, win));
}
