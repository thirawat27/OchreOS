//! Move generation checked against the published perft counts, the rules
//! particular to makruk, notation, FEN refusals, ends of games, and the
//! engine (finds mates, never plays an illegal move, always finishes).

use chess_rules::search::{self, EASY, HARD, Level, MEDIUM};
use chess_rules::*;

fn chess(fen: &str) -> Position {
    Position::from_fen(fen, Variant::Chess).unwrap()
}
fn makruk(fen: &str) -> Position {
    Position::from_fen(fen, Variant::Makruk).unwrap()
}

#[test]
fn perft_chess_start() {
    let p = Position::start(Variant::Chess);
    assert_eq!([1, 2, 3, 4].map(|d| perft(&p, d)), [20, 400, 8902, 197_281]);
}

#[test]
fn perft_chess_tricky_positions() {
    // Castling, en passant, promotions, pins ("Kiwipete" and friends).
    let kiwi = chess("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1");
    assert_eq!([1, 2, 3].map(|d| perft(&kiwi, d)), [48, 2039, 97_862]);
    let p3 = chess("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1");
    assert_eq!([1, 2, 3, 4].map(|d| perft(&p3, d)), [14, 191, 2812, 43_238]);
    let p4 = chess("r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1");
    assert_eq!([1, 2, 3].map(|d| perft(&p4, d)), [6, 264, 9467]);
    let p5 = chess("rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8");
    assert_eq!([1, 2, 3].map(|d| perft(&p5, d)), [44, 1486, 62_379]);
}

#[test]
fn makruk_rules() {
    let p = Position::start(Variant::Makruk);
    assert_eq!(p.fen(), MAKRUK_START);
    // Counted by hand: 8 bia x 1, ma 2 x 1, khon 2 x 3, met 2, khun 3, ruea 2 x 1.
    let moves = p.legal_moves();
    let count = |from: &str| moves.iter().filter(|m| m.from == parse_square(from).unwrap()).count();
    assert_eq!(count("a3"), 1); // bia: one step, no double step
    assert_eq!(count("b1"), 1); // ma: a3 and c3 hold its own bia, only d2
    assert_eq!(count("c1"), 3); // khon: b2, d2, c2
    assert_eq!(count("e1"), 2); // met: d2, f2
    assert_eq!(count("d1"), 3); // khun: c2, d2, e2
    assert_eq!(moves.len(), 23);
    // The khon cannot step backwards straight; the met never moves straight.
    let k = makruk("4k3/8/8/8/3S4/8/8/4K3 w - - 0 1");
    let to: Vec<String> = k.legal_moves().iter().filter(|m| m.from == parse_square("d4").unwrap()).map(|m| m.uci()[2..].to_string()).collect();
    let mut to = to;
    to.sort();
    assert_eq!(to, ["c3", "c5", "d5", "e3", "e5"]);
    let m = makruk("4k3/8/8/8/3M4/8/8/4K3 w - - 0 1");
    assert_eq!(m.legal_moves().iter().filter(|x| x.from == parse_square("d4").unwrap()).count(), 4);
    // A black khon steps "ahead" downwards.
    let kb = makruk("4k3/8/8/3s4/8/8/8/4K3 b - - 0 1");
    assert!(kb.parse_move("d5d4").is_some());
    assert!(kb.parse_move("d5d6").is_none());
    // A bia becomes a met on the sixth rank (white) and third (black).
    let w = makruk("4k3/8/8/3P4/8/8/8/4K3 w - - 0 1");
    let mv = w.parse_move("d5d6").unwrap();
    assert_eq!(mv.promo, QUEEN);
    assert_eq!(w.san(mv), "d6=M");
    let b = makruk("4k3/8/8/8/3p4/8/8/4K3 b - - 0 1");
    assert_eq!(b.parse_move("d4d3").unwrap().promo, QUEEN);
    // No castling, no double step, no en passant in makruk.
    assert!(Position::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", Variant::Makruk).is_err());
    assert!(Position::from_fen("4k3/8/8/8/8/8/8/4K3 w - e6 0 1", Variant::Makruk).is_err());
    // The khon gives check straight ahead, the met only diagonally.
    assert!(makruk("8/8/8/3k4/3S4/8/8/4K3 b - - 0 1").in_check());
    assert!(!makruk("8/8/8/3k4/3M4/8/8/4K3 b - - 0 1").in_check());
    assert!(makruk("8/8/8/3k4/2M5/8/8/4K3 b - - 0 1").in_check());
    // The counts other makruk engines publish for the start position.
    assert_eq!([1, 2, 3, 4].map(|d| perft(&p, d)), [23, 529, 12_012, 273_026]);
}

#[test]
fn notation_and_parsing() {
    let p = Position::start(Variant::Chess);
    let e4 = p.parse_move("e4").unwrap();
    assert_eq!(e4.uci(), "e2e4");
    assert_eq!(p.san(p.parse_move("g1f3").unwrap()), "Nf3");
    for bad in ["", "e5", "Ke2", "e2e5", "z9z9", "Nf6", "O-O", "e2e4e4e4e4e4", "e7e5"] {
        assert!(p.parse_move(bad).is_none(), "{bad} accepted");
    }
    // Disambiguation: two rooks on one rank.
    let r = chess("4k3/8/8/8/8/8/4K3/R6R w - - 0 1");
    assert_eq!(r.san(r.parse_move("a1d1").unwrap()), "Rad1");
    let r2 = chess("4k3/8/8/8/R7/8/8/R3K3 w - - 0 1");
    assert_eq!(r2.san(r2.parse_move("a1a2").unwrap()), "R1a2");
    // Castling and checkmate marks.
    let c = chess("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
    assert_eq!(c.san(c.parse_move("O-O").unwrap()), "O-O");
    assert_eq!(c.san(c.parse_move("0-0-0").unwrap()), "O-O-O");
    let mate = chess("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1");
    assert_eq!(mate.san(mate.parse_move("a1a8").unwrap()), "Ra8#");
    // FEN round trip.
    for fen in [CHESS_START, "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1"] {
        assert_eq!(chess(fen).fen(), fen);
    }
}

#[test]
fn fen_refusals() {
    let bad = [
        "",
        "8/8/8/8/8/8/8/8 w - - 0 1",                                // no kings
        "4k3/8/8/8/8/8/8/4K2K w - - 0 1",                           // two white kings
        "4k3/8/8/8/8/8/8/4K3 x - - 0 1",                            // side
        "4k3/8/8/8/8/8/8/4K3 w KQ - 0 1",                           // castling without rooks
        "4k3/8/8/8/8/8/8/4K3 w - e4 0 1",                           // en passant rank
        "4k3/8/8/8/8/8/8/4K3 w - - x 1",                            // counter
        "4k3/8/8/8/8/8/8/4K4 w - - 0 1",                            // 9 files
        "4k3/8/8/8/8/8/8 w - - 0 1",                                // 7 ranks
        "4k3/8/8/8/8/8/8/4KX2 w - - 0 1",                           // unknown piece
        "4k3/8/8/8/8/8/8/P3K3 w - - 0 1",                           // pawn on the first rank
        "4k3/4R3/8/8/8/8/8/4K3 w - - 0 1",                          // black in check, white to move
        "4k3/8/8/8/8/8/8/4K3 w - - 0 1 extra",                      // 7 fields
        "4k3/8/8/8/8/8/8/4K3 w KK - 0 1",                           // repeated right
        "rnbqkbnr/pppppppp/9/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1", // 9
        "4k3/8/8/8/8/8/8/4K3 w - - 0 99999999999",                  // huge
    ];
    for f in bad {
        assert!(Position::from_fen(f, Variant::Chess).is_err(), "{f:?} accepted");
    }
    assert!(Position::from_fen("4k3/8/8/8/8/8/8/4S3 w - - 0 1", Variant::Chess).is_err());
}

#[test]
fn ends_of_games() {
    // Fool's mate.
    let mut g = Game::new(Variant::Chess);
    for m in ["f3", "e5", "g4", "Qh4"] {
        let mv = g.pos.parse_move(m).unwrap();
        assert!(g.play(mv));
    }
    assert_eq!(g.outcome(), Some(Outcome::Checkmate { black_won: true }));
    assert_eq!(g.notation.last().unwrap(), "Qh4#");
    // No move after the end; an illegal move is refused without change.
    let any = Move { from: 0, to: 8, promo: 0, flags: 0 };
    assert!(!g.play(any));
    assert!(g.undo());
    assert_eq!(g.outcome(), None);
    assert!(!g.play(Move { from: 12, to: 44, promo: 0, flags: 0 }));
    // Stalemate.
    let s = Game::from_position(chess("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1"));
    assert_eq!(s.outcome(), Some(Outcome::Stalemate));
    // Insufficient material.
    assert_eq!(Game::from_position(chess("7k/8/6K1/8/8/8/8/6N1 b - - 0 1")).outcome(), Some(Outcome::Insufficient));
    assert_eq!(Game::from_position(makruk("7k/8/6K1/8/8/8/8/8 b - - 0 1")).outcome(), Some(Outcome::Insufficient));
    // Repetition: knights out and back twice.
    let mut r = Game::new(Variant::Chess);
    for _ in 0..2 {
        for m in ["Nf3", "Nf6", "Ng1", "Ng8"] {
            let mv = r.pos.parse_move(m).unwrap();
            assert!(r.play(mv));
        }
    }
    assert_eq!(r.outcome(), Some(Outcome::Repetition));
    // The move limit.
    assert_eq!(Game::from_position(chess("7k/8/6K1/8/8/8/8/6R1 b - - 100 80")).outcome(), Some(Outcome::MoveLimit));
    assert_eq!(Game::from_position(makruk("7k/8/6K1/8/8/8/8/6R1 b - - 127 80")).outcome(), None);
    assert_eq!(Game::from_position(makruk("7k/8/6K1/8/8/8/8/6R1 b - - 128 80")).outcome(), Some(Outcome::MoveLimit));
}

#[test]
fn engine_finds_mates_and_wins_material() {
    let lv = Level { depth: 4, nodes: 500_000, time_ms: 0, margin: 0 };
    // Mate in one (back rank).
    let g = Game::from_position(chess("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1"));
    let f = search::best_move(&g, lv, None, 1).unwrap();
    assert_eq!(f.mv.uci(), "a1a8");
    assert!(f.score > search::MATE - 10);
    // Mate in two: Qh5+ ... (a known pattern) — just check a mate score.
    let g2 = Game::from_position(chess("r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4"));
    let f2 = search::best_move(&g2, lv, None, 1).unwrap();
    assert_eq!(f2.mv.uci(), "h5f7");
    // Makruk: a hanging ruea is taken.
    let g3 = Game::from_position(makruk("4k3/8/8/3r4/8/2N5/8/4K3 w - - 0 1"));
    let f3 = search::best_move(&g3, lv, None, 1).unwrap();
    assert_eq!(f3.mv.uci(), "c3d5");
    // Nothing to do in a finished game.
    let over = Game::from_position(chess("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1"));
    assert!(search::best_move(&over, lv, None, 1).is_none());
}

#[test]
fn engine_respects_its_budget() {
    let g = Game::new(Variant::Chess);
    let f = search::best_move(&g, Level { depth: 60, nodes: 5_000, time_ms: 0, margin: 0 }, None, 1).unwrap();
    assert!(f.nodes <= 5_100, "{} nodes", f.nodes);
    assert!(g.pos.legal_moves().contains(&f.mv));
    // A clock that has already run out still yields a legal move.
    let late = || 1_000_000u64;
    let f = search::best_move(&g, Level { depth: 60, nodes: u64::MAX, time_ms: 0, margin: 0 }, Some(&late), 1).unwrap();
    assert!(g.pos.legal_moves().contains(&f.mv));
    assert!(search::level("hard").is_some() && search::level("silly").is_none());
    let _ = (EASY, MEDIUM, HARD);
}

#[test]
fn engine_versus_engine_games_end_legally() {
    for (i, v) in [Variant::Makruk, Variant::Chess, Variant::Makruk, Variant::Chess].into_iter().enumerate() {
        let mut g = Game::new(v);
        let lv = [EASY, Level { depth: 2, nodes: 3000, time_ms: 0, margin: 40 }][i % 2];
        let mut plies = 0;
        while g.outcome().is_none() && plies < 400 {
            let f = search::best_move(&g, lv, None, (i * 1000 + plies) as u64).unwrap();
            assert!(g.play(f.mv), "illegal engine move {} in {}", f.mv.uci(), g.pos.fen());
            plies += 1;
        }
        // Either over by a rule or stopped at 400 plies; the position stays valid.
        assert!(Position::from_fen(&g.pos.fen(), v).is_ok());
    }
}
