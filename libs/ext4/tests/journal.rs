//! Journal tests: replaying logs written by debugfs (revoke records, csum
//! v3, escaped blocks) and by this crate (a crash right after the commit
//! block), cross-checked against e2fsck's own recovery.

mod common;

use std::path::Path;
use std::process::Command;

use common::*;
use ext4::Ext4Fs;

fn features(img: &Path) -> String {
    let out = Command::new("dumpe2fs").arg("-h").arg(img).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn needs_recovery(img: &Path) -> bool {
    features(img).lines().any(|l| l.starts_with("Filesystem features:") && l.contains("needs_recovery"))
}

/// Let e2fsck replay the journal (exit code 0 or 1 = fixed).
fn e2fsck_replay(img: &Path) {
    let out = Command::new("e2fsck").args(["-fy"]).arg(img).output().unwrap();
    assert!(out.status.code().unwrap_or(8) <= 1, "e2fsck -fy: {}", String::from_utf8_lossy(&out.stdout));
}

fn block_of(img: &Path, path: &str) -> u64 {
    String::from_utf8_lossy(&debugfs(img, &format!("bmap {path} 0"))).trim().parse().unwrap()
}

#[test]
fn replays_debugfs_journal_with_revokes_and_csum_v3() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("jreplay");
    let st = t.path("st");
    std::fs::create_dir_all(&st).unwrap();
    for (f, c) in [("a.txt", b'a'), ("b.txt", b'b'), ("c.txt", b'c')] {
        std::fs::write(st.join(f), vec![c; 4096]).unwrap();
    }
    let img = t.path("img");
    mkfs(&img, 64, &[], Some(&st));
    let (a, b, c) = (block_of(&img, "a.txt"), block_of(&img, "b.txt"), block_of(&img, "c.txt"));
    std::fs::write(t.path("Z"), vec![b'Z'; 8192]).unwrap();
    // A block that starts with the jbd2 magic must be escaped in the log.
    let mut x = vec![b'X'; 4096];
    x[..4].copy_from_slice(&0xC03B_3998u32.to_be_bytes());
    std::fs::write(t.path("X"), &x).unwrap();
    std::fs::write(t.path("Y"), vec![b'Y'; 4096]).unwrap();
    // T1 writes a and b, T2 revokes b, T3 writes c (escaped).
    let cmds = format!(
        "jo -c\njw -b {a},{b} {z}\njw -r {b}\njw -b {c} {x}\njc\n",
        z = t.path("Z").display(),
        x = t.path("X").display()
    );
    std::fs::write(t.path("cmds"), cmds).unwrap();
    let out = Command::new("debugfs").arg("-w").arg("-f").arg(t.path("cmds")).arg(&img).output().unwrap();
    assert!(out.status.success());
    assert!(needs_recovery(&img), "debugfs did not leave a dirty journal");
    assert!(features(&img).contains("journal_checksum_v3"));

    // Reference: e2fsck's recovery on a copy.
    let reference = t.path("ref");
    std::fs::copy(&img, &reference).unwrap();
    e2fsck_replay(&reference);

    let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
    fs.set_clock(clock);
    let st = fs.replay_stats();
    assert_eq!(st.transactions, 3, "{st:?}");
    assert_eq!(st.blocks_revoked, 1, "{st:?}");
    assert_eq!(st.blocks_replayed, 2, "{st:?}");
    let root = fs.root();
    let mut buf = vec![0u8; 4096];
    let fa = fs.lookup(root, "a.txt").unwrap();
    fs.read(fa, 0, &mut buf).unwrap();
    assert_eq!(buf, vec![b'Z'; 4096]);
    let fb = fs.lookup(root, "b.txt").unwrap();
    fs.read(fb, 0, &mut buf).unwrap();
    assert_eq!(buf, vec![b'b'; 4096], "revoked block was replayed");
    let fc = fs.lookup(root, "c.txt").unwrap();
    fs.read(fc, 0, &mut buf).unwrap();
    assert_eq!(buf, x, "escaped block not restored");
    fs.into_inner().save(&img);
    assert!(!needs_recovery(&img));
    fsck_clean(&img);
    for p in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(debugfs_cat(&img, p), debugfs_cat(&reference, p), "{p} differs from e2fsck's recovery");
    }
}

#[test]
fn crash_after_commit_is_recovered_by_e2fsck_and_by_us() {
    if !have_e2fsprogs() {
        return;
    }
    for (name, args) in [("default", vec![]), ("no-csum-1k", vec!["-O", "^metadata_csum", "-b", "1024"])] {
        let t = TempDir::new(&format!("jcrash-{name}"));
        let img = t.path("img");
        mkfs(&img, 64, &args, None);
        // First a clean session.
        let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
        fs.set_clock(clock);
        let root = fs.root();
        let d = fs.create(root, "dir", true).unwrap();
        let f = fs.create(d, "kept.txt", false).unwrap();
        fs.write(f, 0, b"committed and checkpointed").unwrap();
        fs.flush().unwrap();
        // Then changes that only reach the journal.
        let g = fs.create(d, "journaled.txt", false).unwrap();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        fs.write(g, 0, &data).unwrap();
        for i in 0..300 {
            fs.create(d, &format!("n{i}"), false).unwrap();
        }
        fs.remove(d, "kept.txt").unwrap();
        fs.set_crash_after_commit(true);
        fs.flush().unwrap();
        fs.abandon().save(&img);
        assert!(needs_recovery(&img), "{name}: no recovery flag after a crash");

        let reference = t.path("ref");
        std::fs::copy(&img, &reference).unwrap();
        e2fsck_replay(&reference);
        fsck_clean(&reference);
        assert_eq!(debugfs_cat(&reference, "dir/journaled.txt"), data, "{name}");

        let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
        fs.set_clock(clock);
        assert!(fs.replay_stats().transactions >= 1);
        let d = fs.lookup_path("dir").unwrap();
        assert_eq!(fs.readdir(d).unwrap().len(), 301);
        assert!(fs.lookup(d, "kept.txt").is_err());
        fs.into_inner().save(&img);
        fsck_clean(&img);
        assert_eq!(debugfs_cat(&img, "dir/journaled.txt"), data, "{name}");
    }
}

#[test]
fn clean_after_every_flush() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("jclean");
    let img = t.path("img");
    mkfs(&img, 32, &[], None);
    let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
    fs.set_clock(clock);
    let root = fs.root();
    for round in 0..5 {
        let f = fs.create(root, &format!("r{round}"), false).unwrap();
        fs.write(f, 0, &vec![round as u8; 70_000]).unwrap();
        fs.flush().unwrap();
        // Snapshot without unmounting: must already be clean.
        let snap = t.path("snap");
        fs.device().save(&snap);
        assert!(!needs_recovery(&snap));
        fsck_clean(&snap);
    }
}
