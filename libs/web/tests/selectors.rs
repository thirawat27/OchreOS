mod common;
use common::*;
use web::css::selector::{MatchCtx, Selector, matches, parse_list};
use web::css::tokenizer::tokenize;
use web::{Document, NodeId};

fn sel(s: &str) -> Option<Vec<Selector>> {
    parse_list(web::css::values::trim(&tokenize(s)), 32)
}

fn spec(s: &str) -> (u32, u32, u32) {
    let v = sel(s).unwrap_or_else(|| panic!("invalid {s}"))[0].spec;
    (v >> 16, (v >> 8) & 255, v & 255)
}

fn by_id(d: &Document, id: &str) -> NodeId {
    d.descendants(0).find(|&n| d.attr(n, "id") == Some(id)).unwrap_or_else(|| panic!("no #{id}"))
}

/// Ids of the elements `s` matches, in document order.
fn matching(d: &Document, s: &str) -> Vec<String> {
    let list = sel(s).unwrap_or_else(|| panic!("invalid {s}"));
    let ctx = MatchCtx::new(d);
    d.descendants(0).filter(|&n| d.tag(n).is_some() && list.iter().any(|x| matches(&ctx, x, n))).filter_map(|n| d.attr(n, "id").map(String::from)).collect()
}

#[test]
fn specificity() {
    assert_eq!(spec("*"), (0, 0, 0));
    assert_eq!(spec("p"), (0, 0, 1));
    assert_eq!(spec(".a"), (0, 1, 0));
    assert_eq!(spec("#x"), (1, 0, 0));
    assert_eq!(spec("p.a#x[y]:first-child"), (1, 3, 1));
    assert_eq!(spec("div p > a + b ~ i"), (0, 0, 5));
    assert_eq!(spec(":not(#x)"), (1, 0, 0));
    assert_eq!(spec("a:not(.b, #c)"), (1, 0, 1));
    assert_eq!(spec(":is(.a, #b)"), (1, 0, 0));
    assert_eq!(spec(":where(#x) p"), (0, 0, 1));
    assert_eq!(spec("a::before"), (0, 1, 1));
}

#[test]
fn invalid_selectors() {
    for s in [
        "p..a",
        "p:unknown",
        "[a=]",
        "a >",
        "> a",
        "a,",
        "::bogus",
        "a|b",
        "p:nth-child(x)",
        ":not(a b)",
        ":not(:not(a))",
        "#1a",
        ".",
        "a[b",
        "p::before:hover(x)",
    ] {
        assert!(sel(s).is_none(), "{s} should be invalid");
    }
    for s in ["a:hover", "a::after", "p:nth-child(2n+1)", "li:nth-last-child(-n+3)", "a[href^='http' i]", "*|", "x:first-of-type"] {
        if s == "*|" {
            continue;
        }
        assert!(sel(s).is_some(), "{s} should be valid");
    }
}

const PAGE: &str = r#"<div id=d class="box main">
  <p id=p1 class=intro lang=en-US>one</p>
  <p id=p2 data-x="a b c" title="hello world">two <a id=a1 href="https://e.org/x.pdf">l</a> <a id=a2>no href</a></p>
  <ul id=u><li id=l1>1<li id=l2>2<li id=l3>3<li id=l4>4</ul>
  <span id=s></span>
</div>"#;

#[test]
fn simple_and_compound() {
    let d = doc(PAGE);
    assert_eq!(matching(&d, "p"), ["p1", "p2"]);
    assert_eq!(matching(&d, ".intro"), ["p1"]);
    assert_eq!(matching(&d, "#p2"), ["p2"]);
    assert_eq!(matching(&d, "div.box.main"), ["d"]);
    assert_eq!(matching(&d, "div.box.other"), Vec::<String>::new());
    assert_eq!(matching(&d, "*.intro, #s"), ["p1", "s"]);
}

#[test]
fn attributes() {
    let d = doc(PAGE);
    assert_eq!(matching(&d, "[href]"), ["a1"]);
    assert_eq!(matching(&d, "[data-x~=b]"), ["p2"]);
    assert_eq!(matching(&d, "[data-x~='a b']"), Vec::<String>::new());
    assert_eq!(matching(&d, "[lang|=en]"), ["p1"]);
    assert_eq!(matching(&d, "[href^=https]"), ["a1"]);
    assert_eq!(matching(&d, "[href$='.pdf']"), ["a1"]);
    assert_eq!(matching(&d, "[title*='o w']"), ["p2"]);
    assert_eq!(matching(&d, "[title*='O W' i]"), ["p2"]);
    assert_eq!(matching(&d, "[title*='O W']"), Vec::<String>::new());
    assert_eq!(matching(&d, "[title='hello world']"), ["p2"]);
    assert_eq!(matching(&d, "[title^='']"), Vec::<String>::new());
}

#[test]
fn combinators() {
    let d = doc(PAGE);
    assert_eq!(matching(&d, "div a"), ["a1", "a2"]);
    assert_eq!(matching(&d, "div > a"), Vec::<String>::new());
    assert_eq!(matching(&d, "p > a"), ["a1", "a2"]);
    assert_eq!(matching(&d, "#p1 + p"), ["p2"]);
    assert_eq!(matching(&d, "#p1 ~ *"), ["p2", "u", "s"]);
    assert_eq!(matching(&d, "a + a"), ["a2"]);
    assert_eq!(matching(&d, "li + li + li"), ["l3", "l4"]);
    assert_eq!(matching(&d, "div ul li"), ["l1", "l2", "l3", "l4"]);
    assert_eq!(matching(&d, "div > ul > li:first-child"), ["l1"]);
    assert_eq!(matching(&d, "body div p ~ ul li"), ["l1", "l2", "l3", "l4"]);
    assert_eq!(matching(&d, "ul div li"), Vec::<String>::new());
    assert_eq!(matching(&d, ".intro ~ span"), ["s"]);
}

#[test]
fn pseudo_classes() {
    let d = doc(PAGE);
    assert_eq!(matching(&d, "li:first-child"), ["l1"]);
    assert_eq!(matching(&d, "li:last-child"), ["l4"]);
    assert_eq!(matching(&d, "li:nth-child(odd)"), ["l1", "l3"]);
    assert_eq!(matching(&d, "li:nth-child(2n)"), ["l2", "l4"]);
    assert_eq!(matching(&d, "li:nth-child(n+3)"), ["l3", "l4"]);
    assert_eq!(matching(&d, "li:nth-child(-n+2)"), ["l1", "l2"]);
    assert_eq!(matching(&d, "li:nth-child(3)"), ["l3"]);
    assert_eq!(matching(&d, "li:nth-last-child(1)"), ["l4"]);
    assert_eq!(matching(&d, "li:not(:first-child):not(:last-child)"), ["l2", "l3"]);
    assert_eq!(matching(&d, "li:not(#l1, #l2)"), ["l3", "l4"]);
    assert_eq!(matching(&d, ":is(#l1, #s)"), ["l1", "s"]);
    assert_eq!(matching(&d, "a:link"), ["a1"]);
    assert_eq!(matching(&d, "a:hover, a:visited, a:focus, p::before"), Vec::<String>::new());
    assert_eq!(matching(&d, "span:empty"), ["s"]);
    assert_eq!(matching(&d, "p:first-of-type"), ["p1"]);
    assert_eq!(matching(&d, "p:last-of-type"), ["p2"]);
    let root = d.html().unwrap();
    let ctx = MatchCtx::new(&d);
    assert!(matches(&ctx, &sel(":root").unwrap()[0], root));
    assert!(!matches(&ctx, &sel(":root").unwrap()[0], by_id(&d, "d")));
}

#[test]
fn deep_descendant_chains_are_fast() {
    // A 32-part descendant selector against 500-deep nesting that never matches.
    let html = format!("{}x", "<div>".repeat(500));
    let d = doc(&html);
    let s = format!("{} span", vec!["div"; 31].join(" "));
    let list = sel(&s).unwrap();
    let ctx = MatchCtx::new(&d);
    let t0 = std::time::Instant::now();
    let n = d.descendants(0).filter(|&n| d.tag(n).is_some() && matches(&ctx, &list[0], n)).count();
    assert_eq!(n, 0);
    let s = format!("{} div", vec!["div"; 31].join(" "));
    let list = sel(&s).unwrap();
    let n = d.descendants(0).filter(|&n| d.tag(n).is_some() && matches(&ctx, &list[0], n)).count();
    assert_eq!(n, 500 - 31);
    // Alternating chains that defeat naive backtracking.
    let s = format!("{} b", vec!["div p"; 15].join(" "));
    let list = sel(&s).unwrap();
    let html = format!("{}<b>x</b>", "<div><p>".repeat(200));
    let d2 = doc(&html);
    let ctx2 = MatchCtx::new(&d2);
    let _ = d2.descendants(0).filter(|&n| d2.tag(n).is_some() && matches(&ctx2, &list[0], n)).count();
    assert!(t0.elapsed().as_secs() < 3, "{:?}", t0.elapsed());
}
