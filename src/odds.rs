//! Exact Texas Hold'em equity: enumerates every possible completion of the board.
use crate::eval::evaluate;

const RANKS: &[u8; 13] = b"23456789TJQKA";
const SUITS: &[u8; 4] = b"cdhs";

pub struct Equity { pub win: f64, pub tie: f64, pub equity: f64 }

/// Parses cards like "AsKh" or "Qs 7h 2c" (rank 2-9 T J Q K A, suit c d h s). Card = rank * 4 + suit.
pub fn parse_cards(s: &str) -> Result<Vec<u8>, String> {
    let chars: Vec<char> = s.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if chars.len() % 2 != 0 { return Err(format!("Cannot read cards in \"{s}\"")); }
    chars.chunks(2).map(|p| {
        let r = RANKS.iter().position(|&x| x as char == p[0].to_ascii_uppercase());
        let u = SUITS.iter().position(|&x| x as char == p[1].to_ascii_lowercase());
        match (r, u) {
            (Some(r), Some(u)) => Ok((r * 4 + u) as u8),
            _ => Err(format!("Unknown card \"{}{}\" (use e.g. As, Td, 7h)", p[0], p[1])),
        }
    }).collect()
}

/// Name of a card, for example "As".
pub fn card_name(c: u8) -> String { format!("{}{}", RANKS[(c / 4) as usize] as char, SUITS[(c % 4) as usize] as char) }

/// Equity of each hand against the others, given 0 to 5 known board cards.
/// Returns the results and the number of boards enumerated.
pub fn equity(hands: &[[u8; 2]], board: &[u8]) -> Result<(Vec<Equity>, u64), String> {
    let n = hands.len();
    if !(2..=6).contains(&n) { return Err("Use between 2 and 6 players".into()); }
    if board.len() > 5 || board.len() == 1 || board.len() == 2 {
        return Err("The board must have 0, 3, 4 or 5 cards".into());
    }
    let mut used = [false; 52];
    for &c in hands.iter().flatten().chain(board) {
        if std::mem::replace(&mut used[c as usize], true) {
            return Err("The same card is used more than once".into());
        }
    }
    let deck: Vec<u8> = (0..52u8).filter(|&c| !used[c as usize]).collect();
    let need = 5 - board.len();

    let mut win = vec![0u64; n];
    let mut tie = vec![0u64; n];
    let mut eq = vec![0f64; n];
    let mut total = 0u64;
    let mut full = [0u8; 5];
    full[..board.len()].copy_from_slice(board);

    // Iterative enumeration of all `need`-card combinations from the deck.
    let mut idx: Vec<usize> = (0..need).collect();
    loop {
        for (k, &i) in idx.iter().enumerate() { full[board.len() + k] = deck[i]; }
        let scores: Vec<u32> = hands.iter().map(|h| {
            evaluate(&[h[0], h[1], full[0], full[1], full[2], full[3], full[4]])
        }).collect();
        let best = *scores.iter().max().unwrap();
        let winners = scores.iter().filter(|&&s| s == best).count();
        for (p, &s) in scores.iter().enumerate() {
            if s == best {
                if winners == 1 { win[p] += 1 } else { tie[p] += 1 }
                eq[p] += 1.0 / winners as f64;
            }
        }
        total += 1;

        // Advance to the next combination.
        let mut k = need;
        loop {
            if k == 0 { return Ok(finish(win, tie, eq, total)); }
            k -= 1;
            if idx[k] < deck.len() - (need - k) { break; }
        }
        idx[k] += 1;
        for j in k + 1..need { idx[j] = idx[j - 1] + 1; }
    }
}

fn finish(win: Vec<u64>, tie: Vec<u64>, eq: Vec<f64>, total: u64) -> (Vec<Equity>, u64) {
    let t = total as f64;
    let out = (0..win.len()).map(|p| Equity { win: win[p] as f64 / t, tie: tie[p] as f64 / t, equity: eq[p] / t }).collect();
    (out, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn h(s: &str) -> [u8; 2] { let c = parse_cards(s).unwrap(); [c[0], c[1]] }
    #[test]
    fn aces_vs_kings() {
        let (r, total) = equity(&[h("AsAh"), h("KsKh")], &[]).unwrap();
        assert!(total > 1_000_000);
        assert!((r[0].equity - 0.82).abs() < 0.01, "{}", r[0].equity);
        assert!((r[0].equity + r[1].equity - 1.0).abs() < 1e-9);
    }
    #[test]
    fn river_is_deterministic() {
        let b = parse_cards("2c7d9hJsKd").unwrap();
        let (r, total) = equity(&[h("AsAh"), h("QsQh")], &b).unwrap();
        assert_eq!(total, 1);
        assert_eq!(r[0].win, 1.0);
    }
    #[test]
    fn rejects_duplicates() {
        assert!(equity(&[h("AsAh"), h("AsKh")], &[]).is_err());
    }
}
