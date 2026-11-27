use web::Attr;
use web::html::tokenizer::{Tag, Token, tokenize};

fn start(name: &str, attrs: &[(&str, &str)], sc: bool) -> Token {
    Token::Start(Tag { name: name.into(), attrs: attrs.iter().map(|(n, v)| Attr { name: (*n).into(), value: (*v).into() }).collect(), self_closing: sc })
}

fn text(s: &str) -> Token {
    Token::Text(s.into())
}

/// The concatenated text of all character tokens.
fn chars(src: &str) -> String {
    tokenize(src)
        .into_iter()
        .filter_map(|t| match t {
            Token::Text(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn attributes_in_every_quoting_style() {
    let t = tokenize(r#"<a href="x y" title='it''s' data-n=5 checked CLASS=Big>"#);
    assert_eq!(t, vec![start("a", &[("href", "x y"), ("title", "it"), ("'s'", ""), ("data-n", "5"), ("checked", ""), ("class", "Big")], false)]);
    let t = tokenize("<img src = 'a.png'   alt=\"\">");
    assert_eq!(t, vec![start("img", &[("src", "a.png"), ("alt", "")], false)]);
}

#[test]
fn names_lowercased_and_duplicates_dropped() {
    let t = tokenize("<DIV ID=a id=b Id=c>");
    assert_eq!(t, vec![start("div", &[("id", "a")], false)]);
    assert_eq!(tokenize("</DIV foo=bar>"), vec![Token::End("div".into())]);
}

#[test]
fn self_closing() {
    assert_eq!(tokenize("<br/>"), vec![start("br", &[], true)]);
    assert_eq!(tokenize("<img src=x />"), vec![start("img", &[("src", "x")], true)]);
    // An unquoted value takes the slash.
    assert_eq!(tokenize("<a href=x/>"), vec![start("a", &[("href", "x/")], false)]);
    // A slash not before `>` is ignored.
    assert_eq!(tokenize("<a / b>"), vec![start("a", &[("b", "")], false)]);
}

#[test]
fn named_character_references() {
    assert_eq!(chars("&amp;&lt;&gt;&quot;&apos;&nbsp;&copy;&reg;&hellip;&mdash;&ndash;"), "&<>\"'\u{a0}©®…—–");
    assert_eq!(chars("&lsquo;&rsquo;&ldquo;&rdquo;&bull;&middot;&times;&divide;&euro;&laquo;&raquo;&deg;&trade;"), "‘’“”•·×÷€«»°™");
    // Legacy names work without the semicolon; others do not.
    assert_eq!(chars("&copy 2024 &amp co"), "© 2024 & co");
    assert_eq!(chars("&hellip and"), "&hellip and");
    // Unknown names stay as written.
    assert_eq!(chars("&notareal; &; & x &&"), "&notareal; &; & x &&");
    // Longest match: `&notin;` is not known here, `&not` is not either.
    assert_eq!(chars("&ampx"), "&x");
}

#[test]
fn numeric_character_references() {
    assert_eq!(chars("&#65;&#x42;&#X43;&#100"), "ABCd");
    // Replacements: NUL, surrogates and out of range give U+FFFD.
    assert_eq!(chars("&#0;"), "\u{FFFD}");
    assert_eq!(chars("&#xD800;"), "\u{FFFD}");
    assert_eq!(chars("&#xDFFF;"), "\u{FFFD}");
    assert_eq!(chars("&#x110000;"), "\u{FFFD}");
    assert_eq!(chars("&#99999999999999999999999;"), "\u{FFFD}");
    assert_eq!(chars("&#xFFFFFFFFFFFFFFFFFF;"), "\u{FFFD}");
    // C1 controls map through windows-1252.
    assert_eq!(chars("&#128;&#x99;&#x81;"), "€™\u{81}");
    // No digits: not a reference.
    assert_eq!(chars("&#; &#x; &#xg;"), "&#; &#x; &#xg;");
}

#[test]
fn character_references_in_attributes() {
    let t = tokenize(r#"<a href="?a=1&copy=2&amp;b&copyx" title='&copy;&#169;' x=&lt;>"#);
    assert_eq!(t, vec![start("a", &[("href", "?a=1&copy=2&b&copyx"), ("title", "©©"), ("x", "<")], false)]);
}

#[test]
fn comments() {
    assert_eq!(tokenize("<!-- a -- b -->"), vec![Token::Comment(" a -- b ".into())]);
    assert_eq!(tokenize("<!---->"), vec![Token::Comment("".into())]);
    assert_eq!(tokenize("<!-->x"), vec![Token::Comment("".into()), text("x")]);
    assert_eq!(tokenize("<!--->x"), vec![Token::Comment("".into()), text("x")]);
    assert_eq!(tokenize("<!-- x --!>y"), vec![Token::Comment(" x ".into()), text("y")]);
    assert_eq!(tokenize("<?php echo 1 ?>z"), vec![Token::Comment("?php echo 1 ?".into()), text("z")]);
    assert_eq!(tokenize("<!x>"), vec![Token::Comment("x".into())]);
    assert_eq!(tokenize("</ x>"), vec![Token::Comment(" x".into())]);
    assert_eq!(tokenize("</>a"), vec![text("a")]);
}

#[test]
fn unterminated_constructs_end_cleanly() {
    assert_eq!(tokenize("<!-- never ends"), vec![Token::Comment(" never ends".into())]);
    assert_eq!(tokenize("a<div class=\"x"), vec![text("a")]);
    assert_eq!(tokenize("a<div class='x"), vec![text("a")]);
    assert_eq!(tokenize("<div class=x"), vec![]);
    assert_eq!(tokenize("<div"), vec![]);
    assert_eq!(tokenize("text<"), vec![text("text<")]);
    assert_eq!(tokenize("text</"), vec![text("text</")]);
    assert_eq!(tokenize("<!DOCTYPE"), vec![Token::Doctype("".into())]);
    assert_eq!(tokenize("<title>abc"), vec![start("title", &[], false), text("abc")]);
}

#[test]
fn doctype() {
    assert_eq!(tokenize("<!DOCTYPE html>"), vec![Token::Doctype("html".into())]);
    assert_eq!(
        tokenize(r#"<!doctype HTML PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd">x"#),
        vec![Token::Doctype("html".into()), text("x")]
    );
    assert_eq!(tokenize("<!DOCTYPE>"), vec![Token::Doctype("".into())]);
}

#[test]
fn rcdata_and_rawtext() {
    assert_eq!(tokenize("<title>a<b>&amp;</title>"), vec![start("title", &[], false), text("a<b>&"), Token::End("title".into())]);
    assert_eq!(tokenize("<style>a</b>&amp;</style>"), vec![start("style", &[], false), text("a</b>&amp;"), Token::End("style".into())]);
    let s = tokenize(r#"<script>if (a < b) x = "</scr" + "ipt>";</SCRIPT>"#);
    assert_eq!(s[1], text(r#"if (a < b) x = "</scr" + "ipt>";"#));
    assert_eq!(s[2], Token::End("script".into()));
    // `</titlex>` is not the end tag.
    assert_eq!(tokenize("<title>a</titlex>b</title>")[1], text("a</titlex>b"));
    assert_eq!(tokenize("<textarea><p>x</p></textarea>")[1], text("<p>x</p>"));
}

#[test]
fn newlines_and_nul() {
    assert_eq!(chars("a\r\nb\rc\nd"), "a\nb\nc\nd");
    assert_eq!(chars("a\0b"), "ab");
    assert_eq!(chars("<style>\0</style>"), "\u{FFFD}");
    assert_eq!(tokenize("<a b=\"\0\">"), vec![start("a", &[("b", "\u{FFFD}")], false)]);
}

#[test]
fn lone_less_than_is_text() {
    assert_eq!(chars("1 < 2 <3 <= 4"), "1 < 2 <3 <= 4");
    assert_eq!(chars("a <-- b"), "a <-- b");
}

#[test]
fn attribute_limit() {
    let mut s = String::from("<p");
    for i in 0..1000 {
        s.push_str(&format!(" a{i}=v"));
    }
    s.push('>');
    let d = web::parse_html(&s, &web::Limits::default());
    let p = d.find("p").unwrap();
    assert_eq!(d.attrs(p).len(), web::Limits::default().max_attrs);
}
