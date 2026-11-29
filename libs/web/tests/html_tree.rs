mod common;
use common::*;
use web::StyleSource;

#[test]
fn implied_html_head_body() {
    assert_eq!(doc("").serialize(0), "<html><head></head><body></body></html>");
    assert_eq!(doc("hi").serialize(0), "<html><head></head><body>hi</body></html>");
    assert_eq!(doc("<!DOCTYPE html><title>t</title>x").serialize(0), "<!DOCTYPE html><html><head><title>t</title></head><body>x</body></html>");
    assert_eq!(doc("<html><body><p>a</p></body></html>").serialize(0), "<html><head></head><body><p>a</p></body></html>");
    // Content after </body> and </html> still goes in the body.
    assert_eq!(body("<body>a</body>b</html>c"), "abc");
}

#[test]
fn head_elements() {
    let d = doc(
        "<title> The  title </title><link rel=stylesheet href=a.css><style>p{}</style><meta charset=utf-8><p>x<style>q{}</style><link rel='alternate stylesheet' href=b.css><link rel=STYLESHEET href=' c.css '>",
    );
    assert_eq!(d.title().as_deref(), Some("The title"));
    let head = d.head().unwrap();
    assert_eq!(d.serialize(head), "<title> The  title </title><link rel=\"stylesheet\" href=\"a.css\"><style>p{}</style><meta charset=\"utf-8\">");
    assert_eq!(
        d.style_sources(),
        vec![StyleSource::Link("a.css".into()), StyleSource::Inline("p{}".into()), StyleSource::Inline("q{}".into()), StyleSource::Link("c.css".into())]
    );
    assert_eq!(d.stylesheet_links(), vec!["a.css".to_string(), "c.css".to_string()]);
    assert_eq!(doc("<p>no title").title(), None);
}

#[test]
fn unclosed_p_li_dt_dd() {
    assert_eq!(body("<p>a<p>b"), "<p>a</p><p>b</p>");
    assert_eq!(body("<ul><li>a<li>b</ul>"), "<ul><li>a</li><li>b</li></ul>");
    assert_eq!(body("<ul><li>a<ul><li>b</ul><li>c</ul>"), "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>");
    assert_eq!(body("<dl><dt>a<dd>b<dt>c</dl>"), "<dl><dt>a</dt><dd>b</dd><dt>c</dt></dl>");
    assert_eq!(body("<p>a<div>b</div>"), "<p>a</p><div>b</div>");
    assert_eq!(body("<p>a<ul><li>x</ul>"), "<p>a</p><ul><li>x</li></ul>");
    assert_eq!(body("<h1>a<h2>b"), "<h1>a</h1><h2>b</h2>");
    assert_eq!(body("<select><option>a<option>b</select>"), "<select><option>a</option><option>b</option></select>");
    // `<p>` inside a button stays inside it.
    assert_eq!(body("<button><p>a</button>b"), "<button><p>a</p></button>b");
}

#[test]
fn misnested_formatting() {
    assert_eq!(body("<b><i>x</b>y</i>"), "<b><i>x</i></b><i>y</i>");
    assert_eq!(body("<b>1<p>2</b>3</p>"), "<b>1</b><p><b>2</b>3</p>");
    assert_eq!(body("<a href=1>x<a href=2>y"), "<a href=\"1\">x</a><a href=\"2\">y</a>");
    assert_eq!(body("<p><b>bold<p>still"), "<p><b>bold</b></p><p><b>still</b></p>");
    assert_eq!(body("<i>a<div>b</i>c</div>"), "<i>a</i><div><i>b</i>c</div>");
}

#[test]
fn stray_end_tags_are_ignored() {
    assert_eq!(body("</div>stray</span></td></tr>"), "stray");
    assert_eq!(body("<div>a</span>b</div>"), "<div>ab</div>");
    assert_eq!(body("<p>x</p></p>"), "<p>x</p><p></p>");
    assert_eq!(body("a</br>b"), "a<br>b");
    assert_eq!(body("<div><span>a</div>b"), "<div><span>a</span></div>b");
}

#[test]
fn void_elements() {
    assert_eq!(body("<br><img src=a><hr><input type=text>x"), "<br><img src=\"a\"><hr><input type=\"text\">x");
    assert_eq!(body("<p>a<hr>b"), "<p>a</p><hr>b");
    assert_eq!(body("<image src=x>"), "<img src=\"x\">");
    // A self-closing non-void element is a start tag.
    assert_eq!(body("<div/>x"), "<div>x</div>");
    // ... except in SVG.
    assert_eq!(body("<svg><path/><circle/></svg>x"), "<svg><path></path><circle></circle></svg>x");
}

#[test]
fn tables() {
    assert_eq!(body("<table><tr><td>a<td>b<tr><td>c</table>"), "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></tbody></table>");
    assert_eq!(body("<table><thead><tr><th>h<tbody><tr><td>d</table>"), "<table><thead><tr><th>h</th></tr></thead><tbody><tr><td>d</td></tr></tbody></table>");
    assert_eq!(body("<table><td>x</table>"), "<table><tbody><tr><td>x</td></tr></tbody></table>");
    assert_eq!(body("<table><caption>c<tr><td>x</table>"), "<table><caption>c</caption><tbody><tr><td>x</td></tr></tbody></table>");
    // Text and other elements in table context are moved before the table.
    assert_eq!(body("<table>x<tr><td>a</td></tr></table>"), "x<table><tbody><tr><td>a</td></tr></tbody></table>");
    assert_eq!(body("<table><div>d</div><tr><td>a</table>"), "<div>d</div><table><tbody><tr><td>a</td></tr></tbody></table>");
    // Nested tables in cells.
    assert_eq!(
        body("<table><tr><td><table><tr><td>in</table>out</table>"),
        "<table><tbody><tr><td><table><tbody><tr><td>in</td></tr></tbody></table>out</td></tr></tbody></table>"
    );
    // A cell closes open formatting inside it.
    assert_eq!(body("<table><tr><td><b>x<td>y</table>"), "<table><tbody><tr><td><b>x</b></td><td>y</td></tr></tbody></table>");
    // Cells outside a table are ignored.
    assert_eq!(body("<td>a</td><tr>b"), "ab");
    assert_eq!(
        body("<table><colgroup><col width=10><tr><td>a</table>"),
        "<table><colgroup><col width=\"10\"></colgroup><tbody><tr><td>a</td></tr></tbody></table>"
    );
}

#[test]
fn scripts_are_kept_not_run() {
    let d = doc("<script>document.write('<b>x</b>')</script><p>y");
    let s = d.find("script").unwrap();
    assert_eq!(d.text_content(s), "document.write('<b>x</b>')");
    assert!(d.find("b").is_none());
    assert_eq!(d.serialize(d.body().unwrap()), "<p>y</p>");
}

#[test]
fn pre_and_textarea_drop_leading_newline() {
    assert_eq!(body("<pre>\nfoo\n</pre>"), "<pre>foo\n</pre>");
    assert_eq!(body("<textarea>\nx</textarea>"), "<textarea>x</textarea>");
}

#[test]
fn html_and_body_attributes_merge() {
    let d = doc("<html lang=en><body class=a><body id=b class=c><html dir=rtl>");
    let b = d.body().unwrap();
    assert_eq!(d.attr(b, "class"), Some("a"));
    assert_eq!(d.attr(b, "id"), Some("b"));
    let h = d.html().unwrap();
    assert_eq!(d.attr(h, "lang"), Some("en"));
    assert_eq!(d.attr(h, "dir"), Some("rtl"));
}

#[test]
fn image_sources_and_base() {
    let d = doc("<base href='http://e/'><img src=a.png><p><img src=' b.png '><img alt=x></p>");
    assert_eq!(d.image_sources(), vec!["a.png".to_string(), "b.png".to_string()]);
    assert_eq!(d.base_href(), Some("http://e/"));
}

#[test]
fn comments_kept_in_place() {
    assert_eq!(doc("<!--a--><p>x<!--b-->").serialize(0), "<!--a--><html><head></head><body><p>x<!--b--></p></body></html>");
}

#[test]
fn character_references_in_text() {
    assert_eq!(doc("<p>Tom &amp; Jerry&nbsp;&copy;").text_content(0), "Tom & Jerry\u{a0}©");
}

#[test]
fn script_sources_lists_classic_external_scripts() {
    let d = common::doc(
        r#"<script src=" a.js "></script><script>inline()</script><script type="module" src="m.js"></script>
           <script type="text/javascript" src="b.js"></script><script type="application/json" src="data.json"></script>"#,
    );
    assert_eq!(d.script_sources(), vec!["a.js".to_string(), "b.js".to_string()]);
}
