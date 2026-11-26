//! Music: a MUS sequencer driving a small two-operator FM synthesizer.
//!
//! DOOM's songs are MUS lumps (a compact MIDI variant at 140 ticks per
//! second) meant for an OPL2 FM chip, whose instrument patches the IWAD
//! carries in the GENMIDI lump. Instead of emulating the chip register by
//! register, this module reads the same patches and renders each voice
//! directly: two sine-based operators (modulator -> carrier, or both added),
//! the four OPL2 waveforms, the frequency multipliers, modulator feedback
//! and OPL-style ADSR envelopes in decibels. Pitch follows the DMX driver
//! (note + patch offset, pitch bend of +-2 semitones, detuned second voice of
//! double-voice patches); vibrato, tremolo and key scaling are left out.
//!
//! The sound mixer (`sound.rs`) calls [`render`] for every chunk and adds
//! the result to the sound effects. Written for Ochre; no third-party code.

use alloc::vec::Vec;

use rt::sync::Mutex;

/// Output sample rate (the mixer's).
const RATE: u32 = 22050;
/// MUS timing: ticks per second.
const TICK_HZ: u32 = 140;
/// Simultaneous synthesizer voices (an OPL3 has 18 two-operator channels).
const VOICES: usize = 18;
/// Envelope floor: attenuation (dB) treated as silence.
const SILENT_DB: f32 = 96.0;
/// Resolution of the attenuation-to-gain table (steps per dB).
const DB_STEPS: f32 = 8.0;
/// Peak amplitude of one voice (the mixer sums into i32 and halves).
const VOICE_PEAK: f32 = 16000.0;

/// Attack times (ms) for OPL rates 0..15 (0 = never, 15 = instant).
const ATTACK_MS: [f32; 16] = [0.0, 2826.0, 1413.0, 706.6, 353.3, 176.6, 88.3, 44.2, 22.1, 11.0, 5.5, 2.8, 1.4, 0.7, 0.35, 0.0];
/// Decay / release times (ms) from 0 to -96 dB for OPL rates 0..15.
const DECAY_MS: [f32; 16] = [0.0, 39281.0, 19640.0, 9820.0, 4910.0, 2455.0, 1227.5, 613.8, 306.9, 153.4, 76.7, 38.4, 19.2, 9.6, 4.8, 2.4];
/// Frequency multipliers (x2) for the 4-bit MULT field.
const MULT_X2: [u8; 16] = [1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 20, 24, 24, 30, 30];

// ---- patches -----------------------------------------------------------------------------

/// One operator of a GENMIDI voice (the OPL register values).
#[derive(Clone, Copy, Default)]
struct OpPatch {
    /// 0x20: tremolo, vibrato, sustaining envelope (bit 5), KSR, multiplier.
    character: u8,
    /// 0x60: attack rate << 4 | decay rate.
    attack: u8,
    /// 0x80: sustain level << 4 | release rate.
    sustain: u8,
    /// 0xE0: waveform 0..3.
    waveform: u8,
    /// 0x40 low bits: total level (0.75 dB steps).
    level: u8,
}

#[derive(Clone, Copy, Default)]
struct VoicePatch {
    modulator: OpPatch,
    carrier: OpPatch,
    /// 0xC0: feedback << 1 | connection (1 = additive).
    feedback: u8,
    base_note_offset: i16,
}

#[derive(Clone, Copy, Default)]
struct Instrument {
    fixed_pitch: bool,
    double_voice: bool,
    fine_tuning: u8,
    fixed_note: u8,
    voices: [VoicePatch; 2],
}

const GENMIDI_INSTRUMENTS: usize = 175;
const FLAG_FIXED: u16 = 1;
const FLAG_DOUBLE: u16 = 4;

/// Parse the GENMIDI lump (`#OPL_II#` + 175 instruments of 36 bytes).
fn parse_genmidi(d: &[u8]) -> Option<Vec<Instrument>> {
    if d.len() < 8 + GENMIDI_INSTRUMENTS * 36 || &d[..8] != b"#OPL_II#" {
        return None;
    }
    let op = |b: &[u8]| OpPatch { character: b[0], attack: b[1], sustain: b[2], waveform: b[3] & 3, level: b[5] & 0x3f };
    let voice = |b: &[u8]| VoicePatch {
        modulator: op(&b[0..6]),
        feedback: b[6],
        carrier: op(&b[7..13]),
        base_note_offset: i16::from_le_bytes([b[14], b[15]]),
    };
    Some(
        (0..GENMIDI_INSTRUMENTS)
            .map(|i| {
                let b = &d[8 + i * 36..8 + (i + 1) * 36];
                let flags = u16::from_le_bytes([b[0], b[1]]);
                Instrument {
                    fixed_pitch: flags & FLAG_FIXED != 0,
                    double_voice: flags & FLAG_DOUBLE != 0,
                    fine_tuning: b[2],
                    fixed_note: b[3],
                    voices: [voice(&b[4..20]), voice(&b[20..36])],
                }
            })
            .collect(),
    )
}

// ---- math (no libm) ----------------------------------------------------------------------

/// 2^x.
fn exp2(x: f32) -> f32 {
    let i = if x < 0.0 { x as i32 - 1 } else { x as i32 };
    let f = x - i as f32;
    let p = 1.0 + f * (core::f32::consts::LN_2 + f * (0.240_226_5 + f * (0.055_504_11 + f * (0.009_618_129 + f * 0.001_333_355))));
    if i >= 0 { p * (1u64 << i.min(62)) as f32 } else { p / (1u64 << (-i).min(62)) as f32 }
}

/// sin(2π·t) for t in [0, 1).
fn sin_cycle(t: f32) -> f32 {
    // Reduce to [-π, π] and use the Taylor series up to x^11.
    let x = (t - if t > 0.5 { 1.0 } else { 0.0 }) * 2.0 * core::f32::consts::PI;
    let x2 = x * x;
    x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0)))))
}

struct Tables {
    /// One cycle of sine, 1024 points.
    sine: Vec<f32>,
    /// Gain for an attenuation of i / DB_STEPS dB.
    gain: Vec<f32>,
}

impl Tables {
    fn new() -> Tables {
        let sine = (0..1024).map(|i| sin_cycle(i as f32 / 1024.0)).collect();
        let n = (SILENT_DB * DB_STEPS) as usize + 1;
        // 10^(-1/(20*DB_STEPS)) per step.
        let step = exp2(-1.0 / (20.0 * DB_STEPS) * core::f32::consts::LOG2_10);
        let mut gain = Vec::with_capacity(n);
        let mut g = 1.0f32;
        for _ in 0..n {
            gain.push(g);
            g *= step;
        }
        if let Some(last) = gain.last_mut() {
            *last = 0.0;
        }
        Tables { sine, gain }
    }

    /// One sample of OPL2 waveform `w` at `phase` (32-bit = one cycle).
    #[inline]
    fn wave(&self, w: u8, phase: u32) -> f32 {
        let s = self.sine[(phase >> 22) as usize];
        match w {
            0 => s,
            1 => s.max(0.0),                                     // half sine
            2 => s.abs(),                                        // absolute sine
            _ => if phase & 0x4000_0000 == 0 { s.abs() } else { 0.0 }, // quarter ("pulse") sine
        }
    }

    #[inline]
    fn db(&self, att: f32) -> f32 {
        let i = (att * DB_STEPS) as usize;
        self.gain.get(i).copied().unwrap_or(0.0)
    }
}

// ---- envelope + operator -------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Attack,
    Decay,
    Sustain,
    Release,
    Off,
}

#[derive(Clone, Copy)]
struct Op {
    phase: u32,
    inc: u32,
    stage: Stage,
    /// Envelope attenuation (dB).
    att: f32,
    /// Per-sample factor while attacking (attenuation shrinks towards 0).
    attack_k: f32,
    decay_step: f32,
    release_step: f32,
    sustain_db: f32,
    sustaining: bool,
    /// Fixed attenuation: total level (+ volume for carriers).
    level_db: f32,
    waveform: u8,
}

const OP_OFF: Op = Op {
    phase: 0,
    inc: 0,
    stage: Stage::Off,
    att: SILENT_DB,
    attack_k: 0.0,
    decay_step: 0.0,
    release_step: 0.0,
    sustain_db: 0.0,
    sustaining: false,
    level_db: 0.0,
    waveform: 0,
};

/// dB per sample for a decay/release rate.
fn decay_step(rate: u8) -> f32 {
    let ms = DECAY_MS[rate as usize & 15];
    if ms == 0.0 { 0.0 } else { SILENT_DB * 1000.0 / (ms * RATE as f32) }
}

impl Op {
    fn start(p: &OpPatch, freq: f32, level_db: f32) -> Op {
        let mult = MULT_X2[(p.character & 15) as usize] as f32 * 0.5;
        let inc = (freq * mult * (4_294_967_296.0 / RATE as f32)).min(2_000_000_000.0) as u32;
        let ar = p.attack >> 4;
        let attack_ms = ATTACK_MS[ar as usize];
        // Reach ~0.1 dB from 96 dB within the attack time: att *= k per sample.
        let attack_k = if ar == 0 {
            1.0
        } else if attack_ms == 0.0 {
            0.0
        } else {
            let tau = attack_ms * RATE as f32 / 1000.0 / 6.9;
            (1.0 - 1.0 / tau.max(1.0)).max(0.0)
        };
        let sl = p.sustain >> 4;
        Op {
            phase: 0,
            inc,
            stage: Stage::Attack,
            att: SILENT_DB,
            attack_k,
            decay_step: decay_step(p.attack & 15),
            release_step: decay_step(p.sustain & 15),
            sustain_db: if sl == 15 { 93.0 } else { sl as f32 * 3.0 },
            sustaining: p.character & 0x20 != 0,
            level_db: p.level as f32 * 0.75 + level_db,
            waveform: p.waveform,
        }
    }

    #[inline]
    fn envelope(&mut self) {
        match self.stage {
            Stage::Attack => {
                self.att *= self.attack_k;
                if self.att < 0.1 {
                    self.att = 0.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.att += self.decay_step;
                if self.att >= self.sustain_db {
                    self.att = self.sustain_db;
                    self.stage = if self.sustaining { Stage::Sustain } else { Stage::Release };
                }
            }
            Stage::Sustain => {}
            Stage::Release => {
                self.att += self.release_step;
                if self.att >= SILENT_DB {
                    self.stage = Stage::Off;
                }
            }
            Stage::Off => {}
        }
    }

    fn release(&mut self) {
        if self.stage != Stage::Off {
            self.stage = Stage::Release;
        }
    }

    /// One sample with phase modulation `pm` (in cycles).
    #[inline]
    fn sample(&mut self, t: &Tables, pm: f32) -> f32 {
        self.envelope();
        let p = self.phase.wrapping_add((pm * 4_294_967_296.0) as i64 as u32);
        self.phase = self.phase.wrapping_add(self.inc);
        if self.stage == Stage::Off {
            return 0.0;
        }
        t.wave(self.waveform, p) * t.db(self.att + self.level_db)
    }
}

// ---- voices + MIDI channels ------------------------------------------------------------

#[derive(Clone, Copy)]
struct Voice {
    modulator: Op,
    carrier: Op,
    additive: bool,
    /// Modulator feedback: cycles of phase per unit of output.
    feedback: f32,
    fb: [f32; 2],
    channel: u8,
    key: u8,
    /// Allocation order, to steal the oldest voice.
    age: u32,
    left: f32,
    right: f32,
}

const VOICE_OFF: Voice =
    Voice { modulator: OP_OFF, carrier: OP_OFF, additive: false, feedback: 0.0, fb: [0.0; 2], channel: 0, key: 0, age: 0, left: 0.0, right: 0.0 };

impl Voice {
    fn active(&self) -> bool {
        self.carrier.stage != Stage::Off || (self.additive && self.modulator.stage != Stage::Off)
    }

    #[inline]
    fn sample(&mut self, t: &Tables) -> f32 {
        let m = self.modulator.sample(t, (self.fb[0] + self.fb[1]) * self.feedback);
        self.fb = [self.fb[1], m];
        if self.additive { m + self.carrier.sample(t, 0.0) } else { self.carrier.sample(t, m * 4.0) }
    }
}

#[derive(Clone, Copy)]
struct Channel {
    program: u8,
    volume: u8,
    expression: u8,
    pan: u8,
    /// Pitch bend in 1/32 semitones (-64..64).
    bend: i32,
    /// MUS remembers the last note volume per channel.
    last_velocity: u8,
}

const CHANNEL_INIT: Channel = Channel { program: 0, volume: 100, expression: 127, pan: 64, bend: 0, last_velocity: 100 };

/// MUS channel 15 is the percussion channel.
const PERCUSSION: u8 = 15;

struct Song {
    data: Vec<u8>,
    start: usize,
    end: usize,
}

struct Music {
    tables: Option<Tables>,
    instruments: Vec<Instrument>,
    voices: [Voice; VOICES],
    channels: [Channel; 16],
    songs: Vec<(u32, Song)>,
    next_handle: u32,
    playing: Option<u32>,
    looping: bool,
    paused: bool,
    pos: usize,
    /// Ticks to wait before the next event group.
    delay: u32,
    /// Sample-to-tick phase (accumulates TICK_HZ per sample).
    tick_phase: u32,
    age: u32,
    /// Music volume 0..127 (from the menu).
    volume: u8,
    announced: bool,
}

static MUSIC: Mutex<Music> = Mutex::new(Music {
    tables: None,
    instruments: Vec::new(),
    voices: [VOICE_OFF; VOICES],
    channels: [CHANNEL_INIT; 16],
    songs: Vec::new(),
    next_handle: 1,
    playing: None,
    looping: false,
    paused: false,
    pos: 0,
    delay: 0,
    tick_phase: 0,
    age: 0,
    volume: 100,
    announced: false,
});

impl Music {
    fn reset_channels(&mut self) {
        self.channels = [CHANNEL_INIT; 16];
        self.voices = [VOICE_OFF; VOICES];
    }

    fn note_on(&mut self, ch: u8, key: u8, velocity: u8) {
        let c = self.channels[ch as usize];
        let instr_index = if ch == PERCUSSION {
            // Percussion keys 35..81 map to GENMIDI instruments 128..174.
            if !(35..=81).contains(&key) {
                return;
            }
            128 + (key - 35) as usize
        } else {
            c.program as usize
        };
        let Some(instr) = self.instruments.get(instr_index).copied() else { return };
        let gain_db = volume_db(velocity) + volume_db(c.volume) + volume_db(c.expression);
        let pan = c.pan.min(127) as f32 / 127.0;
        let (left, right) = (1.0 - pan * 0.6, 0.4 + pan * 0.6);
        let n_voices = if instr.double_voice { 2 } else { 1 };
        for v in 0..n_voices {
            let patch = &instr.voices[v];
            let mut note = if instr.fixed_pitch { instr.fixed_note as i32 } else { key as i32 + patch.base_note_offset as i32 };
            while note < 0 {
                note += 12;
            }
            while note > 95 {
                note -= 12;
            }
            // Pitch in 1/32 semitones; the DMX driver tunes an octave above
            // General MIDI (its note 0 is 16.35 Hz).
            let mut pitch = 32 * (note + 12) + c.bend;
            if v == 1 {
                pitch += instr.fine_tuning as i32 / 2 - 64;
            }
            let freq = 440.0 * exp2((pitch - 69 * 32) as f32 / (12.0 * 32.0));
            let slot = self.free_voice();
            self.age = self.age.wrapping_add(1);
            let additive = patch.feedback & 1 != 0;
            let fb = (patch.feedback >> 1) & 7;
            self.voices[slot] = Voice {
                // In additive mode the modulator is heard too, at the note's volume.
                modulator: Op::start(&patch.modulator, freq, if additive { gain_db } else { 0.0 }),
                carrier: Op::start(&patch.carrier, freq, gain_db),
                additive,
                feedback: if fb == 0 { 0.0 } else { (1u32 << (fb - 1)) as f32 / 64.0 },
                fb: [0.0; 2],
                channel: ch,
                key,
                age: self.age,
                left,
                right,
            };
        }
    }

    /// A free voice, else the one released longest ago, else the oldest.
    fn free_voice(&self) -> usize {
        if let Some(i) = self.voices.iter().position(|v| !v.active()) {
            return i;
        }
        let released = self.voices.iter().enumerate().filter(|(_, v)| v.carrier.stage == Stage::Release).min_by_key(|(_, v)| v.age);
        if let Some((i, _)) = released {
            return i;
        }
        self.voices.iter().enumerate().min_by_key(|(_, v)| v.age).map(|(i, _)| i).unwrap_or(0)
    }

    fn note_off(&mut self, ch: u8, key: u8) {
        for v in self.voices.iter_mut().filter(|v| v.channel == ch && v.key == key && v.active()) {
            v.modulator.release();
            v.carrier.release();
        }
    }

    fn all_off(&mut self, ch: u8, hard: bool) {
        for v in self.voices.iter_mut().filter(|v| v.channel == ch) {
            if hard {
                *v = VOICE_OFF;
            } else {
                v.modulator.release();
                v.carrier.release();
            }
        }
    }

    /// Run the events due at this tick. Returns false at the end of a song
    /// that does not loop (or on a malformed one).
    fn tick(&mut self) -> bool {
        if self.delay > 0 {
            self.delay -= 1;
            return true;
        }
        let Some(id) = self.playing else { return false };
        let Some(idx) = self.songs.iter().position(|(h, _)| *h == id) else { return false };
        // Events up to the next delay; bounded so a broken song cannot hang us.
        for _ in 0..1000 {
            let Some((ev, next, delay)) = parse_event(&self.songs[idx].1, self.pos) else { return self.restart(idx) };
            self.pos = next;
            match ev {
                Event::Release(ch, k) => self.note_off(ch, k),
                Event::Play(ch, k, vel) => {
                    if let Some(v) = vel {
                        self.channels[ch as usize].last_velocity = v;
                    }
                    let v = self.channels[ch as usize].last_velocity;
                    self.note_on(ch, k, v);
                }
                // 0..255, 128 = centre, +-2 semitones.
                Event::Bend(ch, b) => self.channels[ch as usize].bend = b as i32 / 2 - 64,
                Event::System(ch, c) => match c {
                    10 => self.all_off(ch, true),
                    11 => self.all_off(ch, false),
                    14 => self.channels[ch as usize] = Channel { program: self.channels[ch as usize].program, ..CHANNEL_INIT },
                    _ => {}
                },
                Event::Controller(ch, c, v) => {
                    let chan = &mut self.channels[ch as usize];
                    match c {
                        0 => chan.program = v,
                        3 => chan.volume = v,
                        4 => chan.pan = v,
                        5 => chan.expression = v,
                        _ => {}
                    }
                }
                Event::End => return self.restart(idx),
                Event::Other => {}
            }
            if let Some(d) = delay
                && d > 0
            {
                self.delay = d - 1;
                return true;
            }
        }
        true
    }

    /// End of the score: loop or stop.
    fn restart(&mut self, idx: usize) -> bool {
        for c in 0..16 {
            self.all_off(c, false);
        }
        if self.looping {
            self.pos = self.songs[idx].1.start;
            self.delay = 0;
            true
        } else {
            self.playing = None;
            false
        }
    }
}

/// One MUS event (channel first).
enum Event {
    Release(u8, u8),
    Play(u8, u8, Option<u8>),
    Bend(u8, u8),
    System(u8, u8),
    Controller(u8, u8, u8),
    End,
    Other,
}

/// Decode the event at `pos`: the event, the position after it and, if
/// the event ends a group, the delay (ticks) that follows. None if the
/// score is truncated.
fn parse_event(song: &Song, pos: usize) -> Option<(Event, usize, Option<u32>)> {
    let d = &song.data[..song.end];
    let mut p = pos;
    let mut next = || {
        let b = d.get(p).copied();
        p += 1;
        b
    };
    let head = next()?;
    let ch = head & 15;
    let ev = match (head >> 4) & 7 {
        0 => Event::Release(ch, next()? & 127),
        1 => {
            let k = next()?;
            let vel = if k & 0x80 != 0 { Some(next()? & 127) } else { None };
            Event::Play(ch, k & 127, vel)
        }
        2 => Event::Bend(ch, next()?),
        3 => Event::System(ch, next()?),
        4 => {
            let c = next()?;
            Event::Controller(ch, c, next()?.min(127))
        }
        5 => Event::Other, // end of measure
        6 => Event::End,
        _ => Event::Other,
    };
    let mut delay = None;
    if head & 0x80 != 0 {
        // Big-endian base-128 varint.
        let mut t: u32 = 0;
        loop {
            let b = next()?;
            t = (t << 7 | (b & 127) as u32).min(1 << 24);
            if b & 0x80 == 0 {
                break;
            }
        }
        delay = Some(t);
    }
    Some((ev, p, delay))
}

/// MIDI volume/velocity 0..127 to attenuation (dB), roughly like the DMX
/// driver's volume curve.
fn volume_db(v: u8) -> f32 {
    if v == 0 {
        return SILENT_DB;
    }
    // 40·log10(127/v): -12 dB at half volume.
    let mut db = 0.0;
    let mut x = 127.0 / v as f32;
    // log2 by repeated halving + a short series is plenty here.
    while x >= 2.0 {
        x *= 0.5;
        db += 1.0;
    }
    let y = (x - 1.0) / (x + 1.0);
    let ln = 2.0 * y * (1.0 + y * y / 3.0 + y * y * y * y / 5.0);
    (db + ln * core::f32::consts::LOG2_E) * 40.0 * core::f32::consts::LOG10_2
}

// ---- interface for the mixer --------------------------------------------------------------

/// Whether a song is playing (the mixer keeps running for it).
pub fn active() -> bool {
    let m = MUSIC.lock();
    m.playing.is_some() && !m.paused && m.volume > 0
}

/// Add `frames` stereo frames of music to `acc` (interleaved L/R).
pub fn render(acc: &mut [i32]) {
    let mut guard = MUSIC.lock();
    let m = &mut *guard;
    if m.playing.is_none() || m.paused || m.volume == 0 {
        return;
    }
    let Some(tables) = m.tables.take() else { return };
    let master = VOICE_PEAK * m.volume as f32 / 127.0;
    for frame in acc.as_chunks_mut::<2>().0 {
        m.tick_phase += TICK_HZ;
        if m.tick_phase >= RATE {
            m.tick_phase -= RATE;
            if !m.tick() {
                break;
            }
        }
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for v in m.voices.iter_mut().filter(|v| v.active()) {
            let s = v.sample(&tables);
            l += s * v.left;
            r += s * v.right;
        }
        frame[0] += (l * master) as i32;
        frame[1] += (r * master) as i32;
    }
    m.tables = Some(tables);
    if !m.announced && m.playing.is_some() {
        m.announced = true;
        rt::println!("doom: music playing (FM synth, {} GENMIDI patches)", m.instruments.len());
    }
}

// ---- C interface (c/i_ochresound.c) ---------------------------------------------------------

/// Load the GENMIDI patches; returns 1 if music can be played.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_mus_init(genmidi: *const u8, len: i32) -> i32 {
    if genmidi.is_null() || len <= 0 || !crate::sound::running() {
        return 0;
    }
    let data = unsafe { core::slice::from_raw_parts(genmidi, len as usize) };
    let Some(instruments) = parse_genmidi(data) else { return 0 };
    let mut m = MUSIC.lock();
    m.instruments = instruments;
    if m.tables.is_none() {
        m.tables = Some(Tables::new());
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_volume(volume: i32) {
    let v = volume.clamp(0, 127) as u8;
    let mut m = MUSIC.lock();
    if m.volume != v && !m.instruments.is_empty() {
        rt::println!("doom: music volume {}", v);
    }
    m.volume = v;
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_pause(paused: i32) {
    MUSIC.lock().paused = paused != 0;
}

/// Copy a MUS lump; returns a handle (0 if it is not a valid MUS song).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_mus_register(data: *const u8, len: i32) -> u32 {
    if data.is_null() || len < 16 {
        return 0;
    }
    let d = unsafe { core::slice::from_raw_parts(data, len as usize) };
    if &d[..4] != b"MUS\x1a" {
        return 0;
    }
    let score_len = u16::from_le_bytes([d[4], d[5]]) as usize;
    let start = u16::from_le_bytes([d[6], d[7]]) as usize;
    if start >= d.len() {
        return 0;
    }
    let end = (start + score_len).min(d.len());
    let mut m = MUSIC.lock();
    let h = m.next_handle;
    m.next_handle = m.next_handle.wrapping_add(1).max(1);
    m.songs.push((h, Song { data: d.to_vec(), start, end }));
    h
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_unregister(handle: u32) {
    let mut m = MUSIC.lock();
    if m.playing == Some(handle) {
        m.playing = None;
    }
    m.songs.retain(|(h, _)| *h != handle);
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_play(handle: u32, looping: i32) {
    let mut m = MUSIC.lock();
    let Some(start) = m.songs.iter().find(|(h, _)| *h == handle).map(|(_, s)| s.start) else { return };
    m.reset_channels();
    m.playing = Some(handle);
    m.looping = looping != 0;
    m.pos = start;
    m.delay = 0;
    m.tick_phase = 0;
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_stop() {
    let mut m = MUSIC.lock();
    m.playing = None;
    m.voices = [VOICE_OFF; VOICES];
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_mus_playing() -> i32 {
    MUSIC.lock().playing.is_some() as i32
}
