//! Thai chess (makruk) and international chess: positions, legal moves,
//! notation, FEN, the end of a game, and a playing engine ([`search`]).
//!
//! Squares are 0..64, a1 = 0, h1 = 7, a8 = 56. A piece is a byte: its kind
//! in the low three bits ([`PAWN`]..[`KING`]) and [`BLACK`] for black. The
//! same kinds serve both games: in makruk the "bishop" is the khon (one
//! step diagonally or straight ahead) and the "queen" the met (one step
//! diagonally); pawns (bia) start on the third rank, move one step, and
//! become a met on the sixth. Makruk has no castling, no double step and
//! no en passant.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod search;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

pub const PAWN: u8 = 1;
pub const KNIGHT: u8 = 2;
/// Bishop; the khon in makruk.
pub const BISHOP: u8 = 3;
pub const ROOK: u8 = 4;
/// Queen; the met in makruk.
pub const QUEEN: u8 = 5;
pub const KING: u8 = 6;
pub const BLACK: u8 = 8;
const NO_SQ: u8 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Thai chess.
    Makruk,
    /// International chess.
    Chess,
}

pub fn kind(p: u8) -> u8 {
    p & 7
}
pub fn is_black(p: u8) -> bool {
    p & BLACK != 0
}
pub fn file(sq: u8) -> i8 {
    (sq % 8) as i8
}
pub fn rank(sq: u8) -> i8 {
    (sq / 8) as i8
}
fn at(f: i8, r: i8) -> Option<u8> {
    if (0..8).contains(&f) && (0..8).contains(&r) { Some((r * 8 + f) as u8) } else { None }
}
/// "e4" for square 28.
pub fn square_name(sq: u8) -> [u8; 2] {
    [b'a' + sq % 8, b'1' + sq / 8]
}
pub fn parse_square(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    if b.len() != 2 || !(b'a'..=b'h').contains(&b[0]) || !(b'1'..=b'8').contains(&b[1]) {
        return None;
    }
    Some((b[1] - b'1') * 8 + (b[0] - b'a'))
}

/// Castling rights.
pub const WK: u8 = 1;
pub const WQ: u8 = 2;
pub const BK: u8 = 4;
pub const BQ: u8 = 8;

pub const FLAG_CAPTURE: u8 = 1;
pub const FLAG_EP: u8 = 2;
pub const FLAG_CASTLE: u8 = 4;
pub const FLAG_DOUBLE: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Move {
    pub from: u8,
    pub to: u8,
    /// Kind promoted to, 0 if none.
    pub promo: u8,
    pub flags: u8,
}

impl Move {
    pub fn is_capture(&self) -> bool {
        self.flags & FLAG_CAPTURE != 0
    }
    /// Coordinate notation: "e2e4", "e7e8q".
    pub fn uci(&self) -> String {
        let mut s = String::new();
        let (a, b) = (square_name(self.from), square_name(self.to));
        s.push(a[0] as char);
        s.push(a[1] as char);
        s.push(b[0] as char);
        s.push(b[1] as char);
        if self.promo != 0 {
            s.push(b" pnbrqk"[self.promo as usize] as char);
        }
        s
    }
}

const KNIGHT_D: [(i8, i8); 8] = [(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)];
const KING_D: [(i8, i8); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
const DIAG: [(i8, i8); 4] = [(1, 1), (-1, 1), (-1, -1), (1, -1)];
const ORTH: [(i8, i8); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

// ---- hashing ----------------------------------------------------------------------------------

const fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

const fn zobrist() -> [u64; 16 * 64 + 32] {
    let mut t = [0u64; 16 * 64 + 32];
    let mut i = 0;
    while i < t.len() {
        t[i] = splitmix((i as u64).wrapping_mul(0x1234_5678_9abc_def1).wrapping_add(77));
        i += 1;
    }
    t
}
static Z: [u64; 16 * 64 + 32] = zobrist();
const Z_SIDE: usize = 16 * 64;
const Z_CASTLE: usize = 16 * 64 + 1;
const Z_EP: usize = 16 * 64 + 17;

// ---- positions --------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub board: [u8; 64],
    /// true: black to move.
    pub black: bool,
    pub castling: u8,
    /// En passant target square, 64 if none.
    pub ep: u8,
    /// Plies since the last capture or pawn move.
    pub halfmove: u32,
    pub fullmove: u32,
    pub variant: Variant,
}

pub const CHESS_START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
pub const MAKRUK_START: &str = "rnsmksnr/8/pppppppp/8/8/PPPPPPPP/8/RNSKMSNR w - - 0 1";

/// Why a FEN was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FenError {
    Fields,
    Board,
    Kings,
    Side,
    Castling,
    EnPassant,
    Counters,
    /// The side not to move is in check (it could be captured).
    OpponentInCheck,
    /// Pawns on a rank they can never stand on.
    PawnRank,
}

impl core::fmt::Display for FenError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            FenError::Fields => "a position needs 4 to 6 fields",
            FenError::Board => "the board is not 8 ranks of 8 squares",
            FenError::Kings => "each side needs exactly one king",
            FenError::Side => "the side to move must be w or b",
            FenError::Castling => "bad castling rights",
            FenError::EnPassant => "bad en passant square",
            FenError::Counters => "bad move counters",
            FenError::OpponentInCheck => "the side not to move is in check",
            FenError::PawnRank => "a pawn stands where no pawn can",
        })
    }
}

impl Position {
    pub fn start(v: Variant) -> Position {
        Position::from_fen(if v == Variant::Chess { CHESS_START } else { MAKRUK_START }, v).unwrap()
    }

    /// Read a position in Forsyth-Edwards notation (for makruk `s`/`m` or
    /// `b`/`q` for khon and met).
    pub fn from_fen(fen: &str, variant: Variant) -> Result<Position, FenError> {
        let f: Vec<&str> = fen.split_whitespace().collect();
        if !(4..=6).contains(&f.len()) || fen.len() > 120 {
            return Err(FenError::Fields);
        }
        let mut board = [0u8; 64];
        let ranks: Vec<&str> = f[0].split('/').collect();
        if ranks.len() != 8 {
            return Err(FenError::Board);
        }
        for (i, r) in ranks.iter().enumerate() {
            let rk = 7 - i;
            let mut file = 0usize;
            for c in r.chars() {
                if let Some(d) = c.to_digit(10) {
                    if !(1..=8).contains(&d) {
                        return Err(FenError::Board);
                    }
                    file += d as usize;
                } else {
                    let k = match c.to_ascii_lowercase() {
                        'p' => PAWN,
                        'n' => KNIGHT,
                        'b' => BISHOP,
                        's' if variant == Variant::Makruk => BISHOP,
                        'r' => ROOK,
                        'q' => QUEEN,
                        'm' if variant == Variant::Makruk => QUEEN,
                        'k' => KING,
                        _ => return Err(FenError::Board),
                    };
                    if file >= 8 {
                        return Err(FenError::Board);
                    }
                    board[rk * 8 + file] = k | if c.is_ascii_lowercase() { BLACK } else { 0 };
                    file += 1;
                }
                if file > 8 {
                    return Err(FenError::Board);
                }
            }
            if file != 8 {
                return Err(FenError::Board);
            }
        }
        if board.iter().filter(|&&p| p == KING).count() != 1 || board.iter().filter(|&&p| p == KING | BLACK).count() != 1 {
            return Err(FenError::Kings);
        }
        for (sq, &p) in board.iter().enumerate() {
            if kind(p) == PAWN && !(8..56).contains(&sq) {
                return Err(FenError::PawnRank);
            }
        }
        let black = match f[1] {
            "w" => false,
            "b" => true,
            _ => return Err(FenError::Side),
        };
        let mut castling = 0;
        if f[2] != "-" {
            if variant == Variant::Makruk {
                return Err(FenError::Castling);
            }
            for c in f[2].chars() {
                let bit = match c {
                    'K' => WK,
                    'Q' => WQ,
                    'k' => BK,
                    'q' => BQ,
                    _ => return Err(FenError::Castling),
                };
                if castling & bit != 0 {
                    return Err(FenError::Castling);
                }
                castling |= bit;
            }
        }
        // Rights only where king and rook still stand.
        let ok = |sq: usize, p: u8| board[sq] == p;
        if (castling & WK != 0 && !(ok(4, KING) && ok(7, ROOK)))
            || (castling & WQ != 0 && !(ok(4, KING) && ok(0, ROOK)))
            || (castling & BK != 0 && !(ok(60, KING | BLACK) && ok(63, ROOK | BLACK)))
            || (castling & BQ != 0 && !(ok(60, KING | BLACK) && ok(56, ROOK | BLACK)))
        {
            return Err(FenError::Castling);
        }
        let ep = if f[3] == "-" {
            NO_SQ
        } else {
            let sq = parse_square(f[3]).ok_or(FenError::EnPassant)?;
            let want_rank = if black { 2 } else { 5 };
            if variant == Variant::Makruk || rank(sq) != want_rank {
                return Err(FenError::EnPassant);
            }
            sq
        };
        let num = |i: usize, d: u32| -> Result<u32, FenError> { f.get(i).map_or(Ok(d), |s| s.parse::<u32>().map_err(|_| FenError::Counters)) };
        let halfmove = num(4, 0)?;
        let fullmove = num(5, 1)?.max(1);
        if halfmove > 1000 || fullmove > 10000 {
            return Err(FenError::Counters);
        }
        let p = Position { board, black, castling, ep, halfmove, fullmove, variant };
        if p.attacked(p.king(!black), black) {
            return Err(FenError::OpponentInCheck);
        }
        Ok(p)
    }

    pub fn fen(&self) -> String {
        let mut s = String::new();
        for r in (0..8).rev() {
            let mut empty = 0;
            for f in 0..8 {
                let p = self.board[r * 8 + f];
                if p == 0 {
                    empty += 1;
                    continue;
                }
                if empty > 0 {
                    let _ = write!(s, "{empty}");
                    empty = 0;
                }
                let c = self.letter(kind(p));
                s.push(if is_black(p) { c.to_ascii_lowercase() } else { c });
            }
            if empty > 0 {
                let _ = write!(s, "{empty}");
            }
            if r > 0 {
                s.push('/');
            }
        }
        s.push_str(if self.black { " b " } else { " w " });
        if self.castling == 0 {
            s.push('-');
        }
        for (bit, c) in [(WK, 'K'), (WQ, 'Q'), (BK, 'k'), (BQ, 'q')] {
            if self.castling & bit != 0 {
                s.push(c);
            }
        }
        s.push(' ');
        if self.ep == NO_SQ {
            s.push('-');
        } else {
            let n = square_name(self.ep);
            s.push(n[0] as char);
            s.push(n[1] as char);
        }
        let _ = write!(s, " {} {}", self.halfmove, self.fullmove);
        s
    }

    /// Upper-case letter of a kind (makruk: S khon, M met).
    pub fn letter(&self, k: u8) -> char {
        match (k, self.variant) {
            (BISHOP, Variant::Makruk) => 'S',
            (QUEEN, Variant::Makruk) => 'M',
            _ => b" PNBRQK"[k as usize] as char,
        }
    }

    pub fn king(&self, black: bool) -> u8 {
        let k = KING | if black { BLACK } else { 0 };
        self.board.iter().position(|&p| p == k).unwrap_or(0) as u8
    }

    fn color_of(&self, sq: u8) -> Option<bool> {
        let p = self.board[sq as usize];
        if p == 0 { None } else { Some(is_black(p)) }
    }

    /// Is `sq` attacked by the side `by_black`?
    pub fn attacked(&self, sq: u8, by_black: bool) -> bool {
        let (f, r) = (file(sq), rank(sq));
        let c = if by_black { BLACK } else { 0 };
        let has = |df: i8, dr: i8, k: u8| at(f + df, r + dr).is_some_and(|s| self.board[s as usize] == k | c);
        // Pawns (both games) attack diagonally forward.
        let back = if by_black { 1 } else { -1 };
        if has(-1, back, PAWN) || has(1, back, PAWN) {
            return true;
        }
        if KNIGHT_D.iter().any(|&(df, dr)| has(df, dr, KNIGHT)) || KING_D.iter().any(|&(df, dr)| has(df, dr, KING)) {
            return true;
        }
        let slide = |dirs: &[(i8, i8)], a: u8, b: u8| {
            dirs.iter().any(|&(df, dr)| {
                let (mut x, mut y) = (f + df, r + dr);
                while let Some(s) = at(x, y) {
                    let p = self.board[s as usize];
                    if p != 0 {
                        return p == a | c || p == b | c;
                    }
                    x += df;
                    y += dr;
                }
                false
            })
        };
        if slide(&ORTH, ROOK, if self.variant == Variant::Chess { QUEEN } else { ROOK }) {
            return true;
        }
        match self.variant {
            Variant::Chess => slide(&DIAG, BISHOP, QUEEN),
            Variant::Makruk => {
                // Met and khon one step diagonally; the khon also straight ahead.
                DIAG.iter().any(|&(df, dr)| has(df, dr, QUEEN) || has(df, dr, BISHOP)) || has(0, back, BISHOP)
            }
        }
    }

    pub fn in_check(&self) -> bool {
        self.attacked(self.king(self.black), !self.black)
    }

    /// Moves that follow the pieces' rules, possibly leaving the king in check.
    pub fn pseudo_moves(&self, out: &mut Vec<Move>) {
        let me = self.black;
        let fwd: i8 = if me { -1 } else { 1 };
        for from in 0..64u8 {
            let p = self.board[from as usize];
            if p == 0 || is_black(p) != me {
                continue;
            }
            let (f, r) = (file(from), rank(from));
            let add = |to: u8, flags: u8, out: &mut Vec<Move>| out.push(Move { from, to, promo: 0, flags });
            let target = |to: u8| -> Option<u8> {
                match self.color_of(to) {
                    None => Some(0),
                    Some(c) if c != me => Some(FLAG_CAPTURE),
                    _ => None,
                }
            };
            let steps = |dirs: &[(i8, i8)], out: &mut Vec<Move>| {
                for &(df, dr) in dirs {
                    if let Some(to) = at(f + df, r + dr)
                        && let Some(fl) = target(to)
                    {
                        out.push(Move { from, to, promo: 0, flags: fl });
                    }
                }
            };
            let slides = |dirs: &[(i8, i8)], out: &mut Vec<Move>| {
                for &(df, dr) in dirs {
                    let (mut x, mut y) = (f + df, r + dr);
                    while let Some(to) = at(x, y) {
                        match target(to) {
                            Some(0) => out.push(Move { from, to, promo: 0, flags: 0 }),
                            Some(fl) => {
                                out.push(Move { from, to, promo: 0, flags: fl });
                                break;
                            }
                            None => break,
                        }
                        x += df;
                        y += dr;
                    }
                }
            };
            match (kind(p), self.variant) {
                (PAWN, v) => {
                    let promo_rank = match (v, me) {
                        (Variant::Chess, false) => 7,
                        (Variant::Chess, true) => 0,
                        (Variant::Makruk, false) => 5,
                        (Variant::Makruk, true) => 2,
                    };
                    let push = |to: u8, flags: u8, out: &mut Vec<Move>| {
                        if rank(to) == promo_rank {
                            if v == Variant::Chess {
                                for k in [QUEEN, ROOK, BISHOP, KNIGHT] {
                                    out.push(Move { from, to, promo: k, flags });
                                }
                            } else {
                                out.push(Move { from, to, promo: QUEEN, flags });
                            }
                        } else {
                            out.push(Move { from, to, promo: 0, flags });
                        }
                    };
                    if let Some(to) = at(f, r + fwd)
                        && self.board[to as usize] == 0
                    {
                        push(to, 0, out);
                        let start = if me { 6 } else { 1 };
                        if v == Variant::Chess
                            && r == start
                            && let Some(to2) = at(f, r + 2 * fwd)
                            && self.board[to2 as usize] == 0
                        {
                            add(to2, FLAG_DOUBLE, out);
                        }
                    }
                    for df in [-1, 1] {
                        if let Some(to) = at(f + df, r + fwd) {
                            if self.color_of(to) == Some(!me) {
                                push(to, FLAG_CAPTURE, out);
                            } else if v == Variant::Chess && to == self.ep {
                                add(to, FLAG_CAPTURE | FLAG_EP, out);
                            }
                        }
                    }
                }
                (KNIGHT, _) => steps(&KNIGHT_D, out),
                (BISHOP, Variant::Chess) => slides(&DIAG, out),
                (BISHOP, Variant::Makruk) => steps(&[(1, 1), (-1, 1), (-1, -1), (1, -1), (0, fwd)], out),
                (ROOK, _) => slides(&ORTH, out),
                (QUEEN, Variant::Chess) => {
                    slides(&ORTH, out);
                    slides(&DIAG, out);
                }
                (QUEEN, Variant::Makruk) => steps(&DIAG, out),
                (KING, v) => {
                    steps(&KING_D, out);
                    if v == Variant::Chess {
                        self.castles(from, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn castles(&self, from: u8, out: &mut Vec<Move>) {
        let (k_bit, q_bit, home) = if self.black { (BK, BQ, 60) } else { (WK, WQ, 4) };
        if from != home || self.in_check() {
            return;
        }
        let empty = |s: u8| self.board[s as usize] == 0;
        let safe = |s: u8| !self.attacked(s, !self.black);
        if self.castling & k_bit != 0 && empty(home + 1) && empty(home + 2) && safe(home + 1) && safe(home + 2) {
            out.push(Move { from, to: home + 2, promo: 0, flags: FLAG_CASTLE });
        }
        if self.castling & q_bit != 0 && empty(home - 1) && empty(home - 2) && empty(home - 3) && safe(home - 1) && safe(home - 2) {
            out.push(Move { from, to: home - 2, promo: 0, flags: FLAG_CASTLE });
        }
    }

    /// The position after `m` (which must come from [`Position::pseudo_moves`]).
    pub fn play(&self, m: Move) -> Position {
        let mut n = self.clone();
        let p = n.board[m.from as usize];
        n.board[m.from as usize] = 0;
        n.board[m.to as usize] = if m.promo != 0 { m.promo | (p & BLACK) } else { p };
        if m.flags & FLAG_EP != 0 {
            let cap = if self.black { m.to + 8 } else { m.to - 8 };
            n.board[cap as usize] = 0;
        }
        if m.flags & FLAG_CASTLE != 0 {
            let (rf, rt) = if m.to > m.from { (m.from + 3, m.from + 1) } else { (m.from - 4, m.from - 1) };
            n.board[rt as usize] = n.board[rf as usize];
            n.board[rf as usize] = 0;
        }
        for (sq, bits) in [(4u8, WK | WQ), (0, WQ), (7, WK), (60, BK | BQ), (56, BQ), (63, BK)] {
            if m.from == sq || m.to == sq {
                n.castling &= !bits;
            }
        }
        n.ep = if m.flags & FLAG_DOUBLE != 0 { (m.from + m.to) / 2 } else { NO_SQ };
        n.halfmove = if kind(p) == PAWN || m.is_capture() { 0 } else { self.halfmove + 1 };
        if self.black {
            n.fullmove += 1;
        }
        n.black = !self.black;
        n
    }

    /// Every legal move.
    pub fn legal_moves(&self) -> Vec<Move> {
        let mut v = Vec::with_capacity(48);
        self.pseudo_moves(&mut v);
        v.retain(|&m| {
            let n = self.play(m);
            !n.attacked(n.king(self.black), n.black)
        });
        v
    }

    pub fn hash(&self) -> u64 {
        let mut h = 0u64;
        for (sq, &p) in self.board.iter().enumerate() {
            if p != 0 {
                h ^= Z[p as usize * 64 + sq];
            }
        }
        if self.black {
            h ^= Z[Z_SIDE];
        }
        h ^= Z[Z_CASTLE + self.castling as usize];
        if self.ep != NO_SQ {
            h ^= Z[Z_EP + (self.ep % 8) as usize];
        }
        h
    }

    /// Standard algebraic notation of a legal move (`Nf3`, `exd5`, `O-O`,
    /// `e8=Q+`; makruk uses S for the khon and M for the met).
    pub fn san(&self, m: Move) -> String {
        let mut s = String::new();
        let p = self.board[m.from as usize];
        let to = square_name(m.to);
        if m.flags & FLAG_CASTLE != 0 {
            s.push_str(if m.to > m.from { "O-O" } else { "O-O-O" });
        } else if kind(p) == PAWN {
            if m.is_capture() {
                s.push((b'a' + m.from % 8) as char);
                s.push('x');
            }
            s.push(to[0] as char);
            s.push(to[1] as char);
            if m.promo != 0 {
                s.push('=');
                s.push(self.letter(m.promo));
            }
        } else {
            s.push(self.letter(kind(p)));
            let others: Vec<Move> = self.legal_moves().into_iter().filter(|o| o.to == m.to && o.from != m.from && self.board[o.from as usize] == p).collect();
            if !others.is_empty() {
                let fa = square_name(m.from);
                if others.iter().all(|o| o.from % 8 != m.from % 8) {
                    s.push(fa[0] as char);
                } else if others.iter().all(|o| o.from / 8 != m.from / 8) {
                    s.push(fa[1] as char);
                } else {
                    s.push(fa[0] as char);
                    s.push(fa[1] as char);
                }
            }
            if m.is_capture() {
                s.push('x');
            }
            s.push(to[0] as char);
            s.push(to[1] as char);
        }
        let n = self.play(m);
        if n.in_check() {
            s.push(if n.legal_moves().is_empty() { '#' } else { '+' });
        }
        s
    }

    /// Find the legal move written `text` in coordinate (`e2e4`, `e7e8q`)
    /// or algebraic notation (`Nf3`, `exd5`, `O-O`; `+`/`#` optional).
    pub fn parse_move(&self, text: &str) -> Option<Move> {
        let t = text.trim().trim_end_matches(['+', '#', '!', '?']);
        if t.is_empty() || t.len() > 10 {
            return None;
        }
        let legal = self.legal_moves();
        if let Some(m) = legal.iter().find(|m| {
            let u = m.uci();
            u == t || (m.promo == QUEEN && self.variant == Variant::Makruk && u[..4] == *t)
        }) {
            return Some(*m);
        }
        let t = t.replace("0-0-0", "O-O-O").replace("0-0", "O-O");
        legal.into_iter().find(|&m| self.san(m).trim_end_matches(['+', '#']) == t)
    }

    /// Material of a side without the king, in pawns (for draw rules).
    fn pieces(&self, black: bool) -> Vec<u8> {
        self.board.iter().filter(|&&p| p != 0 && is_black(p) == black && kind(p) != KING).map(|&p| kind(p)).collect()
    }

    /// Neither side can ever mate.
    pub fn insufficient(&self) -> bool {
        let (w, b) = (self.pieces(false), self.pieces(true));
        let minor = |v: &[u8]| v.is_empty() || (v.len() == 1 && matches!(v[0], KNIGHT | BISHOP));
        match self.variant {
            Variant::Chess => minor(&w) && minor(&b),
            Variant::Makruk => w.is_empty() && b.is_empty(),
        }
    }
}

// ---- games ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The side named won (true: black).
    Checkmate {
        black_won: bool,
    },
    Stalemate,
    /// 50 moves (chess) or 64 moves (makruk's counting, simplified: from
    /// the last capture or pawn move) without progress.
    MoveLimit,
    Repetition,
    Insufficient,
}

impl Outcome {
    pub fn text(&self) -> &'static str {
        match self {
            Outcome::Checkmate { black_won: false } => "checkmate, white wins",
            Outcome::Checkmate { black_won: true } => "checkmate, black wins",
            Outcome::Stalemate => "stalemate, a draw",
            Outcome::MoveLimit => "draw by the move limit",
            Outcome::Repetition => "draw by repetition",
            Outcome::Insufficient => "draw, nobody can mate",
        }
    }
}

/// Plies without capture or pawn move after which the game is drawn.
pub fn move_limit(v: Variant) -> u32 {
    match v {
        Variant::Chess => 100,
        Variant::Makruk => 128,
    }
}

/// A game: the current position and what led to it.
#[derive(Debug, Clone)]
pub struct Game {
    pub pos: Position,
    pub moves: Vec<Move>,
    /// Hashes of every earlier position (for repetition).
    pub history: Vec<u64>,
    /// SAN of each move played.
    pub notation: Vec<String>,
    positions: Vec<Position>,
}

impl Game {
    pub fn new(v: Variant) -> Game {
        Game::from_position(Position::start(v))
    }

    pub fn from_position(pos: Position) -> Game {
        Game { pos, moves: Vec::new(), history: Vec::new(), notation: Vec::new(), positions: Vec::new() }
    }

    /// Play `m` if it is legal; false otherwise (and nothing changes).
    pub fn play(&mut self, m: Move) -> bool {
        if self.outcome().is_some() || !self.pos.legal_moves().contains(&m) {
            return false;
        }
        self.notation.push(self.pos.san(m));
        self.history.push(self.pos.hash());
        self.positions.push(self.pos.clone());
        self.pos = self.pos.play(m);
        self.moves.push(m);
        true
    }

    /// Take back the last move.
    pub fn undo(&mut self) -> bool {
        match self.positions.pop() {
            Some(p) => {
                self.pos = p;
                self.moves.pop();
                self.history.pop();
                self.notation.pop();
                true
            }
            None => false,
        }
    }

    /// How many times the current position occurred before.
    pub fn repetitions(&self) -> usize {
        let h = self.pos.hash();
        self.history.iter().rev().take(self.pos.halfmove as usize).filter(|&&x| x == h).count()
    }

    pub fn outcome(&self) -> Option<Outcome> {
        if self.pos.legal_moves().is_empty() {
            return Some(if self.pos.in_check() { Outcome::Checkmate { black_won: !self.pos.black } } else { Outcome::Stalemate });
        }
        if self.pos.insufficient() {
            return Some(Outcome::Insufficient);
        }
        if self.pos.halfmove >= move_limit(self.pos.variant) {
            return Some(Outcome::MoveLimit);
        }
        if self.repetitions() >= 2 {
            return Some(Outcome::Repetition);
        }
        None
    }
}

/// Count the leaf positions `depth` plies ahead (for checking move generation).
pub fn perft(p: &Position, depth: u32) -> u64 {
    if depth == 0 {
        return 1;
    }
    let moves = p.legal_moves();
    if depth == 1 {
        return moves.len() as u64;
    }
    moves.iter().map(|&m| perft(&p.play(m), depth - 1)).sum()
}
