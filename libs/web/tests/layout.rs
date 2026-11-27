mod common;
use common::*;
use web::{Color, DisplayItem, TextMeasure};

const W: i32 = 800;

fn rects(items: &[DisplayItem]) -> Vec<(i32, i32, i32, i32, Color)> {
    items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Rect { x, y, w, h, color } => Some((*x, *y, *w, *h, *color)),
            _ => None,
        })
        .collect()
}

fn rect_of(items: &[DisplayItem], color: Color) -> (i32, i32, i32, i32) {
    rects(items).into_iter().find(|r| r.4 == color).map(|r| (r.0, r.1, r.2, r.3)).unwrap_or_else(|| panic!("no rect {color:?} in {items:#?}"))
}

const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

#[test]
fn paragraph_margins_collapse_through_body() {
    let (_, l) = page("<p>hello</p>", W);
    let it = web::display_list(&l);
    assert_eq!(pos(&it, "hello"), (8, 16));
    assert_eq!(l.height(), 16 + 20 + 16);
    let it = items("<p>a</p><p>b</p>", W);
    assert_eq!(pos(&it, "b"), (8, 52));
}

#[test]
fn sibling_margin_collapsing() {
    let it = items("<body style=margin:0><div style='margin-bottom:30px'>a</div><div style='margin-top:10px'>b</div>", W);
    assert_eq!(pos(&it, "a"), (0, 0));
    assert_eq!(pos(&it, "b"), (0, 50));
    let it = items("<body style=margin:0><div style='margin-bottom:-10px'>a</div><div style='margin-top:30px'>b</div>", W);
    assert_eq!(pos(&it, "b"), (0, 40));
    let it = items("<body style=margin:0><div style='margin-bottom:-10px'>a</div><div style='margin-top:-20px'>b</div>", W);
    assert_eq!(pos(&it, "b"), (0, 0));
    // An empty block's margins collapse with its neighbours'.
    let it = items("<body style=margin:0><div style='margin-bottom:10px'>a</div><div style='margin:20px 0'></div><div style='margin-top:5px'>b</div>", W);
    assert_eq!(pos(&it, "b"), (0, 40));
    // Padding stops a child's margin from escaping its parent.
    let it = items("<body style=margin:0><div style='padding-top:1px'><p style='margin:10px 0'>a</p></div>", W);
    assert_eq!(pos(&it, "a"), (0, 11));
}

#[test]
fn headings_and_fonts() {
    let it = items("<h1>Big</h1><p><b>b</b><i>i</i><code>c</code></p>", W);
    match text(&it, "Big") {
        DisplayItem::Text { px, bold, h, .. } => assert_eq!((*px, *bold, *h), (32.0, true, 40)),
        _ => unreachable!(),
    }
    assert!(matches!(text(&it, "b"), DisplayItem::Text { bold: true, italic: false, .. }));
    assert!(matches!(text(&it, "i"), DisplayItem::Text { italic: true, .. }));
    assert!(matches!(text(&it, "c"), DisplayItem::Text { mono: true, .. }));
}

#[test]
fn text_wrapping() {
    let it = items("<body style=margin:0><div style='width:100px'>aaaa bbbb cccc</div>", W);
    assert_eq!(texts(&it), vec![(0, 0, "aaaa bbbb".to_string()), (0, 20, "cccc".to_string())]);
    // A word longer than the line overflows on its own line.
    let it = items("<body style=margin:0><div style='width:40px'>a bbbbbbbbbb c</div>", W);
    assert_eq!(texts(&it), vec![(0, 0, "a".into()), (0, 20, "bbbbbbbbbb".into()), (0, 40, "c".into())]);
    // White space collapses across elements.
    let it = items("<body style=margin:0><p style=margin:0>  a  <b>  b </b>  c  </p>", W);
    assert_eq!(texts(&it), vec![(0, 0, "a ".into()), (16, 0, "b ".into()), (32, 0, "c".into())]);
    // nowrap keeps one line.
    let it = items("<body style=margin:0><div style='width:50px;white-space:nowrap'>aaaa bbbb</div>", W);
    assert_eq!(texts(&it), vec![(0, 0, "aaaa bbbb".into())]);
}

#[test]
fn text_align() {
    let it = items("<body style=margin:0><div style='width:200px;text-align:center'>abcd</div>", W);
    assert_eq!(pos(&it, "abcd"), (84, 0));
    let it = items("<body style=margin:0><div style='width:200px;text-align:right'>abcd</div>", W);
    assert_eq!(pos(&it, "abcd"), (168, 0));
    let it = items("<body style=margin:0><center>ab</center>", 100);
    assert_eq!(pos(&it, "ab"), (42, 0));
}

#[test]
fn line_breaks_pre_and_line_height() {
    let it = items("<body style=margin:0>a<br>b<br><br>c", W);
    assert_eq!(texts(&it), vec![(0, 0, "a".into()), (0, 20, "b".into()), (0, 60, "c".into())]);
    let it = items("<body style=margin:0><pre style=margin:0>a  b\n\tc</pre>", W);
    assert_eq!(texts(&it), vec![(0, 0, "a  b".into()), (0, 20, "        c".into())]);
    assert!(matches!(text(&it, "a  b"), DisplayItem::Text { mono: true, .. }));
    let it = items("<body style=margin:0><p style='margin:0;line-height:40px'>x</p><p style=margin:0>y</p>", W);
    assert_eq!(pos(&it, "x"), (0, 0));
    assert_eq!(pos(&it, "y"), (0, 40));
}

#[test]
fn boxes_widths_and_centering() {
    let it = items(&format!("<body style=margin:0><div style='width:200px;margin:0 auto;background:{}'>x</div>", "red"), W);
    assert_eq!(rect_of(&it, RED), (300, 0, 200, 20));
    let it = items(
        "<body style=margin:0><div style='width:100px;padding:10px;box-sizing:border-box;border:2px solid red'><div style=background:blue>x</div></div>",
        W,
    );
    assert_eq!(rect_of(&it, BLUE), (12, 12, 76, 20));
    let it = items("<body style=margin:0><div style='width:50%;background:red'>x</div>", W);
    assert_eq!(rect_of(&it, RED).2, 400);
    let it = items("<body style=margin:0><div style='width:100%;max-width:300px;background:red'>x</div>", W);
    assert_eq!(rect_of(&it, RED).2, 300);
    let it = items("<body style=margin:0><div style='width:10px;min-width:30px;padding:0 5px;background:red'>x</div>", W);
    assert_eq!(rect_of(&it, RED).2, 40);
    let it = items("<body style=margin:0><div style='height:50px;background:red'></div><p style=margin:0>after</p>", W);
    assert_eq!(rect_of(&it, RED), (0, 0, 800, 50));
    assert_eq!(pos(&it, "after"), (0, 50));
}

#[test]
fn borders_and_hr() {
    let it = items("<body style=margin:0><div style='border:3px solid red;border-left-width:1px'>x</div><hr>", W);
    let b: Vec<_> = it.iter().filter(|i| matches!(i, DisplayItem::Border { .. })).collect();
    assert_eq!(b.len(), 2);
    match b[0] {
        DisplayItem::Border { x, y, w, h, widths, colors } => {
            assert_eq!((*x, *y, *w, *h), (0, 0, 800, 26));
            assert_eq!(*widths, [3, 3, 3, 1]);
            assert_eq!(colors[0], RED);
        }
        _ => unreachable!(),
    }
    assert_eq!(pos(&it, "x"), (1, 3));
    match b[1] {
        DisplayItem::Border { y, h, widths, .. } => {
            assert_eq!((*y, *h, *widths), (26 + 8, 2, [1, 1, 1, 1]));
        }
        _ => unreachable!(),
    }
}

#[test]
fn display_none_and_visibility() {
    let it = items("<p style=display:none>x</p><p>y</p><div hidden>z</div>", W);
    assert!(texts(&it).iter().all(|t| t.2 != "x" && t.2 != "z"));
    assert_eq!(pos(&it, "y"), (8, 16));
    let it = items("<p style=visibility:hidden>x<span style=visibility:visible>v</span></p><p>y</p>", W);
    assert!(texts(&it).iter().all(|t| t.2 != "x"));
    assert_eq!(pos(&it, "v"), (16, 16));
    assert_eq!(pos(&it, "y"), (8, 52));
    // Visually hidden helper text is dropped.
    let it = items("<span style='position:absolute;width:1px;height:1px;overflow:hidden'>secret</span>shown", W);
    assert!(texts(&it).iter().all(|t| t.2 != "secret"));
}

#[test]
fn inline_backgrounds_and_decoration() {
    let it = items("<body style=margin:0>a<span style=background:red>hi</span><u>u</u><s>s</s>", W);
    assert_eq!(rect_of(&it, RED), (8, 0, 16, 20));
    assert!(matches!(text(&it, "u"), DisplayItem::Text { underline: true, .. }));
    assert!(matches!(text(&it, "s"), DisplayItem::Text { strike: true, .. }));
    let it = items("<body style=margin:0><p style='text-transform:uppercase;margin:0'>ab <span style=text-transform:capitalize>cd ef</span></p>", W);
    assert!(texts(&it).iter().any(|t| t.2 == "AB "));
    assert!(texts(&it).iter().any(|t| t.2 == "Cd Ef"));
}

#[test]
fn flex_row() {
    let row = |extra: &str| {
        items(
            &format!("<body style=margin:0><div style='display:flex;width:400px;{extra}'><div style=width:100px>a</div><div style=width:50px>b</div></div>"),
            W,
        )
    };
    let it = row("");
    assert_eq!((pos(&it, "a"), pos(&it, "b")), ((0, 0), (100, 0)));
    let it = row("justify-content:center");
    assert_eq!((pos(&it, "a"), pos(&it, "b")), ((125, 0), (225, 0)));
    let it = row("justify-content:space-between");
    assert_eq!(pos(&it, "b"), (350, 0));
    let it = row("justify-content:flex-end");
    assert_eq!(pos(&it, "a"), (250, 0));
    let it = row("flex-direction:row-reverse");
    assert_eq!((pos(&it, "b"), pos(&it, "a")), ((0, 0), (50, 0)));
    let it = row("gap:10px");
    assert_eq!(pos(&it, "b"), (110, 0));
    let it = items("<body style=margin:0><div style='display:flex;width:400px'><div style=flex:1>a</div><div style=flex:3>b</div></div>", W);
    assert_eq!(pos(&it, "b"), (100, 0));
    let it = items("<body style=margin:0><div style='display:flex;align-items:center'><div style=height:40px>a</div><div>b</div></div>", W);
    assert_eq!(pos(&it, "b"), (8, 10));
    // Stretched items fill the line's height.
    let it = items("<body style=margin:0><div style=display:flex><div style=height:40px>a</div><div style=background:red>b</div></div>", W);
    assert_eq!(rect_of(&it, RED), (8, 0, 8, 40));
    // Auto margins push items apart.
    let it = items("<body style=margin:0><div style='display:flex;width:300px'><div>a</div><div style=margin-left:auto>b</div></div>", W);
    assert_eq!(pos(&it, "b"), (292, 0));
    // Wrapping.
    let it =
        items("<body style=margin:0><div style='display:flex;flex-wrap:wrap;width:120px'><div style=width:100px>a</div><div style=width:50px>b</div></div>", W);
    assert_eq!(pos(&it, "b"), (0, 20));
    // Shrinking.
    let it = items("<body style=margin:0><div style='display:flex;width:100px'><div style=width:100px>a</div><div style=width:100px>b</div></div>", W);
    assert_eq!(pos(&it, "b"), (50, 0));
}

#[test]
fn flex_column() {
    let it = items("<body style=margin:0><div style='display:flex;flex-direction:column'><div>a</div><div>b</div></div>", W);
    assert_eq!((pos(&it, "a"), pos(&it, "b")), ((0, 0), (0, 20)));
    let it = items("<body style=margin:0><div style='display:flex;flex-direction:column;align-items:center;width:100px'><div>ab</div></div>", W);
    assert_eq!(pos(&it, "ab"), (42, 0));
    let it = items("<body style=margin:0><div style='display:flex;flex-direction:column;height:100px;justify-content:flex-end'><div>a</div></div>", W);
    assert_eq!(pos(&it, "a"), (0, 80));
}

#[test]
fn inline_blocks_and_floats() {
    let it = items(
        "<body style=margin:0><span style='display:inline-block;width:100px;height:10px;background:red'></span><span style='display:inline-block;width:50px;height:10px;background:blue'></span>",
        W,
    );
    assert_eq!(rect_of(&it, RED).0, 0);
    assert_eq!(rect_of(&it, BLUE).0, 100);
    // Floats are approximated as inline-blocks: side by side.
    let it = items("<body style=margin:0><div style='float:left;width:100px'>a</div><div style='float:left;width:100px'>b</div>", W);
    assert_eq!((pos(&it, "a"), pos(&it, "b")), ((0, 0), (100, 0)));
    // Shrink to fit.
    let it = items("<body style=margin:0><span style='display:inline-block;background:red'>abc</span>", W);
    assert_eq!(rect_of(&it, RED).2, 24);
}

#[test]
fn images() {
    let it = items("<body style=margin:0><img src=a.png width=40 height=30><img src=b.png>", W);
    let imgs: Vec<_> = it
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Image { x, y, w, h, src } => Some((*x, *y, *w, *h, src.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(imgs, vec![(0, 2, 40, 30, "a.png".to_string()), (40, 0, 32, 32, "b.png".to_string())]);
    struct Sized;
    impl TextMeasure for Sized {
        fn width(&mut self, t: &str, _: f32, _: bool, _: bool, _: bool) -> i32 {
            t.chars().count() as i32 * 8
        }
        fn line_height(&mut self, px: f32) -> i32 {
            (px * 1.25) as i32
        }
        fn image_size(&mut self, src: &str) -> Option<(i32, i32)> {
            (src == "big.png").then_some((1000, 500))
        }
    }
    let d = doc("<body style=margin:0><img src=big.png><img src=big.png width=50><div style=width:100px><img src=big.png style=max-width:100%></div>");
    let l = web::layout(&d, &[], W, &mut Sized);
    let sizes: Vec<_> = web::display_list(&l)
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Image { w, h, .. } => Some((*w, *h)),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, vec![(1000, 500), (50, 25), (100, 50)]);
}

#[test]
fn list_markers() {
    let it = items("<body style=margin:0><ol><li>a<li>b</ol><ul><li>c</ul><ol start=5 type=a><li>d<li value=10>e</ol>", W);
    assert_eq!(pos(&it, "1. "), (16, 16));
    assert_eq!(pos(&it, "a"), (40, 16));
    assert_eq!(pos(&it, "2. "), (16, 36));
    assert!(texts(&it).iter().any(|t| t.2 == "\u{2022} "));
    assert!(texts(&it).iter().any(|t| t.2 == "e. "));
    assert!(texts(&it).iter().any(|t| t.2 == "j. "));
    let it = items("<ul style=list-style:none><li>x</ul>", W);
    assert_eq!(texts(&it).len(), 1);
}

#[test]
fn tables() {
    let it = items("<body style=margin:0><table><tr><td>aa</td><td>b</td></tr><tr><td>c</td><td>dddd</td></tr></table>", W);
    // Columns line up across rows: widths max(16,8)+2 and max(8,32)+2.
    assert_eq!(pos(&it, "aa"), (3, 3));
    assert_eq!(pos(&it, "b"), (23, 3));
    assert_eq!(pos(&it, "c"), (3, 27));
    assert_eq!(pos(&it, "dddd"), (23, 27));
    // Width 100% spreads the columns; colspan covers two columns.
    let it = items("<body style=margin:0><table style='width:200px;border-spacing:0'><tr><td colspan=2>wide</td></tr><tr><td>x</td><td>y</td></tr></table>", W);
    assert_eq!(pos(&it, "wide"), (1, 1));
    let (yx, yy) = pos(&it, "y");
    assert!(yx > 90 && yy == 23, "{yx} {yy}");
    // Vertical centering in a row.
    let it = items("<body style=margin:0><table><tr><td>a<br>b<br>c</td><td>m</td></tr></table>", W);
    assert_eq!(pos(&it, "m").1, 3 + 20);
}

#[test]
fn links_hit_test() {
    let (_, l) = page("<body style=margin:0><a href='/a'>link</a> text<a href=/b style='display:block;height:50px'>x</a>", W);
    assert_eq!(l.link_at(5, 5), Some("/a"));
    assert_eq!(l.link_at(31, 19), Some("/a"));
    assert_eq!(l.link_at(33, 5), None);
    assert_eq!(l.link_at(300, 40), Some("/b"));
    assert_eq!(l.link_at(300, 75), None);
    assert_eq!(l.link_at(-1, -1), None);
    let it = web::display_list(&l);
    assert!(it.iter().any(|i| matches!(i, DisplayItem::Link { href, .. } if href == "/a")));
    // Links around blocks.
    let (_, l) = page("<body style=margin:0><a href=x>t<div>blk</div>u</a>", W);
    let it = web::display_list(&l);
    assert_eq!((pos(&it, "t"), pos(&it, "blk"), pos(&it, "u")), ((0, 0), (0, 20), (0, 40)));
    assert_eq!(l.link_at(10, 25), Some("x"));
    assert_eq!(l.link_at(3, 45), Some("x"));
}

#[test]
fn custom_line_breaks() {
    struct Pairs;
    impl TextMeasure for Pairs {
        fn width(&mut self, t: &str, _: f32, _: bool, _: bool, _: bool) -> i32 {
            t.chars().count() as i32 * 8
        }
        fn line_height(&mut self, _: f32) -> i32 {
            20
        }
        fn break_points(&mut self, t: &str, out: &mut Vec<usize>) {
            // Every two characters (as a dictionary breaker for Thai would give).
            out.extend((2..t.len()).step_by(2));
        }
    }
    let d = doc("<body style=margin:0><div style=width:40px>abcdefgh</div>");
    let l = web::layout(&d, &[], W, &mut Pairs);
    let t = texts(&web::display_list(&l));
    assert_eq!(t, vec![(0, 0, "abcd".into()), (0, 20, "efgh".into())]);
}

#[test]
fn form_controls() {
    let it = items(
        "<input value=hi> <input type=submit> <input placeholder=Search> <select><option>A<option selected>B</select> <button>Go</button> <textarea>t</textarea>",
        W,
    );
    for t in ["hi", "Submit", "Search", "B \u{25be}", "Go", "t"] {
        text(&it, t);
    }
    assert!(!texts(&it).iter().any(|t| t.2 == "A"));
}

#[test]
fn canvas_background_and_page_height() {
    let (_, l) = page("<body style='background:red;margin:0'><div style=height:500px></div>", W);
    assert_eq!(l.height(), 500);
    let it = web::display_list(&l);
    assert_eq!(rects(&it)[0], (0, 0, 800, 500, RED));
    assert_eq!(rects(&it).len(), 1, "the body's background is the canvas");
}

#[test]
fn author_stylesheets_and_media() {
    let html = "<style>.x{color:red} @media (max-width:500px){.x{color:blue}}</style><p class=x>t</p>";
    let it = items(html, 800);
    assert!(matches!(text(&it, "t"), DisplayItem::Text { color, .. } if *color == RED));
    let it = items(html, 400);
    assert!(matches!(text(&it, "t"), DisplayItem::Text { color, .. } if *color == BLUE));
}
