use web::Color;
use web::css::tokenizer::tokenize;
use web::css::values::{attr_color, parse_color};

fn c(s: &str) -> Option<Color> {
    parse_color(&tokenize(s))
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Option<Color> {
    Some(Color { r, g, b, a })
}

#[test]
fn named() {
    assert_eq!(c("red"), rgba(255, 0, 0, 255));
    assert_eq!(c("RebeccaPurple"), rgba(0x66, 0x33, 0x99, 255));
    assert_eq!(c("transparent"), rgba(0, 0, 0, 0));
    assert_eq!(c("grey"), c("gray"));
    assert_eq!(c("lightgoldenrodyellow"), rgba(0xfa, 0xfa, 0xd2, 255));
    assert_eq!(c("notacolor"), None);
}

#[test]
fn hex() {
    assert_eq!(c("#f00"), rgba(255, 0, 0, 255));
    assert_eq!(c("#f008"), rgba(255, 0, 0, 0x88));
    assert_eq!(c("#12ab34"), rgba(0x12, 0xab, 0x34, 255));
    assert_eq!(c("#12AB3480"), rgba(0x12, 0xab, 0x34, 0x80));
    for bad in ["#", "#1", "#12", "#12345", "#1234567", "#123456789", "#ggg", "#12345g"] {
        assert_eq!(c(bad), None, "{bad}");
    }
}

#[test]
fn rgb_functions() {
    assert_eq!(c("rgb(1, 2, 3)"), rgba(1, 2, 3, 255));
    assert_eq!(c("rgba(1,2,3,0.5)"), rgba(1, 2, 3, 128));
    assert_eq!(c("rgb(100%, 50%, 0%)"), rgba(255, 128, 0, 255));
    assert_eq!(c("rgb(1 2 3)"), rgba(1, 2, 3, 255));
    assert_eq!(c("rgb(1 2 3 / 25%)"), rgba(1, 2, 3, 64));
    assert_eq!(c("rgba(1 2 3 / .5)"), rgba(1, 2, 3, 128));
    assert_eq!(c("RGB(300, -5, 255)"), rgba(255, 0, 255, 255));
    assert_eq!(c("rgb(1,2,3,7)"), rgba(1, 2, 3, 255));
    assert_eq!(c("rgb(none 2 3)"), rgba(0, 2, 3, 255));
    assert_eq!(c("rgb(1e308, 1e308, 1e308)"), rgba(255, 255, 255, 255));
}

#[test]
fn invalid_rgb() {
    for bad in [
        "rgb(999,-5,nan)",
        "rgb(1,2)",
        "rgb(1,2,3,4,5)",
        "rgb(1 2 3 4)",
        "rgb(1, 2 3)",
        "rgb(1,2,3 / 1)",
        "rgb(10%, 2, 3)",
        "rgb(,1,2,3)",
        "rgb(1,2,3,)",
        "rgb(1px,2,3)",
        "rgb(calc(1),2,3)",
        "rgb(1,2,3",
        "rgb()",
        "foo(1,2,3)",
        "rgb(1 / 2 3)",
        "rgb(none, 2, 3)",
    ] {
        assert_eq!(c(bad), None, "{bad}");
    }
}

#[test]
fn hsl_functions() {
    assert_eq!(c("hsl(0, 100%, 50%)"), rgba(255, 0, 0, 255));
    assert_eq!(c("hsl(120deg 100% 25%)"), rgba(0, 128, 0, 255));
    assert_eq!(c("hsl(240, 100%, 50%)"), rgba(0, 0, 255, 255));
    assert_eq!(c("hsla(0, 0%, 100%, 0.5)"), rgba(255, 255, 255, 128));
    assert_eq!(c("hsl(0.5turn 100% 50%)"), rgba(0, 255, 255, 255));
    assert_eq!(c("hsl(-120, 100%, 50%)"), rgba(0, 0, 255, 255));
    assert_eq!(c("hsl(480 100% 50% / 0)"), rgba(0, 255, 0, 0));
    assert_eq!(c("hsl(60 100 50)"), rgba(255, 255, 0, 255));
    // Huge hues do not break anything.
    assert!(c("hsl(1e308deg, 50%, 50%)").is_some());
    assert!(c("hsl(-1e308, 50%, 50%)").is_some());
    assert_eq!(c("hsl(0, 100, 50)"), None, "legacy syntax needs percentages");
    assert_eq!(c("hsl(0px, 100%, 50%)"), None);
    assert_eq!(c("hsl(nan, 100%, 50%)"), None);
}

#[test]
fn legacy_attribute_colors() {
    assert_eq!(attr_color("#FF0000"), Some(Color::rgb(255, 0, 0)));
    assert_eq!(attr_color("ff0000"), Some(Color::rgb(255, 0, 0)));
    assert_eq!(attr_color(" Navy "), Some(Color::rgb(0, 0, 128)));
    assert_eq!(attr_color("bogus"), None);
}

#[test]
fn argb() {
    assert_eq!(Color { r: 1, g: 2, b: 3, a: 4 }.to_argb(), 0x04010203);
}
