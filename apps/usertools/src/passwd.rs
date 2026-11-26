//! `passwd`: set or change your password (needed for `sudo`). An empty new
//! password removes it.
#![no_std]
#![no_main]

extern crate alloc;

mod common;

use rt::abi::err;
use rt::user;

rt::entry!(main);

fn main() -> i32 {
    let ask = |p: &str| common::read_password(p);
    let Some(old) = ask("Current password (empty if none is set): ") else {
        rt::println!("passwd: a terminal is needed");
        return 1;
    };
    let (Some(new), Some(again)) = (ask("New password: "), ask("New password again: ")) else { return 1 };
    if new != again {
        rt::println!("passwd: the two new passwords differ; nothing changed");
        return 1;
    }
    match user::change_password(&old, &new) {
        Ok(()) => {
            rt::println!("passwd: {}", if new.is_empty() { "password removed" } else { "password changed" });
            0
        }
        Err(e) if e == -err::EACCES => {
            rt::println!("passwd: the current password is wrong; nothing changed");
            1
        }
        Err(e) if e == -err::EPERM => {
            rt::println!("passwd: /home cannot keep passwords private (it needs an ext4 disk)");
            1
        }
        Err(e) => {
            rt::println!("passwd: {}", common::why(e));
            1
        }
    }
}
