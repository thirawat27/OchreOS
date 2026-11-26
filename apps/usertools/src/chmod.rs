//! `chmod MODE FILE...`: change permission bits. MODE is octal (`755`,
//! `1777`) or symbolic (`u+x`, `go-w`, `a=r`, `+x`, `o+t`; several joined
//! with commas).
#![no_std]
#![no_main]

extern crate alloc;

mod common;

use rt::user;

rt::entry!(main);

/// The new mode from `spec` and the current one (`None`: not a valid mode).
fn apply(spec: &str, cur: u16, dir: bool) -> Option<u16> {
    if !spec.is_empty() && spec.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
        return u16::from_str_radix(spec, 8).ok().filter(|m| *m <= 0o7777);
    }
    let mut mode = cur;
    for part in spec.split(',') {
        let op_at = part.find(['+', '-', '='])?;
        let (who, rest) = part.split_at(op_at);
        let (op, perms) = (rest.as_bytes()[0], &rest[1..]);
        let mut mask = 0u16;
        for c in if who.is_empty() { "a" } else { who }.chars() {
            mask |= match c {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                'a' => 0o777,
                _ => return None,
            };
        }
        let mut bits = 0u16;
        let mut sticky = false;
        for c in perms.chars() {
            match c {
                'r' => bits |= 0o444,
                'w' => bits |= 0o222,
                'x' => bits |= 0o111,
                // Execute only for directories or files someone may already execute.
                'X' if dir || cur & 0o111 != 0 => bits |= 0o111,
                'X' => {}
                't' => sticky = true,
                _ => return None,
            }
        }
        let b = bits & mask;
        mode = match op {
            b'+' => mode | b,
            b'-' => mode & !b,
            _ => (mode & !mask) | b,
        };
        if sticky {
            mode = if op == b'-' { mode & !0o1000 } else { mode | 0o1000 };
        }
    }
    Some(mode)
}

fn main() -> i32 {
    let args = rt::args();
    if args.len() < 2 {
        rt::println!("usage: chmod <mode> <file>...   (mode: 755, u+x, go-w, a=r, o+t)");
        return 2;
    }
    let mut code = 0;
    for f in &args[1..] {
        let p = common::absolute(f);
        let st = match rt::fs::stat(&p) {
            Ok(s) => s,
            Err(e) => {
                rt::println!("chmod: {}: {}", f, common::why(e));
                code = 1;
                continue;
            }
        };
        let Some(m) = apply(&args[0], st.mode, st.is_dir != 0) else {
            rt::println!("chmod: invalid mode: {}", args[0]);
            return 2;
        };
        if let Err(e) = user::chmod(&p, m) {
            rt::println!("chmod: {}: {}", f, common::why(e));
            code = 1;
        }
    }
    code
}
