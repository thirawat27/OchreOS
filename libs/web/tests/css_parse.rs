use web::css::props::{Prop, Value};
use web::css::tokenizer::{Tok, tokenize};
use web::css::values::{Color, Len};
use web::css::{MediaCond, parse_declarations, parse_stylesheet};

fn decl(css: &str, p: Prop) -> Option<Value> {
    parse_declarations(css).into_iter().rev().find(|d| d.prop == p).map(|d| d.value)
}

#[test]
fn tokens() {
    use Tok::*;
    let t = tokenize("a-b f( @media #id #1x 'q\\'s' \"d\" 12 -3.5 +.5e2 50% 10px 1e3em , : ; [ ] { } ( ) ~ /* c */ <!-- -->");
    let t: Vec<_> = t.into_iter().filter(|x| *x != Ws).collect();
    assert_eq!(
        t,
        vec![
            Ident("a-b".into()),
            Function("f".into()),
            AtKeyword("media".into()),
            Hash("id".into(), true),
            Hash("1x".into(), false),
            Str("q's".into()),
            Str("d".into()),
            Number(12.0, true),
            Number(-3.5, false),
            Number(50.0, false),
            Percentage(50.0),
            Dimension(10.0, "px".into()),
            Dimension(1000.0, "em".into()),
            Comma,
            Colon,
            Semicolon,
            LBracket,
            RBracket,
            LBrace,
            RBrace,
            LParen,
            RParen,
            Delim('~'),
            Cdo,
            Cdc,
        ]
    );
}

#[test]
fn escapes_urls_and_bad_tokens() {
    assert_eq!(tokenize("\\41 x"), vec![Tok::Ident("Ax".into())]);
    assert_eq!(tokenize("\\0"), vec![Tok::Ident("\u{FFFD}".into())]);
    assert_eq!(tokenize("\\110000"), vec![Tok::Ident("\u{FFFD}".into())]);
    assert_eq!(tokenize("url( a.png )"), vec![Tok::Url("a.png".into())]);
    assert_eq!(tokenize("url(\"a b.png\")"), vec![Tok::Function("url".into()), Tok::Str("a b.png".into()), Tok::RParen]);
    assert_eq!(tokenize("url(a b)"), vec![Tok::BadUrl]);
    assert_eq!(tokenize("url(a(b)x"), vec![Tok::BadUrl, Tok::Ident("x".into())]);
    assert_eq!(tokenize("'abc\ndef'")[0], Tok::BadStr);
    assert_eq!(tokenize("'never closed"), vec![Tok::Str("never closed".into())]);
    assert_eq!(tokenize("/* never closed"), vec![]);
    assert_eq!(tokenize("1e999px"), vec![Tok::Dimension(f64::INFINITY, "px".into())]);
}

#[test]
fn rules_and_selectors() {
    let s = parse_stylesheet("a{color:red} b , i > u{color:blue;} ");
    assert_eq!(s.rules.len(), 2);
    assert_eq!(s.rules[1].selectors.len(), 2);
    assert_eq!(s.rules[0].decls[0].value, Value::Color(Color::rgb(255, 0, 0)));
}

#[test]
fn error_recovery_in_declarations() {
    let s = parse_stylesheet("p{color:red;;foo:bar;color:;width:10px 20px;height:5qq;margin-top:4px;bogus;} q{color:blue}");
    assert_eq!(s.rules.len(), 2);
    let props: Vec<_> = s.rules[0].decls.iter().map(|d| d.prop).collect();
    assert_eq!(props, vec![Prop::Color, Prop::MarginTop]);
    // A `}` inside a function belongs to it.
    let s = parse_stylesheet("p{color:rgb(1,2,}3);width:1px} q{color:red}");
    assert_eq!(s.rules.len(), 2);
    assert_eq!(s.rules[0].decls.iter().map(|d| d.prop).collect::<Vec<_>>(), vec![Prop::Width]);
    // Custom properties and nested rules are skipped without losing the rest.
    let s = parse_stylesheet("p{--x: {a b}; &:hover{color:red} color: green; @media print{} width:3px}");
    assert_eq!(s.rules[0].decls.iter().map(|d| d.prop).collect::<Vec<_>>(), vec![Prop::Color, Prop::Width]);
}

#[test]
fn error_recovery_in_rules() {
    // Invalid selectors drop their rule only.
    let s = parse_stylesheet("p..x{color:red} q:unknown-thing{color:red} ::nope{color:red} r{color:blue}");
    assert_eq!(s.rules.len(), 1);
    // Unknown at-rules with blocks are skipped whole.
    let s = parse_stylesheet("@font-face{src:url(x)} @keyframes k{from{color:red}to{color:blue}} @unknown a{b{c}} p{color:red}");
    assert_eq!(s.rules.len(), 1);
    // Statement at-rules.
    let s = parse_stylesheet("@charset \"utf-8\"; @import url(a.css); @import 'b.css' screen; p{color:red}");
    assert_eq!(s.imports, vec!["a.css".to_string(), "b.css".to_string()]);
    assert_eq!(s.rules.len(), 1);
    // Unterminated rule keeps what was parsed; a prelude without a block is dropped.
    assert_eq!(parse_stylesheet("p{color:red").rules.len(), 1);
    assert_eq!(parse_stylesheet("p color red").rules.len(), 0);
    // Stray closers and CDO/CDC.
    let s = parse_stylesheet("<!-- p{color:red} --> ) q{color:blue}");
    assert_eq!(s.rules.len(), 1);
    // Empty blocks give no rule.
    assert_eq!(parse_stylesheet("p{} q{;}").rules.len(), 0);
}

#[test]
fn important() {
    let d = parse_declarations("color: red !important; width: 1px ! important; height: 2px !imp");
    assert!(d[0].important);
    assert!(d[1].important);
    assert_eq!(d.len(), 2, "a bad !word makes the declaration invalid");
}

#[test]
fn media_queries() {
    let s = parse_stylesheet(
        "@media screen and (max-width: 600px) { a{color:red} } @media print { b{color:red} } @media (min-width:800px), print { c{color:red} } \
         @media not print { d{color:red} } @media (orientation: portrait) { e{color:red} } @media all and (min-width: 40em) { f{color:red} } \
         @media screen { @media (max-width: 100px) { g{color:red} } } @media (width >= 500px) { h{color:red} } @media (400px < width) { i{color:red} } \
         @media (unknown-feature) { j{color:red} } @media bogus-type { k{color:red} } @supports (display:flex) { l{color:red} }",
    );
    let at = |w: f32| -> String {
        s.rules.iter().filter(|r| s.media_matches(r.media, w, 768.0)).map(|r| r.selectors[0].parts[0].tag.clone().unwrap()).collect::<Vec<_>>().concat()
    };
    assert_eq!(at(500.0), "adhil");
    assert_eq!(at(900.0), "cdfhil");
    assert_eq!(at(80.0), "adgl");
    assert!(matches!(s.media[0].queries[0].conds[0], MediaCond::MaxWidth(v) if v == 600.0));
}

#[test]
fn shorthands() {
    let d = parse_declarations("margin: 1px 2px 3px");
    let v: Vec<_> = d.iter().map(|d| (d.prop, d.value.clone())).collect();
    assert_eq!(
        v,
        vec![
            (Prop::MarginTop, Value::Len(Len::Px(1.0))),
            (Prop::MarginRight, Value::Len(Len::Px(2.0))),
            (Prop::MarginBottom, Value::Len(Len::Px(3.0))),
            (Prop::MarginLeft, Value::Len(Len::Px(2.0))),
        ]
    );
    assert_eq!(decl("padding: 4px 5%", Prop::PaddingLeft), Some(Value::Len(Len::Pct(5.0))));
    assert_eq!(decl("margin: auto", Prop::MarginLeft), Some(Value::Len(Len::Auto)));
    assert_eq!(decl("padding: -1px", Prop::PaddingLeft), None);
    assert_eq!(decl("margin: 1px 2px 3px 4px 5px", Prop::MarginTop), None);
    assert_eq!(decl("border: 2px solid #f00", Prop::BorderLeftColor), Some(Value::Color(Color::rgb(255, 0, 0))));
    assert_eq!(decl("border: solid", Prop::BorderTopWidth), Some(Value::Len(Len::Px(3.0))));
    assert_eq!(decl("border: thin dotted", Prop::BorderTopColor), Some(Value::CurrentColor));
    assert_eq!(decl("border-top: 1px dashed blue", Prop::BorderBottomStyle), None);
    assert_eq!(decl("border-width: thick 0", Prop::BorderRightWidth), Some(Value::Len(Len::Px(0.0))));
    assert_eq!(decl("border: 1px solid red blue", Prop::BorderTopColor), None);
    assert_eq!(decl("background: url(x.png) no-repeat #abc", Prop::BackgroundColor), Some(Value::Color(Color::rgb(0xaa, 0xbb, 0xcc))));
    assert_eq!(decl("background: url(x.png)", Prop::BackgroundColor), Some(Value::Color(Color::TRANSPARENT)));
    assert_eq!(decl("font: italic bold 12px/30px Georgia, serif", Prop::LineHeight), Some(Value::Len(Len::Px(30.0))));
    assert_eq!(decl("font: italic bold 12px/30px Georgia, serif", Prop::FontStyle), Some(Value::Kw("italic")));
    assert_eq!(decl("font: 13px monospace", Prop::FontFamily), Some(Value::Mono(true)));
    assert_eq!(decl("font: 2em / 1.5 \"Fira Code\"", Prop::LineHeight), Some(Value::Num(1.5)));
    assert_eq!(decl("font: bold", Prop::FontWeight), None);
    assert_eq!(decl("flex: 1", Prop::FlexGrow), Some(Value::Num(1.0)));
    assert_eq!(decl("flex: none", Prop::FlexShrink), Some(Value::Num(0.0)));
    assert_eq!(decl("flex: 2 3 10px", Prop::FlexBasis), Some(Value::Len(Len::Px(10.0))));
    assert_eq!(decl("flex: 1 1 1 1", Prop::FlexGrow), None);
    assert_eq!(decl("list-style: square inside", Prop::ListStyleType), Some(Value::Kw("square")));
    assert_eq!(decl("gap: 4px 8px", Prop::ColumnGap), Some(Value::Len(Len::Px(8.0))));
}

#[test]
fn longhand_values() {
    assert_eq!(decl("width: 50%", Prop::Width), Some(Value::Len(Len::Pct(50.0))));
    assert_eq!(decl("width: -5px", Prop::Width), None);
    assert_eq!(decl("width: 10", Prop::Width), None);
    assert_eq!(decl("width: 0", Prop::Width), Some(Value::Len(Len::Px(0.0))));
    assert_eq!(decl("width: calc(100% - 10px)", Prop::Width), None);
    assert_eq!(decl("width: 2in", Prop::Width), Some(Value::Len(Len::Px(192.0))));
    assert_eq!(decl("width: 12pt", Prop::Width), Some(Value::Len(Len::Px(16.0))));
    assert_eq!(decl("max-width: none", Prop::MaxWidth), Some(Value::Len(Len::None)));
    assert_eq!(decl("display: INLINE-block", Prop::Display), Some(Value::Kw("inline-block")));
    assert_eq!(decl("display: inline flex", Prop::Display), Some(Value::Kw("inline-flex")));
    assert_eq!(decl("display: bogus", Prop::Display), None);
    assert_eq!(decl("font-weight: 650", Prop::FontWeight), Some(Value::Weight(650)));
    assert_eq!(decl("font-weight: 1001", Prop::FontWeight), None);
    assert_eq!(decl("font-size: large", Prop::FontSize), Some(Value::Len(Len::Px(18.0))));
    assert_eq!(decl("line-height: 1.5", Prop::LineHeight), Some(Value::Num(1.5)));
    assert_eq!(decl("line-height: -1", Prop::LineHeight), None);
    assert_eq!(decl("text-decoration: underline red", Prop::TextDecoration), Some(Value::Kw("underline")));
    assert_eq!(decl("text-align: -webkit-center", Prop::TextAlign), Some(Value::Kw("center")));
    assert_eq!(decl("color: inherit", Prop::Color), Some(Value::Inherit));
    assert_eq!(decl("margin: initial", Prop::MarginBottom), Some(Value::Initial));
    assert_eq!(decl("font-family: Arial, monospace", Prop::FontFamily), Some(Value::Mono(false)));
    assert_eq!(decl("font-family: 'My Web Font', monospace", Prop::FontFamily), Some(Value::Mono(true)));
    assert_eq!(decl("font-family: ui-monospace, Menlo", Prop::FontFamily), Some(Value::Mono(true)));
    assert_eq!(decl("color: currentColor", Prop::Color), Some(Value::CurrentColor));
    assert_eq!(decl("white-space: pre-wrap", Prop::WhiteSpace), Some(Value::Kw("pre-wrap")));
}

#[test]
fn huge_numbers_are_clamped() {
    assert_eq!(decl("width: 1e308px", Prop::Width), Some(Value::Len(Len::Px(1.0e7))));
    assert_eq!(decl("margin-left: -1e308px", Prop::MarginLeft), Some(Value::Len(Len::Px(-1.0e7))));
    assert_eq!(decl("width: 1e999px", Prop::Width), Some(Value::Len(Len::Px(1.0e7))));
    assert_eq!(decl("width: 1e999%", Prop::Width), Some(Value::Len(Len::Pct(1.0e7))));
    assert_eq!(decl("font-weight: 1e400", Prop::FontWeight), None);
}

#[test]
fn rule_limits() {
    let mut css = String::new();
    for i in 0..30_000 {
        css.push_str(&format!(".c{i}{{color:red}}"));
    }
    let s = parse_stylesheet(&css);
    assert_eq!(s.rules.len(), web::Limits::default().max_css_rules);
    let long = format!("{}{{color:red}} p{{color:red}}", vec!["a"; 40].join(" "));
    assert_eq!(parse_stylesheet(&long).rules.len(), 1, "a 40-part selector is over the limit");
    let ok = format!("{}{{color:red}}", vec!["a"; 32].join(" > "));
    assert_eq!(parse_stylesheet(&ok).rules.len(), 1);
}
