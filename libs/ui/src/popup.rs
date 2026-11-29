//! Right-click menus: a small window of its own at the pointer, so a menu
//! can reach past the edges of the window it belongs to.

use crate::{App, Event, Menu, Window, ev};

/// Show a menu of `items` at the pointer for the click `_click` (kept for
/// menus opened from the keyboard later) and wait for a choice.
/// `"-"` is a separator; `"Label\tCtrl+X"` shows a shortcut hint.
/// Returns the index chosen, or `None` when the menu was dismissed
/// (Escape, a click elsewhere, focus lost).
pub fn popup_menu(_click: &Event, items: &[&str]) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let mut menu = Menu::new(items);
    let (w, h) = menu.open_alone();
    let s = rt::win::screen_info();
    let (x, y) = gfx::pointer::menu_place(s.cursor_x, s.cursor_y, w, h, s.width as i32, s.height as i32);
    rt::log(&alloc::format!("ui: popup menu at {},{} ({} items)", x, y, items.len()));
    let flags = abi::win::BORDERLESS | abi::win::POPUP | abi::win::TOPMOST | abi::win::NO_TASKBAR | abi::win::GLASS;
    let mut win = Window::with_flags("menu", x, y, w, h, flags);
    let mut choice = None;
    App::run_modal(&mut win, |win, ev| {
        let (_, picked) = menu.event(ev);
        if picked.is_some() || (!menu.open && ev.kind != ev::NONE) {
            choice = picked;
            return false;
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(0);
        menu.draw(&mut c, &t);
        win.invalidate_all();
        true
    });
    choice
}
