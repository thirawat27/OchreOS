//! Hostile and malformed input: everything must finish, quickly, without a
//! panic or a stack overflow. Layout runs on 256 KiB stacks (an Ochre app
//! thread's size).

mod common;
use common::*;
use web::{DisplayItem, Limits};

/// Parse, style, lay out and paint `html` (with its `<style>` sheets and `extra_css`).
fn run(html: &str, extra_css: &str) -> usize {
    let d = web::parse_html(html, &Limits::default());
    let mut sheets: Vec<_> = d.style_texts().iter().map(|s| web::parse_stylesheet(s)).collect();
    sheets.push(web::parse_stylesheet(extra_css));
    let l = web::layout(&d, &sheets, 800, &mut Fake);
    let items = web::display_list(&l);
    let _ = l.link_at(10, 10);
    let _ = d.title();
    let _ = d.style_sources();
    let _ = d.image_sources();
    for i in &items {
        if let DisplayItem::Text { x, y, w, h, .. } = i {
            // Coordinates stay finite and in range.
            assert!(*w >= 0 && *h >= 0);
            let _ = (x, y);
        }
    }
    items.len()
}

fn run_items(html: &str) -> Vec<DisplayItem> {
    let d = web::parse_html(html, &Limits::default());
    web::display_list(&web::layout(&d, &[], 800, &mut Fake))
}

fn run_bounded(secs: u64, html: String, css: &'static str) {
    bounded(secs, move || {
        run(&html, css);
    });
}

#[test]
fn hundred_thousand_nested_divs() {
    let html = format!("{}deep{}", "<div>".repeat(100_000), "</div>".repeat(100_000));
    let d = web::parse_html(&html, &Limits::default());
    // 100 000 divs plus html, head and body are over the node limit.
    assert!(d.truncated);
    assert_eq!(d.nodes.len(), Limits::default().max_nodes);
    let max = d.descendants(0).map(|n| d.depth(n)).max().unwrap();
    assert!(max <= Limits::default().max_depth + 2, "depth {max}");
    run_bounded(10, html, "div{padding:1px;margin:1px;border:1px solid}");
    // Below the node limit, content past the depth limit is kept at the limit.
    let html = format!("{}deep", "<div>".repeat(50_000));
    let d = web::parse_html(&html, &Limits::default());
    assert!(!d.truncated);
    assert!(d.text_content(0).contains("deep"));
    let max = d.descendants(0).map(|n| d.depth(n)).max().unwrap();
    assert!(max <= Limits::default().max_depth + 2, "depth {max}");
    bounded(10, move || {
        let it = run_items(&html);
        assert!(texts(&it).iter().any(|t| t.2 == "deep"));
    });
}

#[test]
fn deep_nesting_of_every_kind() {
    for (open, close) in [
        ("<span>", "</span>"),
        ("<b>", "</b>"),
        ("<a href=x>", "</a>"),
        ("<table><tr><td>", "</td></tr></table>"),
        ("<ul><li>", "</li></ul>"),
        ("<div style=display:flex>", "</div>"),
        ("<span style=display:inline-block>", "</span>"),
        ("<div style=float:left>", "</div>"),
        ("<font color=red size=7>", "</font>"),
        ("<button>", "</button>"),
        ("<blockquote><p>", ""),
        ("<select>", ""),
        ("<svg>", ""),
        ("<object>", ""),
    ] {
        let n = 20_000;
        let html = format!("{}x{}", open.repeat(n), close.repeat(n));
        run_bounded(10, html, "");
    }
}

#[test]
fn ten_megabytes_of_less_than() {
    let html = "<".repeat(10 << 20);
    let t0 = std::time::Instant::now();
    let d = web::parse_html(&html, &Limits::default());
    assert_eq!(d.text_content(d.body().unwrap()).len(), 10 << 20);
    assert!(t0.elapsed().as_secs() < 5);
    run_bounded(10, html, "");
}

#[test]
fn input_over_the_size_limit_is_cut() {
    let lim = Limits { max_input: 1000, ..Limits::default() };
    let d = web::parse_html(&format!("<p>{}</p><p>{}", "x".repeat(990), "é".repeat(100)), &lim);
    assert!(d.truncated);
    assert!(d.text_content(0).len() <= 1000);
    let lim = Limits { max_nodes: 50, ..Limits::default() };
    let d = web::parse_html(&"<p>a".repeat(1000), &lim);
    assert!(d.truncated);
    assert!(d.nodes.len() <= 50);
    // Tiny limits still give a usable tree.
    let lim = Limits { max_nodes: 0, max_depth: 0, max_input: 0, max_attrs: 0, ..Limits::default() };
    let d = web::parse_html("<p class=a>x", &lim);
    let _ = web::layout(&d, &[], 100, &mut Fake);
}

#[test]
fn unterminated_everything() {
    for s in [
        "<!-- never closed <p>x",
        "<div class=\"never closed><p>x",
        "<div class='never closed><p>x",
        "<a href=x y=",
        "<!DOCTYPE html PUBLIC \"never",
        "<script>while(1){}",
        "<style>p{color:red",
        "<title>no end",
        "<textarea>no end",
        "<plaintext><b>all text",
        "<![CDATA[ x",
        "<table><tr><td><table><tr><td>",
        "&#x",
        "&#",
        "&",
        "<",
        "</",
        "<a",
        "<a ",
        "<a b",
        "<a b=",
        "<a b='",
        "<!",
        "<!-",
        "<!--",
        "<!---",
        "<?",
    ] {
        run(s, "");
    }
    let big = format!("<!--{}", "x".repeat(1 << 20));
    run_bounded(5, big, "");
    let big = format!("<a title=\"{}", "y".repeat(1 << 20));
    run_bounded(5, big, "");
}

#[test]
fn hostile_css() {
    for css in [
        "p{width:1e308px;height:1e308px;margin:-1e308px 1e308px;padding:1e308px;font-size:1e308px;line-height:1e308;border:1e308px solid}",
        "p{width:-1e308px;font-size:-5px;line-height:-1;border-width:-3px}",
        "p{width:1e308%;margin-left:-1e308%;padding:1e308%;text-indent:1e308px;max-width:1e308em;flex:1e308 1e308 1e308px}",
        "p{color:rgb(999,-5,nan);background:hsl(1e308deg,1e308%,-1e308%)}",
        "p{color:'unterminated",
        "p{color:red /* unterminated",
        "p{{{{{{{{{{{{{{{{{{{{{{{",
        "p{color:url(unterminated",
        "@media screen{@media screen{@media screen{",
        "p:not(:not(:not(a))){color:red}",
        ":nth-child(99999999999999999999n+99999999999999999999){color:red}",
        ":nth-child(-2147483648n-2147483648){color:red}",
        "@import url(a.css) @import @media{}",
        "*{display:table-cell} *{display:table-row}",
        "*{display:inline-flex;flex-direction:column;flex-wrap:wrap}",
        "*{display:table;border-collapse:collapse}",
        "*{display:contents}",
        "*{position:absolute;width:0px}",
        "*{font-size:0;line-height:0}",
        "*{font-size:200px;line-height:100}",
        "*{width:0;height:0;padding:0;margin:0}",
        "*{margin:-100px}",
        "*{white-space:pre;text-transform:uppercase}",
    ] {
        run("<div><p>text <b>bold</b> <img src=x width=10></p><table><tr><td>c</table><ul><li>i</ul><span>s</span></div>", css);
    }
}

#[test]
fn deeply_nested_css_blocks() {
    for open in ["(", "{", "[", "f(", "@media screen{", ":not(", "p{a:", "@supports (x){"] {
        let css: &'static str = Box::leak(format!("{}p{{color:red}}", open.repeat(100_000)).into_boxed_str());
        bounded(10, move || {
            let s = web::parse_stylesheet(css);
            let _ = s.rules.len();
            let d = web::parse_html("<p>x", &Limits::default());
            let _ = web::layout(&d, &[s], 800, &mut Fake);
        });
    }
}

#[test]
fn huge_selectors_and_rule_counts() {
    let long = format!("{}{{color:red}}", "a ".repeat(10_000));
    let s = web::parse_stylesheet(&long);
    assert!(s.rules.is_empty());
    let long = format!("{}{{color:red}}", ".a".repeat(100_000));
    let _ = web::parse_stylesheet(&long);
    let many = "*{color:red}".repeat(50_000);
    let s = web::parse_stylesheet(&many);
    assert_eq!(s.rules.len(), Limits::default().max_css_rules);
    // 20 000 universal rules against 20 000 elements stays bounded by the matching budget.
    let html = "<i>x</i>".repeat(20_000);
    bounded(10, move || {
        let d = web::parse_html(&html, &Limits::default());
        let _ = web::layout(&d, &[s], 800, &mut Fake);
    });
}

#[test]
fn sibling_combinators_over_many_siblings() {
    let html = "<i>x</i>".repeat(50_000);
    bounded(10, move || {
        let d = web::parse_html(&html, &Limits::default());
        let s = web::parse_stylesheet(
            "b ~ i{color:red} b + i{color:red} i:nth-child(2n+1){color:blue} i:last-child{color:red} i:first-of-type{color:red} b ~ i ~ i ~ i ~ i{color:red}",
        );
        let _ = web::layout(&d, &[s], 800, &mut Fake);
    });
}

#[test]
fn formatting_element_storms() {
    for html in [
        "<b>".repeat(100_000),
        "<b><p>".repeat(20_000) + &"</b>".repeat(20_000),
        "<a href=x><div>".repeat(10_000) + &"</a>".repeat(10_000),
        (0..20_000).map(|i| format!("<font id={i}>")).collect::<String>() + "x",
        "<b><i><u><s>".repeat(10_000) + &"</b></i></u></s>x".repeat(10_000),
        "<table>".repeat(10_000),
        "<td>".repeat(50_000),
        "<li>".repeat(50_000),
        "<table><tr>".repeat(5_000) + &"x<td>".repeat(5_000),
        "<p><table>".repeat(5_000) + "x",
        "<option>".repeat(50_000),
        "</p>".repeat(50_000),
        "</b>".repeat(50_000),
        "<nobr>".repeat(50_000),
    ] {
        run_bounded(10, html, "");
    }
}

#[test]
fn absurd_attribute_numbers() {
    run(
        "<ol start=-99999999999999999999><li>a</ol><ol start=99999999999999><li value=9999999999999999999>b</ol>\
         <table><tr><td colspan=99999999>c<td colspan=-3>d<td colspan=0>e</table>\
         <img src=x width=99999999999 height=-5><img width=1e308 height=NaN>\
         <font size=+99999999999>f</font><font size=-99>g</font><input size=999999999999><textarea cols=99999999 rows=999999999>t</textarea>\
         <table border=99999999999 cellpadding=99999999 cellspacing=9999999><tr><td>x</table>\
         <ol type=i><li value=4000>r</ol><ol type=A start=-1><li>z</ol>",
        "",
    );
}

#[test]
fn many_columns_and_rows() {
    let row = format!("<tr>{}</tr>", "<td>x".repeat(2_000));
    let html = format!("<table>{}</table>", row.repeat(20));
    run_bounded(10, html, "");
}

/// A small deterministic generator (xorshift64*).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const SEEDS: &[&str] = &[
    "<!DOCTYPE html><html><head><title>T &amp; t</title><style>body{margin:0;font:14px/1.5 sans-serif} .a{color:#f00;display:flex} p > b + i ~ u{border:1px solid red} @media (max-width:600px){.a{display:block}}</style></head><body><div class=a><p>Hello <b>bold</b> <i>it</i> <u>u</u></p><a href='/x?a=1&b=2'>link</a></div></body></html>",
    "<table border=1 cellpadding=2><caption>c</caption><tr><th>h1<th colspan=2>h2<tr><td>1<td>2<td>3</table><ul><li>one<li>two<ol start=3><li>three</ol></ul>",
    "<div style='width:50%;margin:0 auto;padding:1em;background:rgb(1 2 3 / 50%)'><img src=a.png width=20 height=10>text<br>more<hr><pre>  pre\n\ttext</pre></div>",
    "<p>a<p>b<b>c<p>d</b>e<i>f<div>g</i>h</div><select><option>o1<option selected>o2</select><input value=v><textarea>t</textarea>",
    "<style>*{box-sizing:border-box} .f{display:flex;justify-content:space-between;align-items:center;gap:4px} .f>*{flex:1 1 0}</style><div class=f><span>a</span><span>b</span><div>c<div>d</div></div></div>",
    "<svg width=10 height=10><path d='M0 0'/></svg><math><mi>x</mi></math><object><param name=a></object><iframe src=x></iframe><video></video>&#x1F600;&#0;&#xD800;&nbsp&copy",
];

const TOKENS: &[&str] = &[
    "<",
    ">",
    "</",
    "/>",
    "<!--",
    "-->",
    "<table>",
    "<tr>",
    "<td>",
    "</td>",
    "</table>",
    "<b>",
    "</b>",
    "<p>",
    "</p>",
    "<li>",
    "<div>",
    "</div>",
    "<style>",
    "</style>",
    "<script>",
    "</script>",
    "<a href=x>",
    "</a>",
    "&",
    "&#x",
    "&#",
    ";",
    "\"",
    "'",
    "=",
    " ",
    "\n",
    "\0",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ":",
    ";",
    "@media(",
    "display:flex",
    "display:table-cell",
    "float:left",
    "width:1e308px",
    "!important",
    "\\",
    "/*",
    "*/",
    "url(",
    "rgb(",
    "hsl(",
    ":not(",
    ":nth-child(",
    "~",
    "+",
    ">",
    "*",
    "#",
    ".",
    "é",
    "ไทย",
    "\u{FFFD}",
    "<img src=x>",
    "<br>",
    "<hr>",
    "<pre>",
    "<textarea>",
    "<select>",
    "<option>",
    "<svg>",
    "<plaintext>",
];

fn mutate(r: &mut Rng, seed: &str) -> String {
    let mut b = seed.as_bytes().to_vec();
    for _ in 0..1 + r.below(8) {
        let at = r.below(b.len() + 1);
        match r.below(6) {
            0 => {
                if !b.is_empty() {
                    let i = r.below(b.len());
                    b[i] = r.next() as u8;
                }
            }
            1 => b.insert(at, r.next() as u8),
            2 => {
                let end = (at + r.below(32)).min(b.len());
                b.drain(at..end);
            }
            3 => {
                let end = (at + r.below(64)).min(b.len());
                let dup = b[at..end].to_vec();
                let to = r.below(b.len() + 1);
                b.splice(to..to, dup);
            }
            _ => {
                let t = TOKENS[r.below(TOKENS.len())].as_bytes();
                b.splice(at..at, t.iter().copied());
            }
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

#[test]
fn fuzz_mutated_documents() {
    bounded(20, || {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        for i in 0..3_000 {
            let seed = SEEDS[i % SEEDS.len()];
            let html = mutate(&mut r, seed);
            let css = mutate(&mut r, ".a{color:red;width:10px} p b{display:inline-block} @media (min-width:1px){td{padding:2px}} li:nth-child(2n){margin:1em}");
            let d = web::parse_html(&html, &Limits::default());
            let mut sheets: Vec<_> = d.style_texts().iter().map(|s| web::parse_stylesheet(s)).collect();
            sheets.push(web::parse_stylesheet(&css));
            let w = [0, 1, 37, 320, 800, 100_000][i % 6];
            let l = web::layout(&d, &sheets, w, &mut Fake);
            let items = web::display_list(&l);
            let _ = l.link_at((i % 400) as i32, (i % 300) as i32);
            let _ = (items.len(), d.title(), d.serialize(0).len());
        }
    });
}

#[test]
fn fuzz_random_bytes() {
    bounded(20, || {
        let mut r = Rng(12345);
        for _ in 0..1_500 {
            let n = r.below(600);
            let bytes: Vec<u8> = (0..n)
                .map(|_| [b'<', b'>', b'/', b'&', b'#', b'=', b'"', b'a', b'p', b'b', b' ', b'{', b'}', b':', b';', b'-', b'!', 0xC3, 0xA9][r.below(19)])
                .collect();
            let s = String::from_utf8_lossy(&bytes);
            let d = web::parse_html(&s, &Limits::default());
            let sheet = web::parse_stylesheet(&s);
            let _ = web::parse_declarations(&s);
            let l = web::layout(&d, &[sheet], 300, &mut Fake);
            let _ = web::display_list(&l);
        }
    });
}
