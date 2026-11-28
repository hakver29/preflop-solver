//! The 169 starting-hand classes. Grid cell (row, col): pairs on the diagonal, suited above, offsuit below.
const RANKS: &[u8; 13] = b"23456789TJQKA";
pub const N: usize = 169;

pub fn class_name(id: usize) -> String {
    let (row, col) = (id / 13, id % 13);
    let (a, b) = (12 - row, 12 - col);
    let (ca, cb) = (RANKS[a] as char, RANKS[b] as char);
    if row == col {
        format!("{ca}{cb}")
    } else if col > row {
        format!("{ca}{cb}s")
    } else {
        format!("{cb}{ca}o")
    }
}

/// Number of concrete combos in a class.
pub fn combo_count(id: usize) -> f32 {
    let (row, col) = (id / 13, id % 13);
    if row == col { 6.0 } else if col > row { 4.0 } else { 12.0 }
}

/// Class of two cards (card = rank * 4 + suit).
pub fn class_of(a: u8, b: u8) -> usize {
    let (ra, rb) = ((a / 4) as usize, (b / 4) as usize);
    let (hi, lo) = if ra >= rb { (ra, rb) } else { (rb, ra) };
    if hi == lo {
        (12 - hi) * 13 + (12 - hi)
    } else if a % 4 == b % 4 {
        (12 - hi) * 13 + (12 - lo)
    } else {
        (12 - lo) * 13 + (12 - hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classes() {
        let c = |r: u8, s: u8| r * 4 + s;
        assert_eq!(class_name(class_of(c(12, 0), c(12, 1))), "AA");
        assert_eq!(class_name(class_of(c(12, 0), c(11, 0))), "AKs");
        assert_eq!(class_name(class_of(c(11, 1), c(12, 0))), "AKo");
        assert_eq!(class_name(class_of(c(0, 1), c(5, 0))), "72o");
        let mut seen = [false; N];
        for a in 0..52u8 { for b in 0..52u8 { if a != b { seen[class_of(a, b)] = true; } } }
        assert!(seen.iter().all(|&x| x));
    }
}
