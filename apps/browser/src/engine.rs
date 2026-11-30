//! Pages through libs/web: HTML parsed into a DOM, the page's style sheets
//! (`<style>` and `<link rel=stylesheet>`, fetched) and images (JPEG, PNG,
//! GIF, BMP; from the network, files or `data:` URLs) loaded, laid out with Ochre's fonts and Thai word breaking, and painted
//! from the display list.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use gfx::{Canvas, Px, color};
use ui::{Style, fonts};
use web::DisplayItem;

/// At most this many style sheets and images are fetched for a page.
pub const MAX_SHEETS: usize = 8;
pub const MAX_IMAGES: usize = 24;
const MAX_RESOURCE: usize = 8 << 20;
/// Images larger than this (by the header) are not decoded at all.
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
/// Decoded images are scaled down to fit this box (the size used for layout
/// stays the image's own).
const KEEP_W: u32 = 1600;
const KEEP_H: u32 = 1600;
/// Pixels kept for all images of a page together (8 bytes each).
pub const PAGE_PIXELS: u64 = 12_000_000;

pub struct Image {
    pub src: String,
    /// The image's own size (CSS pixels for layout).
    pub w: i32,
    pub h: i32,
    /// The pixels kept, possibly scaled down: pw x ph.
    pub pw: i32,
    pub ph: i32,
    pub px: Vec<Px>,
}

/// A page ready for layout: its document lives in the script host, which
/// scripts change.
pub struct Page {
    pub script: web::ScriptHost,
    pub sheets: Vec<web::Stylesheet>,
    pub images: Vec<Image>,
    /// Links and resources resolve against this (the page URL or its `<base href>`).
    pub base: String,
    /// Image pixels this page may still keep.
    budget: u64,
}

/// Bytes of `url` (http, https, a file or a `data:` URL), at most MAX_RESOURCE.
pub fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    let data = if let Some((_, d)) = web::data_url(url) {
        d
    } else if let Some(p) = url.strip_prefix("file://").or(url.starts_with('/').then_some(url)) {
        rt::fs::read(p).ok()?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let r = rt::http::get(url).ok()?;
        if r.status != 200 {
            return None;
        }
        r.body
    } else {
        return None;
    };
    (data.len() <= MAX_RESOURCE).then_some(data)
}

impl Page {
    pub fn doc(&self) -> &web::Document {
        self.script.doc()
    }
}

/// Wall-clock time for scripts (Date.now).
pub fn now_ms() -> f64 {
    rt::time::now_ms() as f64
}

/// Hand script output to the log (the test suite reads it there).
pub fn drain_console(p: &mut Page) {
    for l in p.script.take_console() {
        rt::println!("browser: js: {}", l);
    }
}

/// An image decoded on a loader thread: its own size (for layout) and the
/// pixels kept (ARGB8), scaled down to at most KEEP_W x KEEP_H.
pub struct Decoded {
    pub w: u32,
    pub h: u32,
    pub pw: u32,
    pub ph: u32,
    pub px: Vec<u32>,
}

/// Decode and scale an image (on a loader thread). `Err` holds what to log
/// after the image's name.
pub fn decode_image(d: &[u8]) -> Result<Decoded, String> {
    match image::dimensions(d) {
        Some((w, h)) if u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS => {}
        Some((w, h)) => return Err(alloc::format!(" too large ({}x{})", w, h)),
        None => return Err(String::from(" not in a known format")),
    }
    let im = image::decode(d).map_err(|e| alloc::format!(": {}", e))?;
    let (w, h) = (im.width, im.height);
    // Keep at most what a screen shows.
    let f = (f64::from(KEEP_W) / f64::from(w)).min(f64::from(KEEP_H) / f64::from(h)).min(1.0);
    let (kw, kh) = (((f64::from(w) * f) as u32).max(1), ((f64::from(h) * f) as u32).max(1));
    let mut im = if (kw, kh) == (w, h) { im } else { im.scaled(kw, kh) };
    bleed_alpha(&mut im.pixels, kw as usize, kh as usize);
    Ok(Decoded { w, h, pw: kw, ph: kh, px: im.pixels })
}

/// How an image is named in the log.
pub fn shown_name(url: &str) -> &str {
    if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) { "data: URL" } else { url }
}

/// Build the page from its document: scripts run first (their sources and
/// the linked style sheets come from `texts`, fetched by the loader threads
/// before), then the style sheets are parsed. Images are added later, as
/// they arrive ([`Page::add_image`]).
pub fn prepare(html: &str, base: &str, viewport: (i32, i32), texts: &dyn Fn(&str) -> Option<String>) -> Page {
    let doc = web::parse_html(html, &web::Limits::default());
    let url = base.to_string();
    let base = doc.base_href().map(|b| crate::net::resolve(base, b)).unwrap_or_else(|| base.to_string());
    // Scripts run first: they may add style sheets and images.
    let mut script = web::ScriptHost::new(doc, &url, viewport, now_ms());
    let sbase = base.clone();
    script.run_scripts(&mut |src| {
        let u = crate::net::resolve(&sbase, src);
        let t = texts(&u);
        match &t {
            Some(_) => rt::println!("browser: script {}", u),
            None => rt::println!("browser: script not loaded {}", u),
        }
        t
    });
    let doc = script.doc();
    let mut sheets = Vec::new();
    for src in doc.style_sources().into_iter().take(MAX_SHEETS) {
        match src {
            web::StyleSource::Inline(css) => sheets.push(web::parse_stylesheet(&css)),
            web::StyleSource::Link(href) => {
                let u = crate::net::resolve(&base, &href);
                if let Some(css) = texts(&u) {
                    sheets.push(web::parse_stylesheet(&css));
                    rt::println!("browser: style sheet {}", u);
                }
            }
        }
    }
    let mut p = Page { script, sheets, images: Vec::new(), base, budget: PAGE_PIXELS };
    drain_console(&mut p);
    p
}

/// Images and linked style sheets the page names now (its scripts may have
/// added some) that are not in `known` (kind, key), within the page limits.
pub fn late_resources(p: &Page, known: &[(crate::loader::Kind, String)]) -> Vec<crate::loader::Resource> {
    use crate::loader::{Kind, Resource};
    let doc = p.script.doc();
    let mut out: Vec<Resource> = Vec::new();
    let count = |k: Kind, out: &[Resource]| known.iter().filter(|(kk, _)| *kk == k).count() + out.iter().filter(|r| r.kind == k).count();
    let have = |k: Kind, key: &str, out: &[Resource]| known.iter().any(|(kk, kv)| *kk == k && kv == key) || out.iter().any(|r| r.kind == k && r.key == key);
    for src in doc.style_sources() {
        if let web::StyleSource::Link(h) = src
            && !have(Kind::Sheet, &h, &out)
            && count(Kind::Sheet, &out) < MAX_SHEETS
        {
            out.push(Resource { url: crate::net::resolve(&p.base, &h), key: h, kind: Kind::Sheet });
        }
    }
    for src in doc.image_sources() {
        if !have(Kind::Image, &src, &out) && count(Kind::Image, &out) < MAX_IMAGES {
            let inline = src.get(..5).is_some_and(|x| x.eq_ignore_ascii_case("data:"));
            let url = if inline { src.clone() } else { crate::net::resolve(&p.base, &src) };
            out.push(Resource { url, key: src, kind: Kind::Image });
        }
    }
    out
}

impl Page {
    /// A style sheet that arrived after the page was shown (a script added it).
    pub fn add_sheet(&mut self, url: &str, css: &str) {
        if self.sheets.len() < MAX_SHEETS {
            self.sheets.push(web::parse_stylesheet(css));
            rt::println!("browser: style sheet {}", url);
        }
    }

    /// Keep an image that arrived (`key` as the document names it), while the
    /// page's image memory lasts. Returns whether it was kept.
    pub fn add_image(&mut self, key: &str, url: &str, d: Decoded) -> bool {
        let shown = shown_name(url);
        let need = u64::from(d.pw) * u64::from(d.ph);
        if need > self.budget || self.images.len() >= MAX_IMAGES || self.images.iter().any(|i| i.src == key) {
            rt::println!("browser: image {} skipped: page image memory used up", shown);
            return false;
        }
        self.budget -= need;
        let px = d.px.iter().map(|&p| color::argb8(p)).collect();
        self.images.push(Image { src: key.to_string(), w: d.w as i32, h: d.h as i32, pw: d.pw as i32, ph: d.ph as i32, px });
        rt::println!("browser: image {} ({}x{})", shown, d.w, d.h);
        true
    }
}

/// Fully transparent pixels take the colour (not the alpha) of an opaque
/// neighbour, so filtering while scaling blends edges towards the image's
/// colours instead of darkening them with transparent black.
fn bleed_alpha(px: &mut [u32], w: usize, h: usize) {
    if !px.iter().any(|&p| p >> 24 == 0) {
        return;
    }
    let src = px.to_vec();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if src[i] >> 24 != 0 {
                continue;
            }
            let near = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            if let Some(n) = near.into_iter().flatten().find(|&n| src[n] >> 24 != 0) {
                px[i] = src[n] & 0x00ff_ffff;
            }
        }
    }
}

fn style(bold: bool, mono: bool) -> Style {
    if mono {
        Style::Mono
    } else if bold {
        Style::Bold
    } else {
        Style::Regular
    }
}

/// Text measurement with the system's fonts (and the page's image sizes).
pub struct Measure<'a> {
    pub images: &'a [Image],
}

impl web::TextMeasure for Measure<'_> {
    fn width(&mut self, text: &str, px: f32, bold: bool, _italic: bool, mono: bool) -> i32 {
        fonts().measure(text, px, style(bold, mono))
    }
    fn line_height(&mut self, px: f32) -> i32 {
        fonts().line_height(px)
    }
    fn break_points(&mut self, text: &str, out: &mut Vec<usize>) {
        // Thai has no spaces between words: break at dictionary words.
        if text.chars().any(text::thai::is_thai) {
            out.extend(text::wordbreak::breaks(text, ui::dict()));
        } else {
            web::default_break_points(text, out);
        }
    }
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> {
        self.images.iter().find(|i| i.src == src).map(|i| (i.w, i.h))
    }
}

pub struct Laid {
    pub layout: web::Layout,
    pub items: Vec<DisplayItem>,
    /// Right edge of the widest item (wider than the view: scroll sideways).
    pub width: i32,
    /// The page canvas colour: the root or body background, which CSS spreads over
    /// the whole viewport (white when neither has one).
    pub canvas: Px,
    /// Element boxes for finding the element under the pointer.
    pub boxes: Vec<(web::dom::NodeId, web::Rect)>,
}

pub fn lay_out(p: &mut Page, width: i32) -> Laid {
    let mut m = Measure { images: &p.images };
    let layout = web::layout(p.script.doc(), &p.sheets, width, &mut m);
    let items = web::display_list(&layout);
    let canvas = canvas_color(&items, width).unwrap_or(color::rgb(255, 255, 255));
    let boxes = web::node_boxes(&layout);
    // Scripts can ask for element boxes (getBoundingClientRect).
    let d = p.script.dom();
    d.rects = boxes.iter().map(|(n, r)| (*n, (r.x, r.y, r.w, r.h))).collect();
    let width = items
        .iter()
        .map(|it| match it {
            DisplayItem::Rect { x, w, .. } | DisplayItem::Border { x, w, .. } | DisplayItem::Text { x, w, .. } | DisplayItem::Image { x, w, .. } => x + w,
            DisplayItem::Link { rect, .. } => rect.x + rect.w,
        })
        .max()
        .unwrap_or(0);
    Laid { layout, items, width, canvas, boxes }
}

/// The background of a box spanning the page's full width from the top: the
/// `<html>` or `<body>` background.
fn canvas_color(items: &[DisplayItem], width: i32) -> Option<Px> {
    items.iter().take(2).find_map(|it| match it {
        DisplayItem::Rect { x, y, w, color: col, .. } if *x <= 0 && *y <= 0 && *w >= width && col.a == 255 => Some(px_of(*col)),
        _ => None,
    })
}

fn px_of(c: web::Color) -> Px {
    color::alpha(color::rgb(c.r, c.g, c.b), c.a)
}

/// Paint the display list with the page's top left at (ox, oy), every
/// length (and font size) multiplied by `zoom`.
pub fn paint(c: &mut Canvas, l: &Laid, images: &[Image], ox: i32, oy: i32, zoom: f32, hover: Option<&str>) {
    // Nearest pixel (rounding half away from zero).
    let z = |v: i32| {
        let f = v as f32 * zoom;
        (if f < 0.0 { f - 0.5 } else { f + 0.5 }) as i32
    };
    let r = |x: i32, y: i32, w: i32, h: i32| abi::Rect::new(ox + z(x), oy + z(y), z(x + w) - z(x), z(y + h) - z(y));
    let clip = c.clip();
    for it in &l.items {
        match it {
            DisplayItem::Rect { x, y, w, h, color: col } => c.fill_rect(r(*x, *y, *w, *h), px_of(*col)),
            DisplayItem::Border { x, y, w, h, widths, colors } => {
                let b = r(*x, *y, *w, *h);
                let [t, rw, bw, lw] = widths.map(|v| if v > 0 { z(v).max(1) } else { 0 });
                c.fill_rect(abi::Rect::new(b.x, b.y, b.w, t), px_of(colors[0]));
                c.fill_rect(abi::Rect::new(b.right() - rw, b.y, rw, b.h), px_of(colors[1]));
                c.fill_rect(abi::Rect::new(b.x, b.bottom() - bw, b.w, bw), px_of(colors[2]));
                c.fill_rect(abi::Rect::new(b.x, b.y, lw, b.h), px_of(colors[3]));
            }
            DisplayItem::Text { x, y, w, h, text, px, bold, mono, color: col, underline, strike, .. } => {
                let b = r(*x, *y, *w, *h);
                if b.y > clip.bottom() || b.bottom() < clip.y {
                    continue;
                }
                let size = px * zoom;
                let st = style(*bold, *mono);
                let lh = fonts().line_height(size);
                let ty = b.y + (b.h - lh).max(0) / 2;
                let col = px_of(*col);
                fonts().draw(c, b.x, ty, text, size, st, col);
                if *underline {
                    c.hline(b.x, ty + lh - 2, b.w, col);
                }
                if *strike {
                    c.hline(b.x, ty + lh / 2, b.w, col);
                }
            }
            DisplayItem::Image { x, y, w, h, src } => {
                let b = r(*x, *y, *w, *h);
                match images.iter().find(|i| &i.src == src) {
                    Some(i) => c.blit_scaled(&i.px, i.pw, i.ph, b, true),
                    None => {
                        c.fill_rect(b, color::rgb(235, 235, 235));
                        c.rect(b, color::rgb(190, 190, 190));
                    }
                }
            }
            DisplayItem::Link { rect, href } => {
                if hover == Some(href.as_str()) {
                    let b = r(rect.x, rect.y, rect.w, rect.h);
                    c.fill_rect(abi::Rect::new(b.x, b.bottom() - 2, b.w, 2), color::alpha(color::rgb(30, 100, 220), 160));
                }
            }
        }
    }
}
