//! Notifications (`NOTIFY`, `NOTIFY_LIST`, `NOTIFY_CLEAR`): what is refused,
//! the list, and the rate limit of 10 posts a minute. Run as
//! `selftest notes` (it posts toasts, so not in the boot self-test).
use crate::check_all;
use alloc::string::String;
use rt::abi::err;
use rt::win;

/// `selftest post [quiet]`: one notification whose toast opens the
/// Calculator; `quiet` posts it with Do Not Disturb on (and turns it off again).
pub fn post(quiet: bool) -> i32 {
    if quiet {
        let _ = rt::config_set(rt::abi::config::DND, 1);
    }
    let r = win::notify("Hello from the self-test", "Click to open the Calculator", "calc");
    if quiet {
        let _ = rt::config_set(rt::abi::config::DND, 0);
    }
    if r.is_ok() { 0 } else { 1 }
}

pub fn run() -> i32 {
    win::clear_notifications(0);
    let long_title: String = core::iter::repeat_n('t', 101).collect();
    let long_body: String = core::iter::repeat_n('b', 501).collect();
    let id = win::notify("Self-test", "first line\nsecond line", "");
    let listed = win::notifications();
    let ok_id = id.is_ok_and(|i| i > 0);
    let in_list = listed.first().is_some_and(|n| Ok(n.id) == id && n.title == "Self-test" && n.body == "first line\nsecond line" && n.app == "selftest");
    // Nine more fit in this minute; the eleventh post is refused.
    let mut more = 0;
    let mut limited = false;
    for i in 0..12 {
        match win::notify(&alloc::format!("Flood {i}"), "", "") {
            Ok(_) => more += 1,
            Err(e) if e == -err::EAGAIN => limited = true,
            Err(_) => {}
        }
    }
    let count_after_flood = win::notifications().len();
    if let Ok(i) = id {
        win::clear_notifications(i);
    }
    let removed = !win::notifications().iter().any(|n| Ok(n.id) == id);
    win::clear_notifications(0);
    let checks = [
        win::notify("", "body", "") == Err(-err::EINVAL),
        win::notify(&long_title, "", "") == Err(-err::EINVAL),
        win::notify("t", &long_body, "") == Err(-err::EINVAL),
        ok_id,
        in_list,
        more == 9 && limited,
        count_after_flood == 10,
        removed,
        win::notifications().is_empty(),
    ];
    let ok = check_all("notes", &checks);
    rt::log(&alloc::format!("selftest: notes: {}", if ok { "PASS" } else { "FAIL" }));
    if ok { 0 } else { 1 }
}
