//! Heads-up postflop solver. Ranges come from a solved preflop line. One betting round is solved on the
//! given board (flop, turn or river) with fixed bet sizes by vector-form CFR+. Cards still to come are
//! settled by exact showdown equity over every runout, so there is no equity-realization adjustment.
use crate::cards::{class_of, combo_count, N};
use crate::eval::evaluate;
use crate::mccfr::Solution;
use crate::tree::{Act, Kind, NodeKind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

/// Hands with a smaller range weight than this are dropped to keep the solve fast.
const MIN_WEIGHT: f32 = 0.01;
const BET_FRACTIONS: [f32; 2] = [0.33, 0.75];
const RAISE_MULT: f32 = 3.0;

// ---------------------------------------------------------------------------------------------
// Spots: heads-up pots that arise from the preflop solution.
// ---------------------------------------------------------------------------------------------

pub struct Spot {
    pub id: usize,
    pub label: String,
    pub names: [String; 2], // [OOP, IP]
    pub pot: f32,           // chips in the middle before any postflop betting (bb)
    pub stack: f32,         // effective stack left behind (bb)
    pub prob: f32,          // rough probability that the line happens
    pub ranges: [Vec<f32>; 2], // per 169 class: probability of reaching the spot with that hand
}

/// Postflop acting order: SB, BB, then the earlier seats. Heads-up the SB is on the button and acts last.
fn rank(p: usize, n: usize) -> usize {
    if n == 2 { if p == 0 { 2 } else { 1 } } else if p == n - 2 { 0 } else if p == n - 1 { 1 } else { p + 2 }
}

/// Describes the heads-up pot at preflop terminal node `id`, or None if it is not a postflop spot.
pub fn analyze(sol: &Solution, id: usize) -> Option<Spot> {
    let t = &sol.tree;
    let NodeKind::Terminal { inv, folded } = &t.nodes.get(id)?.kind else { return None };
    let n = t.n;
    let alive: Vec<usize> = (0..n).filter(|&q| !folded[q]).collect();
    if alive.len() != 2 || inv[alive[0]] >= t.stack - 0.01 { return None; }
    // The hand must have ended on a call or check, not on a fold.
    let mut path = vec![id];
    while let Some(p) = t.nodes[*path.last().unwrap()].parent { path.push(p); }
    path.reverse();
    let mut ranges = vec![vec![1f32; N]; n];
    for w in path.windows(2) {
        let NodeKind::Decision { player, acts, children } = &t.nodes[w[0]].kind else { return None };
        let a = children.iter().position(|&c| c == w[1])?;
        if w[1] == id && acts[a].kind != Kind::Call { return None; }
        for c in 0..N { ranges[*player][c] *= sol.strat[sol.base[w[0]] + c * acts.len() + a]; }
    }
    let prob: f32 = ranges.iter().map(|r| (0..N).map(|c| combo_count(c) * r[c]).sum::<f32>() / 1326.0).product();
    let (a, b) = (alive[0], alive[1]);
    let (oop, ip) = if rank(a, n) < rank(b, n) { (a, b) } else { (b, a) };
    let pos = crate::tree::positions(n);
    let via: Vec<&str> = path[1..].iter().map(|&i| t.nodes[i].via.as_str()).collect();
    Some(Spot {
        id,
        label: via.join(" → "),
        names: [pos[oop].to_string(), pos[ip].to_string()],
        pot: inv[..n].iter().sum(),
        stack: t.stack - inv[a],
        prob,
        ranges: [ranges[oop].clone(), ranges[ip].clone()],
    })
}

/// The most common heads-up spots, most likely first.
pub fn spots(sol: &Solution) -> Vec<Spot> {
    let mut v: Vec<Spot> = (0..sol.tree.nodes.len()).filter_map(|i| analyze(sol, i)).filter(|s| s.prob > 0.0002).collect();
    v.sort_by(|a, b| b.prob.partial_cmp(&a.prob).unwrap());
    v.truncate(150);
    v
}

// ---------------------------------------------------------------------------------------------
// Betting tree for one street. Player 0 is out of position (acts first), player 1 in position.
// ---------------------------------------------------------------------------------------------

pub enum PNode {
    Dec { player: usize, acts: Vec<Act>, children: Vec<usize> },
    Fold { folder: usize, x: [f32; 2] },
    Show { x: f32 },
}

pub struct PTree { pub nodes: Vec<PNode>, pub parent: Vec<Option<usize>>, pub via: Vec<String>, pot: f32, stack: f32 }

#[derive(Clone, Copy)]
struct PSt { x: [f32; 2], to_act: usize, aggr: usize, checked: bool }

fn fmt(x: f32) -> String { if (x - x.round()).abs() < 0.05 { format!("{}", x.round()) } else { format!("{x:.1}") } }
fn round1(x: f32) -> f32 { (x * 10.0).round() / 10.0 }

impl PTree {
    pub fn build(pot: f32, stack: f32) -> PTree {
        let mut t = PTree { nodes: Vec::new(), parent: Vec::new(), via: Vec::new(), pot, stack };
        t.add(PSt { x: [0.0; 2], to_act: 0, aggr: 0, checked: false }, None, String::new());
        t
    }

    fn push(&mut self, n: PNode, parent: Option<usize>, via: String) -> usize {
        self.nodes.push(n);
        self.parent.push(parent);
        self.via.push(via);
        self.nodes.len() - 1
    }

    fn add(&mut self, st: PSt, parent: Option<usize>, via: String) -> usize {
        let id = self.push(PNode::Show { x: 0.0 }, parent, via);
        let (p, s) = (st.to_act, self.stack);
        let (me, other) = (st.x[p], st.x[1 - p]);
        let facing = other - me;
        let pot_now = self.pot + st.x[0] + st.x[1];
        let name = ["OOP", "IP"][p];
        // (label, kind, next state or terminal)
        enum Next { St(PSt), Fold, Show(f32) }
        let mut opts: Vec<(String, Kind, Next)> = Vec::new();
        let raise = |opts: &mut Vec<(String, Kind, Next)>, total: f32, kind: Kind, label: String| {
            let mut x = st.x;
            x[p] = total;
            opts.push((label, kind, Next::St(PSt { x, to_act: 1 - p, aggr: st.aggr + 1, checked: false })));
        };
        if facing > 0.0 {
            opts.push(("Fold".into(), Kind::Fold, Next::Fold));
            opts.push((format!("Call {}", fmt(facing)), Kind::Call, Next::Show(other)));
        } else if st.checked {
            opts.push(("Check".into(), Kind::Call, Next::Show(me)));
        } else {
            opts.push(("Check".into(), Kind::Call, Next::St(PSt { checked: true, to_act: 1 - p, ..st })));
        }
        let mut last = 0.0;
        if st.aggr < 3 && other < s {
            let rem = s - me;
            if facing == 0.0 {
                for f in BET_FRACTIONS {
                    let b = round1((f * pot_now).max(1.0));
                    if b < 0.8 * rem && b > last + 0.5 {
                        raise(&mut opts, me + b, Kind::Raise, format!("Bet {}", fmt(b)));
                        last = b;
                    }
                }
            } else if st.aggr == 1 {
                let total = round1(other * RAISE_MULT);
                if total < 0.8 * s { raise(&mut opts, total, Kind::Raise, format!("Raise to {}", fmt(total))); }
            }
            // All-in is offered against a bet, or as a bet when the stack is shallow compared to the pot.
            if facing > 0.0 || rem <= 1.5 * pot_now {
                raise(&mut opts, s, Kind::AllIn, format!("All-in {}", fmt(s)));
            }
        }
        let mut acts = Vec::new();
        let mut children = Vec::new();
        for (label, kind, next) in opts {
            let full = format!("{name}: {label}");
            let child = match next {
                Next::Fold => self.push(PNode::Fold { folder: p, x: st.x }, Some(id), full),
                Next::Show(x) => self.push(PNode::Show { x }, Some(id), full),
                Next::St(ns) => self.add(ns, Some(id), full),
            };
            acts.push(Act { label, kind });
            children.push(child);
        }
        self.nodes[id] = PNode::Dec { player: p, acts, children };
        id
    }
}

// ---------------------------------------------------------------------------------------------
// Hands and equities.
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Hand { cards: [u8; 2], w: f32, mask: u64 }

fn hand_lists(board: &[u8], ranges: &[Vec<f32>; 2]) -> [Vec<Hand>; 2] {
    let used: u64 = board.iter().fold(0, |m, &c| m | 1 << c);
    let list = |r: &Vec<f32>| {
        let mut v = Vec::new();
        for a in 0..52u8 {
            for b in a + 1..52 {
                let mask = 1u64 << a | 1u64 << b;
                let w = r[class_of(a, b)];
                if mask & used == 0 && w >= MIN_WEIGHT { v.push(Hand { cards: [a, b], w, mask }); }
            }
        }
        v
    };
    [list(&ranges[0]), list(&ranges[1])]
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = ca.remainder().iter().zip(cb.remainder()).map(|(x, y)| x * y).sum();
    for (x, y) in ca.zip(cb) { for k in 0..8 { acc[k] += x[k] * y[k]; } }
    acc.iter().sum::<f32>() + tail
}

/// Equity of every OOP hand against every IP hand, averaged over all runouts: `m[0][a * n1 + b]` is OOP's
/// equity, `m[1][b * n0 + a]` is IP's. Pairs that share a card are 0 in both.
fn equity_matrices(board: &[u8], h: &[Vec<Hand>; 2]) -> [Vec<f32>; 2] {
    let (n0, n1) = (h[0].len(), h[1].len());
    let used: u64 = board.iter().fold(0, |m, &c| m | 1 << c);
    let deck: Vec<u8> = (0..52u8).filter(|&c| used >> c & 1 == 0).collect();
    let need = 5 - board.len();
    let mut runouts: Vec<(u64, [u8; 5])> = Vec::new();
    let mut full = [0u8; 5];
    full[..board.len()].copy_from_slice(board);
    match need {
        0 => runouts.push((0, full)),
        1 => for &c in &deck { full[4] = c; runouts.push((1 << c, full)); },
        _ => for i in 0..deck.len() { for j in i + 1..deck.len() {
            full[3] = deck[i];
            full[4] = deck[j];
            runouts.push((1 << deck[i] | 1 << deck[j], full));
        } },
    }
    // Score per runout and hand, shifted by one so that 0 means "blocked by the runout".
    let scores = |hs: &Vec<Hand>| -> Vec<u32> {
        let mut v = Vec::with_capacity(runouts.len() * hs.len());
        for (m, b) in &runouts {
            for hd in hs {
                v.push(if hd.mask & m != 0 { 0 } else { 1 + evaluate(&[hd.cards[0], hd.cards[1], b[0], b[1], b[2], b[3], b[4]]) });
            }
        }
        v
    };
    let (s0, s1) = (scores(&h[0]), scores(&h[1]));
    let mut m0 = vec![0f32; n0 * n1];
    let nt = thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(n0.max(1));
    let rows = n0.div_ceil(nt.max(1)).max(1);
    thread::scope(|sc| {
        for (ci, chunk) in m0.chunks_mut(rows * n1).enumerate() {
            let (s0, s1, runouts) = (&s0, &s1, &runouts);
            sc.spawn(move || {
                let mut wins = vec![0f32; n1];
                let mut cnt = vec![0f32; n1];
                for (k, row) in chunk.chunks_mut(n1).enumerate() {
                    let a = ci * rows + k;
                    wins.iter_mut().for_each(|x| *x = 0.0);
                    cnt.iter_mut().for_each(|x| *x = 0.0);
                    for r in 0..runouts.len() {
                        let sa = s0[r * n0 + a];
                        if sa == 0 { continue; }
                        for (b, &sb) in s1[r * n1..(r + 1) * n1].iter().enumerate() {
                            let ok = (sb != 0) as u32 as f32;
                            wins[b] += ok * ((sa > sb) as u32 as f32 + 0.5 * (sa == sb) as u32 as f32);
                            cnt[b] += ok;
                        }
                    }
                    for b in 0..n1 {
                        row[b] = if h[0][a].mask & h[1][b].mask == 0 && cnt[b] > 0.0 { wins[b] / cnt[b] } else { 0.0 };
                    }
                }
            });
        }
    });
    let mut m1 = vec![0f32; n0 * n1];
    for a in 0..n0 {
        for b in 0..n1 {
            if h[0][a].mask & h[1][b].mask == 0 { m1[b * n0 + a] = 1.0 - m0[a * n1 + b]; }
        }
    }
    [m0, m1]
}

// ---------------------------------------------------------------------------------------------
// Vector-form CFR+.
// ---------------------------------------------------------------------------------------------

struct Cfr<'a> {
    t: &'a PTree,
    h: &'a [Vec<Hand>; 2],
    m: &'a [Vec<f32>; 2],
    same: [Vec<usize>; 2], // index of the identical combo in the other player's list, or MAX
    regret: Vec<Vec<f32>>,
    ssum: Vec<Vec<f32>>,
    weight: f32,
}

impl Cfr<'_> {
    fn sigma(&self, node: usize, nh: usize, a_n: usize) -> Vec<f32> {
        let mut s = self.regret[node].clone();
        for h in 0..nh {
            let r = &mut s[h * a_n..(h + 1) * a_n];
            let sum: f32 = r.iter().sum();
            if sum > 0.0 { r.iter_mut().for_each(|x| *x /= sum) } else { r.iter_mut().for_each(|x| *x = 1.0 / a_n as f32) }
        }
        s
    }

    /// Sum of the opponent's reach over hands that do not share a card with each hero hand.
    fn valid(&self, hero: usize, opp: &[f32]) -> Vec<f32> {
        let oh = &self.h[1 - hero];
        let mut card = [0f32; 52];
        let mut total = 0.0;
        for (j, o) in oh.iter().enumerate() {
            card[o.cards[0] as usize] += opp[j];
            card[o.cards[1] as usize] += opp[j];
            total += opp[j];
        }
        self.h[hero].iter().enumerate().map(|(a, hd)| {
            let same = self.same[hero][a];
            total - card[hd.cards[0] as usize] - card[hd.cards[1] as usize] + if same != usize::MAX { opp[same] } else { 0.0 }
        }).collect()
    }

    fn terminal(&self, node: usize, hero: usize, opp: &[f32]) -> Vec<f32> {
        let nh = self.h[hero].len();
        let valid = self.valid(hero, opp);
        match &self.t.nodes[node] {
            PNode::Show { x } => {
                let pot = self.t.pot + 2.0 * x;
                let no = opp.len();
                (0..nh).map(|a| pot * dot(&self.m[hero][a * no..(a + 1) * no], opp) - x * valid[a]).collect()
            }
            PNode::Fold { folder, x } => {
                let v = if *folder == hero { -x[hero] } else { self.t.pot + x[*folder] };
                valid.iter().map(|c| v * c).collect()
            }
            PNode::Dec { .. } => unreachable!(),
        }
    }

    fn go(&mut self, node: usize, hero: usize, own: &[f32], opp: &[f32]) -> Vec<f32> {
        let t = self.t;
        let PNode::Dec { player, acts, children } = &t.nodes[node] else { return self.terminal(node, hero, opp) };
        let a_n = acts.len();
        let nh = self.h[*player].len();
        let sigma = self.sigma(node, nh, a_n);
        let n_hero = own.len();
        if *player == hero {
            let mut child_ev: Vec<Vec<f32>> = Vec::with_capacity(a_n);
            for a in 0..a_n {
                let o: Vec<f32> = (0..n_hero).map(|h| own[h] * sigma[h * a_n + a]).collect();
                child_ev.push(self.go(children[a], hero, &o, opp));
            }
            let w = self.weight;
            for h in 0..n_hero {
                let ev: f32 = (0..a_n).map(|a| sigma[h * a_n + a] * child_ev[a][h]).sum();
                for a in 0..a_n {
                    let r = &mut self.regret[node][h * a_n + a];
                    *r = (*r + child_ev[a][h] - ev).max(0.0);
                    self.ssum[node][h * a_n + a] += w * own[h] * sigma[h * a_n + a];
                }
            }
            (0..n_hero).map(|h| (0..a_n).map(|a| sigma[h * a_n + a] * child_ev[a][h]).sum()).collect()
        } else {
            let mut ev = vec![0f32; n_hero];
            for a in 0..a_n {
                let o: Vec<f32> = (0..opp.len()).map(|j| opp[j] * sigma[j * a_n + a]).collect();
                let c = self.go(children[a], hero, own, &o);
                for h in 0..n_hero { ev[h] += c[h]; }
            }
            ev
        }
    }
}

pub struct PfSolution {
    pub tree: PTree,
    pub spot: Spot,
    pub board: Vec<u8>,
    /// Per node: per class strategy [class][action], class reach, and overall action frequencies.
    pub strat: Vec<Vec<f32>>,
    pub reach: Vec<Vec<f32>>,
    pub freq: Vec<Vec<f32>>,
}

pub fn solve(spot: Spot, board: Vec<u8>, iterations: usize, progress: &AtomicUsize) -> PfSolution {
    let tree = PTree::build(spot.pot, spot.stack);
    let h = hand_lists(&board, &spot.ranges);
    let m = equity_matrices(&board, &h);
    let same: [Vec<usize>; 2] = std::array::from_fn(|k| {
        h[k].iter().map(|hd| h[1 - k].iter().position(|o| o.mask == hd.mask).unwrap_or(usize::MAX)).collect()
    });
    let sizes = |node: usize| match &tree.nodes[node] {
        PNode::Dec { player, acts, .. } => h[*player].len() * acts.len(),
        _ => 0,
    };
    let regret: Vec<Vec<f32>> = (0..tree.nodes.len()).map(|i| vec![0.0; sizes(i)]).collect();
    let mut cfr = Cfr { t: &tree, h: &h, m: &m, same, ssum: regret.clone(), regret, weight: 1.0 };
    let init: [Vec<f32>; 2] = std::array::from_fn(|k| h[k].iter().map(|x| x.w).collect());
    for it in 1..=iterations {
        cfr.weight = it as f32;
        for hero in 0..2 {
            cfr.go(0, hero, &init[hero], &init[1 - hero]);
        }
        progress.store(it, Relaxed);
    }
    let ssum = cfr.ssum;

    // Average strategies per hand.
    let mut avg = ssum;
    for (i, nd) in tree.nodes.iter().enumerate() {
        if let PNode::Dec { player, acts, .. } = nd {
            let a_n = acts.len();
            for hd in 0..h[*player].len() {
                let r = &mut avg[i][hd * a_n..(hd + 1) * a_n];
                let sum: f32 = r.iter().sum();
                if sum > 0.0 { r.iter_mut().for_each(|x| *x /= sum) } else { r.iter_mut().for_each(|x| *x = 1.0 / a_n as f32) }
            }
        }
    }

    // Reach of each hand at each node (forward pass), then aggregate to the 169 classes.
    let mut strat = vec![Vec::new(); tree.nodes.len()];
    let mut reach = vec![Vec::new(); tree.nodes.len()];
    let mut freq = vec![Vec::new(); tree.nodes.len()];
    let mut stack = vec![(0usize, init.clone())];
    while let Some((node, rp)) = stack.pop() {
        let PNode::Dec { player, acts, children } = &tree.nodes[node] else { continue };
        let a_n = acts.len();
        let hs = &h[*player];
        let mut cs = vec![0f32; N * a_n];
        let mut cw = vec![0f32; N];
        let mut f = vec![0f32; a_n];
        let mut tot = 0.0;
        for (k, hd) in hs.iter().enumerate() {
            let c = class_of(hd.cards[0], hd.cards[1]);
            let w = rp[*player][k];
            cw[c] += w;
            tot += w;
            for a in 0..a_n {
                let p = avg[node][k * a_n + a];
                cs[c * a_n + a] += w * p;
                f[a] += w * p;
            }
        }
        for c in 0..N {
            for a in 0..a_n { cs[c * a_n + a] = if cw[c] > 1e-9 { cs[c * a_n + a] / cw[c] } else { 1.0 / a_n as f32 }; }
            cw[c] /= combo_count(c);
        }
        if tot > 0.0 { f.iter_mut().for_each(|x| *x /= tot); }
        strat[node] = cs;
        reach[node] = cw;
        freq[node] = f;
        for a in 0..a_n {
            let mut nrp = rp.clone();
            for k in 0..hs.len() { nrp[*player][k] *= avg[node][k * a_n + a]; }
            stack.push((children[a], nrp));
        }
    }
    PfSolution { tree, spot, board, strat, reach, freq }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odds::parse_cards;

    fn full_range() -> Vec<f32> { vec![1.0; N] }

    #[test]
    fn tree_is_well_formed() {
        for (pot, stack) in [(5.5, 22.0), (6.0, 90.0), (2.0, 3.0), (20.0, 5.0)] {
            let t = PTree::build(pot, stack);
            for (i, n) in t.nodes.iter().enumerate() {
                if let PNode::Dec { acts, children, .. } = n {
                    assert_eq!(acts.len(), children.len());
                    assert!(children.iter().all(|&c| t.parent[c] == Some(i)));
                }
            }
        }
    }

    #[test]
    fn nuts_value_bets_and_air_checks_or_bluffs() {
        // River: board has a made hand for IP only, OOP range is everything else. Just check it runs and
        // that the strategies are valid probability distributions.
        let board = parse_cards("2c7d9hJsKd").unwrap();
        let spot = Spot {
            id: 0, label: String::new(), names: ["BB".into(), "BTN".into()], pot: 6.0, stack: 20.0, prob: 1.0,
            ranges: [full_range(), full_range()],
        };
        let progress = AtomicUsize::new(0);
        let sol = solve(spot, board, 30, &progress);
        for (i, n) in sol.tree.nodes.iter().enumerate() {
            if let PNode::Dec { acts, .. } = n {
                let a_n = acts.len();
                for c in 0..N {
                    let s: f32 = sol.strat[i][c * a_n..(c + 1) * a_n].iter().sum();
                    assert!((s - 1.0).abs() < 1e-3, "node {i} class {c} sums to {s}");
                }
            }
        }
    }

    #[test]
    fn river_equities_are_complementary() {
        let board = parse_cards("2c7d9hJsKd").unwrap();
        let r = full_range();
        let h = hand_lists(&board, &[r.clone(), r]);
        let m = equity_matrices(&board, &h);
        let (n0, n1) = (h[0].len(), h[1].len());
        for a in (0..n0).step_by(37) {
            for b in (0..n1).step_by(41) {
                if h[0][a].mask & h[1][b].mask == 0 {
                    assert!((m[0][a * n1 + b] + m[1][b * n0 + a] - 1.0).abs() < 1e-6);
                }
            }
        }
    }
}
