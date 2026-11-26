//! Music: plays WAV files (PCM 8/16/24-bit, mono or stereo, any sample
//! rate) with play/pause, stop, seek and a live level meter. Playback runs
//! on a second thread that feeds the kernel mixer.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use abi::{Event, Rect, ev, key};
use ui::{Button, Icon, Slider, Style, Window, color, dialog, tr};

rt::entry!(main);

struct Wav {
    rate: u32,
    channels: u32,
    /// Interleaved i16 samples.
    samples: Vec<i16>,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn parse_wav(d: &[u8]) -> Result<Wav, String> {
    if d.len() < 12 || &d[0..4] != b"RIFF" || &d[8..12] != b"WAVE" {
        return Err(tr("Not a WAV file"));
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while pos + 8 <= d.len() {
        let id = &d[pos..pos + 4];
        let len = u32le(d, pos + 4) as usize;
        let body = pos + 8;
        let end = (body + len).min(d.len());
        if id == b"fmt " && len >= 16 {
            fmt = Some((u16le(d, body), u16le(d, body + 2), u32le(d, body + 4), u16le(d, body + 14)));
        } else if id == b"data" {
            let (format, ch, rate, bits) = fmt.ok_or_else(|| tr("Damaged WAV file"))?;
            // 1 = PCM, 0xFFFE = extensible (assume PCM sub-format)
            if format != 1 && format != 0xfffe {
                return Err(tr("Only PCM WAV files are supported"));
            }
            if ch == 0 || ch > 2 {
                return Err(tr("Only mono and stereo files are supported"));
            }
            let data = &d[body..end];
            let samples: Vec<i16> = match bits {
                8 => data.iter().map(|&b| ((b as i16) - 128) << 8).collect(),
                16 => data.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect(),
                24 => data.as_chunks::<3>().0.iter().map(|c| i16::from_le_bytes([c[1], c[2]])).collect(),
                32 => data.as_chunks::<4>().0.iter().map(|c| i16::from_le_bytes([c[2], c[3]])).collect(),
                _ => return Err(tr("Unsupported sample format")),
            };
            return Ok(Wav { rate, channels: ch as u32, samples });
        }
        pos = body + len + (len & 1);
    }
    Err(tr("Damaged WAV file"))
}

/// State shared with the playback thread.
struct Shared {
    pos: AtomicUsize, // in samples (interleaved)
    playing: AtomicBool,
    quit: AtomicBool,
    level: AtomicU32, // peak 0..32767 of the last chunk
    error: AtomicBool,
}

fn player(wav: Arc<Wav>, sh: Arc<Shared>) {
    let stream = match rt::audio::Stream::open(wav.rate, wav.channels) {
        Ok(s) => s,
        Err(_) => {
            sh.error.store(true, Ordering::Relaxed);
            sh.playing.store(false, Ordering::Relaxed);
            return;
        }
    };
    // ~20 ms per write
    let chunk = ((wav.rate / 50) * wav.channels) as usize;
    while !sh.quit.load(Ordering::Relaxed) {
        if !sh.playing.load(Ordering::Relaxed) {
            sh.level.store(0, Ordering::Relaxed);
            rt::time::sleep_ms(30);
            continue;
        }
        let p = sh.pos.load(Ordering::Relaxed);
        if p >= wav.samples.len() {
            sh.playing.store(false, Ordering::Relaxed);
            sh.pos.store(0, Ordering::Relaxed);
            continue;
        }
        let end = (p + chunk).min(wav.samples.len());
        let part = &wav.samples[p..end];
        let peak = part.iter().map(|s| s.unsigned_abs() as u32).max().unwrap_or(0);
        sh.level.store(peak, Ordering::Relaxed);
        if stream.write_all(part).is_err() {
            sh.error.store(true, Ordering::Relaxed);
            sh.playing.store(false, Ordering::Relaxed);
            break;
        }
        // Only advance if nobody seeked meanwhile.
        let _ = sh.pos.compare_exchange(p, end, Ordering::Relaxed, Ordering::Relaxed);
    }
}

fn fmt_time(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn main() -> i32 {
    let path = match rt::args().first() {
        Some(p) => p.clone(),
        None => match dialog::open_file(&tr("Open"), "/home/Music", &["wav"]) {
            Some(p) => p,
            None => return 0,
        },
    };
    let wav = match rt::fs::read(&path).map_err(|e| abi::err::name(e).to_string()).and_then(|d| parse_wav(&d)) {
        Ok(w) => Arc::new(w),
        Err(e) => {
            dialog::error(&tr("Music"), &format!("{}\n{}", path, e));
            return 1;
        }
    };
    let sh = Arc::new(Shared {
        pos: AtomicUsize::new(0),
        playing: AtomicBool::new(true),
        quit: AtomicBool::new(false),
        level: AtomicU32::new(0),
        error: AtomicBool::new(false),
    });
    {
        let (w, s) = (wav.clone(), sh.clone());
        let _ = rt::thread::spawn(move || player(w, s));
    }
    let name = path.rsplit('/').next().unwrap_or("").to_string();
    let frames = wav.samples.len() as u64 / wav.channels as u64;
    let total_s = frames / wav.rate.max(1) as u64;
    const W: i32 = 440;
    const H: i32 = 260;
    let mut win = Window::with_flags(&tr("Music"), -1, -1, W, H, abi::win::CENTER | abi::win::GLASS);
    let mut play = Button::new(W / 2 - 26, 182, 52, 52, "").primary().with_icon(Icon::Pause);
    let mut stop = Button::new(W / 2 - 90, 190, 40, 36, "").subtle().with_icon(Icon::Stop);
    let mut back = Button::new(W / 2 + 50, 190, 40, 36, "").subtle().with_icon(Icon::Back);
    let mut seek = Slider::new(Rect::new(24, 138, W - 48, 24), 0, 1000, 0);
    let mut levels = [0f32; 24];
    rt::win::timer_set(win.id(), 50);
    let info = rt::audio::info();

    let code = ui::App::run(&mut win, |win, e: &Event| {
        if e.kind == ev::TIMER {
            rt::win::timer_set(win.id(), 50);
            levels.rotate_left(1);
            levels[23] = sh.level.load(Ordering::Relaxed) as f32 / 32767.0;
        }
        let toggle = play.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::SPACE);
        if toggle {
            let p = !sh.playing.load(Ordering::Relaxed);
            sh.playing.store(p, Ordering::Relaxed);
        }
        if stop.event(e) {
            sh.playing.store(false, Ordering::Relaxed);
            sh.pos.store(0, Ordering::Relaxed);
        }
        if back.event(e) {
            sh.pos.store(0, Ordering::Relaxed);
        }
        let step = (wav.rate * wav.channels * 5) as usize;
        if e.kind == ev::KEY_DOWN && e.code == key::RIGHT {
            let p = (sh.pos.load(Ordering::Relaxed) + step).min(wav.samples.len());
            sh.pos.store(p, Ordering::Relaxed);
        }
        if e.kind == ev::KEY_DOWN && e.code == key::LEFT {
            let p = sh.pos.load(Ordering::Relaxed).saturating_sub(step);
            sh.pos.store(p, Ordering::Relaxed);
        }
        if seek.event(e) {
            let p = (wav.samples.len() as u64 * seek.value as u64 / 1000) as usize;
            let p = p - p % wav.channels as usize;
            sh.pos.store(p, Ordering::Relaxed);
        }
        let pos = sh.pos.load(Ordering::Relaxed);
        if !matches!(e.kind, ev::MOUSE_MOVE | ev::MOUSE_DOWN) || !seek.rect.contains(e.x, e.y) {
            seek.value = (pos as u64 * 1000 / wav.samples.len().max(1) as u64) as i32;
        }
        let playing = sh.playing.load(Ordering::Relaxed);
        play.icon = Some(if playing { Icon::Pause } else { Icon::Play });

        // ---- paint ----
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(color::alpha(t.bg, if t.dark { 150 } else { 130 }));
        // album-art tile
        let art = Rect::new(24, 24, 88, 88);
        c.shadow(art, 14, 12, 4, color::alpha(color::BLACK, 80));
        let clip = c.clip();
        for i in 0..art.h {
            c.set_clip(Rect::new(art.x, art.y + i, art.w, 1).intersect(&clip));
            c.round_rect(art, 14, color::mix(t.accent, color::hex(0x6d4bd6), (i * 65535 / art.h) as u32));
        }
        c.set_clip(clip);
        ui::icons::draw_tinted(&mut c, Icon::Play, art.x + 24, art.y + 24, 40, color::alpha(color::WHITE, 220));
        let old = c.clip();
        c.set_clip(Rect::new(128, 0, W - 140, H));
        ui::text_styled(&mut c, 128, 30, &name, 16.0, Style::Bold, t.text);
        c.set_clip(old);
        let detail = format!("{} Hz · {} · {}", wav.rate, if wav.channels == 2 { tr("Stereo") } else { tr("Mono") }, fmt_time(total_s));
        ui::text(&mut c, 128, 56, &detail, t.text2);
        // level meter
        for (i, l) in levels.iter().enumerate() {
            let hgt = (l * 34.0) as i32 + 2;
            let x = 128 + i as i32 * 11;
            c.round_rect(Rect::new(x, 108 - hgt, 7, hgt), 3, color::alpha(t.accent, 120 + (l * 135.0) as u8));
        }
        seek.draw(&mut c, &t);
        let cur_s = pos as u64 / wav.channels as u64 / wav.rate.max(1) as u64;
        ui::text(&mut c, 24, 166, &fmt_time(cur_s), t.text2);
        let ts = fmt_time(total_s);
        ui::text(&mut c, W - 24 - ui::measure(&ts), 166, &ts, t.text2);
        play.draw(&mut c, &t);
        stop.draw(&mut c, &t);
        back.draw(&mut c, &t);
        if sh.error.load(Ordering::Relaxed) || info.present == 0 {
            ui::text(&mut c, 24, H - 24, &tr("No audio device found"), color::hex(0xd13a3a));
        }
        win.invalidate_all();
        true
    });
    sh.quit.store(true, Ordering::Relaxed);
    sh.playing.store(false, Ordering::Relaxed);
    rt::time::sleep_ms(60);
    code
}
