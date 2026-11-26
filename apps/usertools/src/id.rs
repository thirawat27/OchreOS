//! `id`: user and group ids with the account name.
#![no_std]
#![no_main]

extern crate alloc;

use rt::user;

rt::entry!(main);

fn main() -> i32 {
    let (uid, gid) = (user::uid(), user::gid());
    let name = user::name_of(uid).map(|n| alloc::format!("({})", n)).unwrap_or_default();
    rt::println!("uid={}{} gid={}", uid, name, gid);
    0
}
