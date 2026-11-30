use browserdata::*;

#[test]
fn round_trip_escapes() {
    let mut h = History::default();
    h.record("http://a/", "Tab\there\nnew line \\ back", 10);
    let back = History::parse(&h.serialize());
    assert_eq!(back.entries.len(), 1);
    assert_eq!(back.entries[0].title, "Tab\there\nnew line \\ back");
    assert_eq!(back.entries[0].url, "http://a/");
    assert_eq!((back.entries[0].visits, back.entries[0].last), (1, 10));
    let mut b = Bookmarks::default();
    b.toggle("http://b/", "B\tb", 5);
    assert_eq!(Bookmarks::parse(&b.serialize()).items[0].title, "B\tb");
}

#[test]
fn parse_skips_garbage() {
    let long = "x".repeat(1 << 20);
    let text = format!("garbage\n\u{0}\u{1}\u{2}\nhttp://ok/\tOK\t2\t7\n{long}\n\t\t\t\nhttp://bad/\tT\tnot-a-number\t1\n");
    let h = History::parse(&text);
    assert_eq!(h.entries.len(), 1);
    assert_eq!(h.entries[0].url, "http://ok/");
    assert_eq!(Bookmarks::parse(&text).items.len(), 0);
}

#[test]
fn record_moves_to_front_and_caps() {
    let mut h = History::default();
    h.record("http://a/", "A", 1);
    h.record("http://b/", "B", 2);
    h.record("http://a/", "A again", 3);
    let r = h.recent(10);
    assert_eq!(r[0].url, "http://a/");
    assert_eq!(r[0].visits, 2);
    assert_eq!(r[0].title, "A again");
    assert_eq!(r[1].url, "http://b/");
    for i in 0..2100 {
        h.record(&format!("http://x{i}/"), "x", 10 + i);
    }
    assert_eq!(h.entries.len(), HISTORY_MAX);
    assert!(!h.entries.iter().any(|v| v.url == "http://b/"));
    // Too long: not stored.
    h.record(&format!("http://{}/", "y".repeat(5000)), "long", 9999);
    assert!(!h.entries.iter().any(|v| v.title == "long"));
    h.remove("http://x2099/");
    assert!(!h.entries.iter().any(|v| v.url == "http://x2099/"));
    h.clear();
    assert!(h.entries.is_empty());
}

#[test]
fn toggle_bookmark() {
    let mut b = Bookmarks::default();
    assert!(b.toggle("http://a/", "A", 1));
    assert!(b.contains("http://a/"));
    assert!(!b.toggle("http://a/", "A", 2));
    assert!(!b.contains("http://a/"));
}

#[test]
fn suggest_ranks_host_prefix_first() {
    let mut h = History::default();
    h.record("https://news.example/wiki", "All about wikis", 1);
    h.record("https://www.wikipedia.org/", "Wikipedia", 2);
    let s = suggest("wiki", &h, &Bookmarks::default(), 6);
    assert_eq!(s[0].url, "https://www.wikipedia.org/");
    assert_eq!(s.len(), 2);
    assert!(suggest("", &h, &Bookmarks::default(), 6).is_empty());
    assert!(suggest("zzz", &h, &Bookmarks::default(), 6).is_empty());
}

#[test]
fn suggest_merges_bookmark_and_history() {
    let mut h = History::default();
    h.record("http://a.test/", "Alpha", 1);
    let mut b = Bookmarks::default();
    b.toggle("http://a.test/", "Alpha", 1);
    let s = suggest("alpha", &h, &b, 6);
    assert_eq!(s.len(), 1);
    assert!(s[0].bookmarked);
}

#[test]
fn suggest_is_bounded() {
    let mut h = History::default();
    for i in 0..10_000u64 {
        h.record(&format!("http://site{i}.test/page"), "Page", i);
    }
    let s = suggest("site", &h, &Bookmarks::default(), 6);
    assert_eq!(s.len(), 6);
}

#[test]
fn download_names_are_clean() {
    assert_eq!(download_name("http://h/a/report.pdf", None, None), "report.pdf");
    assert_eq!(download_name("http://h/x", Some(r#"attachment; filename="../../etc/passwd""#), None), "passwd");
    assert_eq!(download_name("http://h/x", Some("attachment; filename=.hidden"), None), "hidden");
    assert_eq!(download_name("http://h/", None, None), "download");
    assert_eq!(download_name("http://h/get?id=3", None, Some("application/zip")), "get.zip");
    assert_eq!(download_name("http://h/a%20b.txt", None, None), "a b.txt");
    assert_eq!(download_name("http://h/x", Some("attachment; filename=\"a\u{1}b\""), None), "ab");
}

#[test]
fn unique_name_counts_up() {
    let have = vec!["a.zip".to_string(), "a (1).zip".to_string()];
    assert_eq!(unique_name(&have, "a.zip"), "a (2).zip");
    assert_eq!(unique_name(&have, "b.zip"), "b.zip");
    assert_eq!(unique_name(&["noext".to_string()], "noext"), "noext (1)");
}

#[test]
fn is_page_cases() {
    assert!(is_page(Some("text/html; charset=utf-8"), None));
    assert!(is_page(Some("text/plain"), None));
    assert!(is_page(Some("application/xhtml+xml"), None));
    assert!(is_page(None, None));
    assert!(!is_page(Some("application/zip"), None));
    assert!(!is_page(Some("image/png"), None));
    assert!(!is_page(Some("text/html"), Some("attachment; filename=a.html")));
    assert!(is_page(Some("text/html"), Some("inline")));
}
