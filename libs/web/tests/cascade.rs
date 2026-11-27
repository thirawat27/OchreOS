mod common;
use common::*;
use web::Color;
use web::style::{Display, LineHeight, Style, Sz, TextAlign, WhiteSpace};

/// Computed style of `#id` with author CSS `css` at 800 px.
fn style_w(html: &str, css: &str, id: &str, w: f32) -> Style {
    let d = doc(html);
    let ua = web::parse_stylesheet(web::css::ua::UA_CSS);
    let s = web::style::compute(&d, &ua, &[web::parse_stylesheet(css)], w, 768.0);
    let n = d.descendants(0).find(|&n| d.attr(n, "id") == Some(id)).unwrap_or_else(|| panic!("no #{id}"));
    s.get(n).unwrap_or_else(|| panic!("#{id} has no style")).clone()
}

fn style(html: &str, css: &str, id: &str) -> Style {
    style_w(html, css, id, 800.0)
}

const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const GREEN: Color = Color::rgb(0, 128, 0);

#[test]
fn user_agent_defaults() {
    let h = "<h1 id=h>x</h1><p id=p>y</p><a id=a href=x>l</a><a id=n>no</a><pre id=pre>c</pre><b id=b>b</b><em id=em>e</em><ul><li id=li>i</ul><span id=s>s</span><table><tr><td id=td>c</table>";
    let s = style(h, "", "h");
    assert_eq!((s.font_size, s.bold(), s.display), (32.0, true, Display::Block));
    assert_eq!(style(h, "", "p").margin[0], Sz::Px(16.0));
    let a = style(h, "", "a");
    assert_eq!((a.color, a.underline), (Color::hex(0x0000ee), true));
    assert!(!style(h, "", "n").underline, "a without href is not a link");
    let pre = style(h, "", "pre");
    assert!(pre.mono && pre.white_space == WhiteSpace::Pre);
    assert!(style(h, "", "b").bold());
    assert!(style(h, "", "em").italic);
    assert_eq!(style(h, "", "li").display, Display::ListItem);
    assert_eq!(style(h, "", "s").display, Display::Inline);
    assert_eq!(style(h, "", "td").padding[0], Sz::Px(1.0));
}

#[test]
fn hidden_elements_have_no_style() {
    let d = doc("<head><title>t</title><style>p{}</style><script>x</script></head><p hidden id=h>x</p><input type=hidden id=i>");
    let ua = web::parse_stylesheet(web::css::ua::UA_CSS);
    let s = web::style::compute(&d, &ua, &[], 800.0, 768.0);
    for name in ["head", "title", "style", "script"] {
        assert!(s.get(d.find(name).unwrap()).is_none(), "{name}");
    }
    assert!(s.get(d.find("p").unwrap()).is_none());
    assert!(s.get(d.find("input").unwrap()).is_none());
}

#[test]
fn origin_specificity_and_order() {
    let h = "<p id=x class=c style='color: green'>t</p><p id=y class=c>u</p>";
    // Author beats UA; later beats earlier at equal specificity; higher specificity wins.
    assert_eq!(style(h, "p{color:red} p{color:blue}", "y").color, BLUE);
    assert_eq!(style(h, ".c{color:blue} p{color:red}", "y").color, BLUE);
    assert_eq!(style(h, "#y{color:blue} .c.c.c.c{color:red}", "y").color, BLUE);
    assert_eq!(style(h, "a, #y{color:blue} p.c{color:red}", "y").color, BLUE);
    // Inline style beats ids; !important beats inline; inline !important beats author !important.
    assert_eq!(style(h, "#x{color:red}", "x").color, GREEN);
    assert_eq!(style(h, "p{color:red !important} #x{color:blue}", "x").color, RED);
    let h2 = "<p id=x style='color: green !important'>t</p>";
    assert_eq!(style(h2, "#x{color:red !important}", "x").color, GREEN);
    // Author !important beats UA normal; within one rule the last declaration wins.
    assert_eq!(style("<b id=b>x</b>", "b{font-weight:normal}", "b").weight, 400);
    assert_eq!(style(h, "#y{color:red;color:blue}", "y").color, BLUE);
}

#[test]
fn inheritance() {
    let h = "<div id=d><p id=p><span id=s>x</span></p></div>";
    let css = "#d{color:red;border:2px solid blue;font-size:20px;text-align:center;line-height:1.5;white-space:nowrap;margin:3px;background-color:yellow}";
    let s = style(h, css, "s");
    assert_eq!(s.color, RED);
    assert_eq!(s.font_size, 20.0);
    assert_eq!(s.text_align, TextAlign::Center);
    assert_eq!(s.line_height, LineHeight::Factor(1.5));
    assert_eq!(s.white_space, WhiteSpace::NoWrap);
    assert_eq!(s.border_width, [0.0; 4], "borders are not inherited");
    assert_eq!(s.margin[0], Sz::Px(0.0));
    assert!(s.background.is_transparent());
    // `inherit` on a non-inherited property, `initial` on an inherited one.
    let s = style(h, &format!("{css} #p{{border-top-width:inherit;border-top-style:inherit;color:initial;margin-left:inherit}}"), "p");
    assert_eq!(s.border_width[0], 2.0);
    assert_eq!(s.color, Color::BLACK);
    assert_eq!(s.margin[3], Sz::Px(3.0));
    // `unset`: inherited properties inherit, others reset.
    let s = style(h, &format!("{css} #p{{color:unset;margin:unset}}"), "p");
    assert_eq!(s.color, RED);
    assert_eq!(s.margin[0], Sz::Px(0.0));
}

#[test]
fn font_sizes_and_lengths() {
    let h = "<div id=d><p id=p><span id=s>x</span></p></div>";
    let s = style(h, "#d{font-size:10px} #p{font-size:2em} #s{font-size:150%}", "s");
    assert_eq!(s.font_size, 30.0);
    let s = style(h, "html{font-size:20px} #d{font-size:10px} #s{font-size:2rem; width:3em; padding-left:1rem}", "s");
    assert_eq!(s.font_size, 40.0);
    assert_eq!(s.width, Sz::Px(120.0));
    assert_eq!(s.padding[3], Sz::Px(20.0));
    assert_eq!(style(h, "#p{font-size:larger}", "p").font_size, 16.0 * 1.2);
    assert_eq!(style(h, "#p{font-size:x-large}", "p").font_size, 24.0);
    assert_eq!(style(h, "#p{width:50vw}", "p").width, Sz::Px(400.0));
    assert_eq!(style(h, "#p{width:25%}", "p").width, Sz::Pct(25.0));
    assert_eq!(style(h, "#p{line-height:20px}", "p").line_height, LineHeight::Px(20.0));
    assert_eq!(style(h, "#p{line-height:150%}", "p").line_height, LineHeight::Px(24.0));
    assert_eq!(style(h, "#p{font-size:1e308px}", "p").font_size, 10000.0);
}

#[test]
fn colors_and_borders() {
    let h = "<p id=p>x</p>";
    let s = style(h, "#p{color:red;border:1px solid}", "p");
    assert_eq!(s.border_color, [RED; 4], "border color defaults to currentColor");
    let s = style(h, "#p{border-style:solid}", "p");
    assert_eq!(s.border_width, [3.0; 4], "medium");
    let s = style(h, "#p{border-width:5px}", "p");
    assert_eq!(s.border_width, [0.0; 4], "no style, no border");
    let s = style(h, "#p{color:blue;background-color:currentcolor}", "p");
    assert_eq!(s.background, BLUE);
}

#[test]
fn media_and_viewport() {
    let h = "<p id=p>x</p>";
    let css = "p{color:red} @media (max-width: 600px) { p{color:blue} }";
    assert_eq!(style_w(h, css, "p", 800.0).color, RED);
    assert_eq!(style_w(h, css, "p", 500.0).color, BLUE);
}

#[test]
fn presentational_hints() {
    let h = "<body bgcolor=#ff0000 text=blue><table id=t bgcolor=green width=50% border=1 cellpadding=5><tr><td id=c align=center valign=top width=40>x</table><font id=f color=red size=5>f</font><p id=p align=right>p</p></body>";
    let s = style(h, "", "f");
    assert_eq!((s.color, s.font_size), (RED, 24.0));
    assert_eq!(style(h, "", "t").width, Sz::Pct(50.0));
    assert_eq!(style(h, "", "t").background, GREEN);
    let c = style(h, "", "c");
    assert_eq!((c.text_align, c.width, c.padding[0], c.border_width[0]), (TextAlign::Center, Sz::Px(40.0), Sz::Px(5.0), 1.0));
    assert_eq!(style(h, "", "p").text_align, TextAlign::Right);
    // Author rules beat hints.
    assert_eq!(style(h, "font{color:green}", "f").color, GREEN);
}

#[test]
fn flex_children_are_blockified() {
    let h = "<div id=f><span id=s>a</span></div>";
    assert_eq!(style(h, "#f{display:flex}", "s").display, Display::Block);
    assert_eq!(style(h, "#f{display:block}", "s").display, Display::Inline);
}
