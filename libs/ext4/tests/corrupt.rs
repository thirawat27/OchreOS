//! Robustness: randomly damaged images must produce errors, never panics.

mod common;

use common::*;
use ext4::{Ext4Fs, MountOptions, Node};

fn walk(fs: &mut Ext4Fs<MemDev>, dir: Node, depth: u32, budget: &mut u32) {
    if depth > 8 || *budget == 0 {
        return;
    }
    let Ok(list) = fs.readdir(dir) else { return };
    for e in list {
        *budget = budget.saturating_sub(1);
        if *budget == 0 {
            return;
        }
        if e.meta.is_dir {
            walk(fs, e.node, depth + 1, budget);
        } else {
            let mut buf = vec![0u8; 64 * 1024];
            let _ = fs.read(e.node, 0, &mut buf);
            let _ = fs.write(e.node, 100, b"overwrite");
            let _ = fs.truncate(e.node, 10);
        }
    }
    let _ = fs.create(dir, "new-file", false).and_then(|n| fs.write(n, 0, &[7u8; 10000]));
    let _ = fs.create(dir, "new-dir", true);
    let _ = fs.remove(dir, "new-file");
}

#[test]
fn damaged_images_do_not_panic() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("corrupt");
    let st = t.path("st");
    std::fs::create_dir_all(st.join("a/b/c")).unwrap();
    let mut rng = Rng(5);
    for i in 0..60 {
        std::fs::write(st.join(format!("a/f{i}")), rng.bytes((i * 997) % 20000)).unwrap();
    }
    std::fs::write(st.join("a/b/c/big"), rng.bytes(300_000)).unwrap();
    for args in [vec!["-b", "1024"], vec!["-b", "1024", "-O", "^metadata_csum"], vec!["-O", "^metadata_csum"]] {
        let img = t.path("img");
        mkfs(&img, 16, &args, Some(&st));
        let rw = fuzz(&std::fs::read(&img).unwrap(), &mut rng);
        eprintln!("{args:?}: {rw} rounds mounted read-write");
        assert!(rw > 50);
    }
}

fn fuzz(pristine: &[u8], rng: &mut Rng) -> u32 {
    // Metadata lives in the first part of the image.
    let hot = 2 * MB;
    let mut rw = 0;
    for round in 0..400 {
        let mut v = pristine.to_vec();
        let flips = 1 + rng.below(40) as usize;
        for _ in 0..flips {
            let at = if rng.below(4) == 0 { rng.below(v.len() as u64) as usize } else { rng.below(hot as u64) as usize };
            v[at] = rng.next() as u8;
        }
        let dev = MemDev::from_vec(v);
        let opts = MountOptions { read_only: round % 3 == 0, ..Default::default() };
        let Ok(mut fs) = Ext4Fs::mount_with(dev, opts) else { continue };
        fs.set_clock(clock);
        if !fs.read_only() {
            rw += 1;
        }
        let root = fs.root();
        let mut budget = 400;
        walk(&mut fs, root, 0, &mut budget);
        let _ = fs.flush();
    }
    rw
}
