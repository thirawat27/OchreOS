//! `chown USER[:GROUP] FILE...`: give files to another owner (root only, so
//! usually `sudo chown ...`). Users and groups are numbers or account names.
#![no_std]
#![no_main]

extern crate alloc;

mod common;

use rt::user;

rt::entry!(main);

fn main() -> i32 {
    let args = rt::args();
    if args.len() < 2 {
        rt::println!("usage: chown <user>[:<group>] <file>...");
        return 2;
    }
    let (u, g) = match args[0].split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (args[0].as_str(), None),
    };
    let uid = if u.is_empty() { Some(user::KEEP) } else { common::parse_user(u) };
    let gid = match g {
        None | Some("") => Some(user::KEEP),
        Some(g) => g.parse::<u32>().ok().or_else(|| common::parse_user(g)),
    };
    let (Some(uid), Some(gid)) = (uid, gid) else {
        rt::println!("chown: unknown user or group: {}", args[0]);
        return 1;
    };
    let mut code = 0;
    for f in &args[1..] {
        if let Err(e) = user::chown(&common::absolute(f), uid, gid) {
            rt::println!("chown: {}: {}", f, common::why(e));
            code = 1;
        }
    }
    code
}
