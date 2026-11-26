//! `whoami`: the account this program runs as.
#![no_std]
#![no_main]

extern crate alloc;

use rt::user;

rt::entry!(main);

fn main() -> i32 {
    let uid = user::uid();
    match user::name_of(uid) {
        Ok(n) => rt::println!("{}", n),
        Err(_) => rt::println!("{}", uid),
    }
    0
}
