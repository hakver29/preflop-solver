//! 7-card poker hand evaluator. Cards are 0..52: rank = c / 4 (0 = deuce .. 12 = ace), suit = c % 4.

fn straight_high(mask: u16) -> Option<u32> {
    // Ace-low: treat ace as rank -1 too.
    let m = ((mask as u32) << 1) | ((mask >> 12) as u32 & 1);
    for hi in (4..=13).rev() {
        let window = 0b11111u32 << (hi - 4);
        if m & window == window {
            return Some(hi as u32 - 1);
        }
    }
    None
}

fn top_n(mask: u16, n: usize) -> u32 {
    let mut out = 0;
    let mut k = 0;
    for r in (0..13).rev() {
        if k == n {
            break;
        }
        if mask & (1 << r) != 0 {
            out = (out << 4) | r as u32;
            k += 1;
        }
    }
    out
}

pub fn evaluate(cards: &[u8; 7]) -> u32 {
    let mut cnt = [0u8; 13];
    let mut suits = [0u16; 4];
    for &c in cards {
        cnt[(c / 4) as usize] += 1;
        suits[(c % 4) as usize] |= 1 << (c / 4);
    }
    for s in suits {
        if s.count_ones() >= 5 {
            if let Some(h) = straight_high(s) {
                return (8 << 20) | h;
            }
            return (5 << 20) | top_n(s, 5);
        }
    }
    let (mut quad, mut trips, mut pairs) = (None, Vec::<u32>::new(), Vec::<u32>::new());
    let mut all = 0u16;
    for r in (0..13).rev() {
        if cnt[r] > 0 {
            all |= 1 << r;
        }
        match cnt[r] {
            4 => quad = Some(r as u32),
            3 => trips.push(r as u32),
            2 => pairs.push(r as u32),
            _ => {}
        }
    }
    let kick = |excl: &[u32], n: usize| -> u32 {
        let mut m = all;
        for &e in excl {
            m &= !(1 << e);
        }
        top_n(m, n)
    };
    if let Some(q) = quad {
        return (7 << 20) | (q << 4) | kick(&[q], 1);
    }
    if !trips.is_empty() && (trips.len() > 1 || !pairs.is_empty()) {
        let t = trips[0];
        let p = if trips.len() > 1 { trips[1].max(pairs.first().copied().unwrap_or(0)) } else { pairs[0] };
        return (6 << 20) | (t << 4) | p;
    }
    if let Some(h) = straight_high(all) {
        return (4 << 20) | h;
    }
    if let Some(&t) = trips.first() {
        return (3 << 20) | (t << 8) | kick(&[t], 2);
    }
    if pairs.len() >= 2 {
        let (a, b) = (pairs[0], pairs[1]);
        return (2 << 20) | (a << 8) | (b << 4) | kick(&[a, b], 1);
    }
    if let Some(&p) = pairs.first() {
        return (1 << 20) | (p << 12) | kick(&[p], 3);
    }
    top_n(all, 5)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(r: u8, s: u8) -> u8 { r * 4 + s }
    #[test]
    fn ordering() {
        let quads = [c(12,0),c(12,1),c(12,2),c(12,3),c(0,0),c(1,1),c(2,2)];
        let full = [c(11,0),c(11,1),c(11,2),c(10,3),c(10,0),c(1,1),c(2,2)];
        let wheel = [c(12,0),c(0,1),c(1,2),c(2,3),c(3,0),c(8,1),c(9,2)];
        let flush = [c(12,0),c(9,0),c(7,0),c(4,0),c(2,0),c(0,1),c(1,2)];
        let pair = [c(12,0),c(12,1),c(7,2),c(4,3),c(2,0),c(0,1),c(1,2)];
        let sf = [c(5,2),c(6,2),c(7,2),c(8,2),c(9,2),c(0,1),c(1,3)];
        let v: Vec<u32> = [pair, wheel, flush, full, quads, sf].iter().map(evaluate).collect();
        assert!(v.windows(2).all(|w| w[0] < w[1]), "{v:?}");
    }
}
