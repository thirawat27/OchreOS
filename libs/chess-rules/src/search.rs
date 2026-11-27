//! The playing engine: iterative-deepening alpha-beta (negamax) with a
//! capture search at the leaves, check extension, killer moves and
//! most-valuable-victim ordering; a hand-made evaluation (material, piece
//! squares, driving a lone king to the edge). The work is bounded by a node
//! budget and, if given, a clock, so it always answers.

use alloc::vec::Vec;

use crate::*;

pub const MATE: i32 = 30_000;

/// How hard the engine tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub depth: u32,
    pub nodes: u64,
    pub time_ms: u64,
    /// Moves within this many centipawns of the best may be chosen at random.
    pub margin: i32,
}

pub const EASY: Level = Level { depth: 2, nodes: 4_000, time_ms: 300, margin: 120 };
pub const MEDIUM: Level = Level { depth: 4, nodes: 60_000, time_ms: 1_000, margin: 15 };
pub const HARD: Level = Level { depth: 32, nodes: 2_000_000, time_ms: 2_000, margin: 0 };

/// A level by name.
pub fn level(name: &str) -> Option<Level> {
    match name {
        "easy" => Some(EASY),
        "medium" => Some(MEDIUM),
        "hard" => Some(HARD),
        _ => None,
    }
}

/// Piece values in centipawns: [chess, makruk] per kind.
fn value(k: u8, v: Variant) -> i32 {
    match (k, v) {
        (PAWN, _) => 100,
        (KNIGHT, Variant::Chess) => 320,
        (BISHOP, Variant::Chess) => 330,
        (ROOK, _) => 500,
        (QUEEN, Variant::Chess) => 900,
        (KNIGHT, Variant::Makruk) => 300,
        (BISHOP, Variant::Makruk) => 250,
        (QUEEN, Variant::Makruk) => 200,
        _ => 0,
    }
}

/// Distance from the centre (0 in the middle four squares, 6 in a corner).
fn edge(sq: u8) -> i32 {
    let f = file(sq) as i32;
    let r = rank(sq) as i32;
    let df = if f < 4 { 3 - f } else { f - 4 };
    let dr = if r < 4 { 3 - r } else { r - 4 };
    df + dr
}

/// Square bonus of a piece of `kind` on `sq` seen from its own side.
fn square_bonus(k: u8, sq: u8, black: bool, v: Variant, endgame: bool) -> i32 {
    let r = if black { 7 - rank(sq) as i32 } else { rank(sq) as i32 };
    let centre = 6 - edge(sq);
    match k {
        PAWN => {
            let start = if v == Variant::Chess { 1 } else { 2 };
            let adv = (r - start).max(0);
            adv * if endgame { 14 } else { 6 } + if (2..=5).contains(&file(sq)) { 4 } else { 0 }
        }
        KNIGHT => centre * 6 - if r == 0 { 10 } else { 0 },
        BISHOP => centre * if v == Variant::Chess { 3 } else { 4 },
        ROOK => {
            if r == 6 {
                12
            } else {
                0
            }
        }
        QUEEN => centre * if v == Variant::Chess { 1 } else { 4 },
        KING => {
            if endgame {
                centre * 6
            } else {
                -centre * 4 - if r > 1 { 20 } else { 0 }
            }
        }
        _ => 0,
    }
}

/// Score for the side to move, in centipawns.
pub fn evaluate(p: &Position) -> i32 {
    let v = p.variant;
    let mut material = [0i32; 2];
    for &pc in p.board.iter() {
        if pc != 0 && kind(pc) != KING {
            material[is_black(pc) as usize] += value(kind(pc), v);
        }
    }
    let endgame = material[0].min(material[1]) <= if v == Variant::Chess { 1300 } else { 800 };
    let mut score = [0i32; 2];
    for (sq, &pc) in p.board.iter().enumerate() {
        if pc == 0 {
            continue;
        }
        let b = is_black(pc);
        score[b as usize] += value(kind(pc), v) + square_bonus(kind(pc), sq as u8, b, v, endgame);
    }
    let mut s = score[0] - score[1];
    // Mating: the stronger side drives the other king to the edge and
    // brings its own king closer.
    let diff = material[0] - material[1];
    if diff.abs() >= 200 && material[0].min(material[1]) <= 300 {
        let (strong, weak) = if diff > 0 { (false, true) } else { (true, false) };
        let (ks, kw) = (p.king(strong), p.king(weak));
        let dist = (file(ks) - file(kw)).abs().max((rank(ks) - rank(kw)).abs()) as i32;
        let bonus = edge(kw) * 12 + (7 - dist) * 6;
        s += if strong { -bonus } else { bonus };
    }
    if p.black { -s } else { s }
}

/// What the search found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub mv: Move,
    pub score: i32,
    pub depth: u32,
    pub nodes: u64,
}

struct Searcher<'a> {
    nodes: u64,
    limit: u64,
    deadline: Option<u64>,
    clock: Option<&'a dyn Fn() -> u64>,
    stopped: bool,
    killers: [[Move; 2]; 64],
    /// Hashes of the game so far and of the current search path.
    path: Vec<u64>,
}

impl Searcher<'_> {
    fn out_of_time(&mut self) -> bool {
        if self.stopped {
            return true;
        }
        if self.nodes >= self.limit {
            self.stopped = true;
        } else if self.nodes & 1023 == 0
            && let (Some(c), Some(d)) = (self.clock, self.deadline)
            && c() >= d
        {
            self.stopped = true;
        }
        self.stopped
    }

    fn order(&self, p: &Position, moves: &mut [Move], ply: usize, first: Option<Move>) {
        let killers = self.killers.get(ply).copied().unwrap_or_default();
        moves.sort_by_cached_key(|m| {
            if Some(*m) == first {
                return i32::MIN;
            }
            let mut k = 0;
            if m.is_capture() {
                let victim = if m.flags & FLAG_EP != 0 { PAWN } else { kind(p.board[m.to as usize]) };
                k -= 10 * value(victim, p.variant) - value(kind(p.board[m.from as usize]), p.variant) / 10 + 100_000;
            }
            if m.promo != 0 {
                k -= 50_000 + value(m.promo, p.variant);
            }
            if killers.contains(m) {
                k -= 1_000;
            }
            k
        });
    }

    fn quiesce(&mut self, p: &Position, mut alpha: i32, beta: i32, qply: u32) -> i32 {
        self.nodes += 1;
        if self.out_of_time() {
            return 0;
        }
        let stand = evaluate(p);
        if stand >= beta || qply >= 8 {
            return stand;
        }
        alpha = alpha.max(stand);
        let mut moves = Vec::with_capacity(32);
        p.pseudo_moves(&mut moves);
        moves.retain(|m| m.is_capture() || m.promo != 0);
        self.order(p, &mut moves, 63, None);
        for m in moves {
            let n = p.play(m);
            if n.attacked(n.king(p.black), n.black) {
                continue;
            }
            let s = -self.quiesce(&n, -beta, -alpha, qply + 1);
            if self.stopped {
                return 0;
            }
            if s >= beta {
                return s;
            }
            alpha = alpha.max(s);
        }
        alpha
    }

    fn negamax(&mut self, p: &Position, depth: u32, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        self.nodes += 1;
        if self.out_of_time() {
            return 0;
        }
        let h = p.hash();
        if ply > 0 {
            // A repeated position or the move limit: a draw.
            let back = (p.halfmove as usize).min(self.path.len());
            if self.path[self.path.len() - back..].contains(&h) || p.halfmove >= move_limit(p.variant) || p.insufficient() {
                return 0;
            }
        }
        let check = p.in_check();
        let depth = if check && ply < 40 { depth + 1 } else { depth };
        if depth == 0 {
            return self.quiesce(p, alpha, beta, 0);
        }
        let mut moves = Vec::with_capacity(48);
        p.pseudo_moves(&mut moves);
        self.order(p, &mut moves, ply, None);
        let mut legal = 0;
        let mut best = -MATE - 1;
        self.path.push(h);
        for m in moves {
            let n = p.play(m);
            if n.attacked(n.king(p.black), n.black) {
                continue;
            }
            legal += 1;
            let s = -self.negamax(&n, depth - 1, -beta, -alpha, ply + 1);
            if self.stopped {
                self.path.pop();
                return 0;
            }
            best = best.max(s);
            if s > alpha {
                alpha = s;
            }
            if alpha >= beta {
                if !m.is_capture() && ply < 64 && self.killers[ply][0] != m {
                    self.killers[ply][1] = self.killers[ply][0];
                    self.killers[ply][0] = m;
                }
                break;
            }
        }
        self.path.pop();
        if legal == 0 {
            return if check { -MATE + ply as i32 } else { 0 };
        }
        best
    }
}

/// Choose a move for the side to move in `game`. `clock` gives the time in
/// milliseconds (any origin) for the level's time limit; `seed` picks among
/// moves of nearly equal score (the level's margin). None if the game is over.
pub fn best_move(game: &Game, lv: Level, clock: Option<&dyn Fn() -> u64>, seed: u64) -> Option<Found> {
    let p = &game.pos;
    let mut root = p.legal_moves();
    if root.is_empty() {
        return None;
    }
    let mut s = Searcher {
        nodes: 0,
        limit: lv.nodes.max(1),
        deadline: clock.map(|c| c() + lv.time_ms),
        clock,
        stopped: false,
        killers: [[Move::default(); 2]; 64],
        path: game.history.clone(),
    };
    let mut best: Option<(Move, i32, u32)> = None;
    let mut scored: Vec<(Move, i32)> = Vec::new();
    for depth in 1..=lv.depth.max(1) {
        let first = best.map(|b| b.0);
        s.order(p, &mut root, 0, first);
        let mut this: Vec<(Move, i32)> = Vec::new();
        let mut alpha = -MATE - 1;
        s.path.push(p.hash());
        for &m in &root {
            // A full window for the randomised levels, so every root score is exact.
            let a = if lv.margin > 0 { -MATE - 1 } else { alpha };
            let sc = -s.negamax(&p.play(m), depth - 1, -MATE - 1, -a, 1);
            if s.stopped {
                break;
            }
            this.push((m, sc));
            alpha = alpha.max(sc);
        }
        s.path.pop();
        if s.stopped && this.is_empty() {
            break;
        }
        // The first move with the highest score (later moves searched with a
        // narrow window only return bounds, which may tie it). A partly
        // searched depth still counts when its best beats the last one.
        let top = this.iter().fold(None::<(Move, i32)>, |acc, &(m, sc)| match acc {
            Some((_, b)) if b >= sc => acc,
            _ => Some((m, sc)),
        });
        if let Some((m, sc)) = top
            && (!s.stopped || best.is_none_or(|b| sc > b.1 || m == b.0))
        {
            best = Some((m, sc, depth));
            if !s.stopped {
                scored = this;
            }
        }
        if s.stopped || best.is_some_and(|b| b.1.abs() >= MATE - 100) {
            break;
        }
    }
    let (mut mv, score, depth) = best.unwrap_or((root[0], 0, 0));
    if lv.margin > 0 && !scored.is_empty() {
        let top = scored.iter().map(|x| x.1).max().unwrap_or(score);
        let near: Vec<Move> = scored.iter().filter(|x| x.1 >= top - lv.margin).map(|x| x.0).collect();
        let r = crate::search::mix(seed ^ p.hash());
        mv = near[(r % near.len() as u64) as usize];
    }
    Some(Found { mv, score, depth, nodes: s.nodes })
}

pub(crate) fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}
