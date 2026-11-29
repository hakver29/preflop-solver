//! External-sampling MCCFR over the preflop tree. Each iteration deals real cards (exact card removal,
//! exact multiway showdowns). Unfinished hands are settled by showdown on a random board (no postflop betting).
use crate::cards::{class_of, combo_count, N};
use crate::eval::evaluate;
use crate::tree::{Kind, NodeKind, Tree, MAX_P};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::thread;

const NONE: u32 = u32::MAX;
const MAX_A: usize = 4;

/// Which weighting scheme the sampled CFR uses.
/// - `Mccfr`: plain external sampling, uniform weights, averaging starts after the first third.
/// - `Linear`: regret updates and strategy averaging are both weighted by iteration number.
/// - `Dcfr`: Discounted CFR with alpha=1.5, beta=0, gamma=2. Negative regrets are floored at zero (stronger than
///   beta=0), positive regrets are discounted by t^1.5/(t^1.5+1) which is almost 1, so they are left undiscounted,
///   and the average strategy is weighted by t^2.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Algo { Mccfr, Linear, Dcfr }

impl Algo {
    pub fn parse(s: &str) -> Option<Algo> {
        match s { "mccfr" => Some(Algo::Mccfr), "linear" => Some(Algo::Linear), "dcfr" => Some(Algo::Dcfr), _ => None }
    }
    pub fn name(self) -> &'static str {
        match self { Algo::Mccfr => "mccfr", Algo::Linear => "linear", Algo::Dcfr => "dcfr" }
    }
    /// (regret weight, strategy weight, whether averaging is on) for progress `x` in (0, 1].
    fn weights(self, x: f32) -> (f32, f32, bool) {
        match self {
            Algo::Mccfr => (1.0, 1.0, x > 1.0 / 3.0),
            Algo::Linear => (x, x, true),
            Algo::Dcfr => (1.0, x * x, true),
        }
    }
}

pub struct Solution {
    pub tree: Tree,
    pub base: Vec<usize>,        // offset into strat per decision node
    pub strat: Vec<f32>,         // [class][action] average strategy
    pub reach: Vec<Vec<f32>>,    // per node: acting player's reach per class
    pub freq: Vec<Vec<f32>>,     // per node: overall action frequencies
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize { (((self.next() >> 11) as u128 * n as u128) >> 53) as usize }
    fn unit(&mut self) -> f32 { (self.next() >> 40) as f32 / (1u64 << 24) as f32 }
}

fn ld(a: &AtomicU32) -> f32 { f32::from_bits(a.load(Relaxed)) }
// Hogwild-style: racy read-modify-write is acceptable for sampled CFR.
fn st(a: &AtomicU32, v: f32) { a.store(v.to_bits(), Relaxed) }

struct Ctx<'a> {
    tree: &'a Tree,
    base: &'a [usize],
    regret: &'a [AtomicU32],
    ssum: &'a [AtomicU32],
    class: [usize; MAX_P],
    cards: [[u8; 2]; MAX_P],
    board: [u8; 5],
    score: [u32; MAX_P],
    rng: Rng,
    accumulate: bool,
    rw: f32,
    sw: f32,
}

impl Ctx<'_> {
    fn score(&mut self, p: usize) -> u32 {
        if self.score[p] == NONE {
            let c = self.cards[p];
            let b = self.board;
            self.score[p] = evaluate(&[c[0], c[1], b[0], b[1], b[2], b[3], b[4]]);
        }
        self.score[p]
    }

    fn traverse(&mut self, node: usize, trav: usize) -> f32 {
        let tree = self.tree;
        match &tree.nodes[node].kind {
            NodeKind::Terminal { inv, folded } => {
                if folded[trav] { return -inv[trav]; }
                let n = tree.n;
                let pot: f32 = inv[..n].iter().sum();
                let alive: Vec<usize> = (0..n).filter(|&q| !folded[q]).collect();
                if alive.len() == 1 { return pot - inv[trav]; }
                let scores: Vec<u32> = alive.iter().map(|&q| self.score(q)).collect();
                let best = *scores.iter().max().unwrap();
                if self.score(trav) < best { return -inv[trav]; }
                let winners = scores.iter().filter(|&&s| s == best).count() as f32;
                pot / winners - inv[trav]
            }
            NodeKind::Decision { player, acts, children } => {
                let a_n = acts.len();
                let off = self.base[node] + self.class[*player] * a_n;
                let mut sigma = [0f32; MAX_A];
                let mut sum = 0.0;
                for a in 0..a_n { sigma[a] = ld(&self.regret[off + a]).max(0.0); sum += sigma[a]; }
                for a in 0..a_n { sigma[a] = if sum > 0.0 { sigma[a] / sum } else { 1.0 / a_n as f32 }; }
                if *player == trav {
                    let mut v = [0f32; MAX_A];
                    let mut ev = 0.0;
                    for a in 0..a_n {
                        v[a] = self.traverse(children[a], trav);
                        ev += sigma[a] * v[a];
                    }
                    for a in 0..a_n {
                        let r = (ld(&self.regret[off + a]) + self.rw * (v[a] - ev)).max(0.0);
                        st(&self.regret[off + a], r);
                    }
                    ev
                } else {
                    if self.accumulate {
                        for a in 0..a_n { st(&self.ssum[off + a], ld(&self.ssum[off + a]) + self.sw * sigma[a]); }
                    }
                    let mut u = self.rng.unit();
                    let mut pick = a_n - 1;
                    for a in 0..a_n {
                        if u < sigma[a] { pick = a; break; }
                        u -= sigma[a];
                    }
                    self.traverse(children[pick], trav)
                }
            }
        }
    }

    fn deal(&mut self, deck: &mut [u8; 52]) {
        let n = self.tree.n;
        for i in 0..(2 * n + 5) {
            let j = i + self.rng.below(52 - i);
            deck.swap(i, j);
        }
        for p in 0..n {
            self.cards[p] = [deck[2 * p], deck[2 * p + 1]];
            self.class[p] = class_of(deck[2 * p], deck[2 * p + 1]);
        }
        for k in 0..5 { self.board[k] = deck[2 * n + k]; }
        self.score = [NONE; MAX_P];
    }
}

/// Offset of each decision node's [class][action] block in the flat strategy array, plus the total length.
pub fn layout(tree: &Tree) -> (Vec<usize>, usize) {
    let mut base = vec![usize::MAX; tree.nodes.len()];
    let mut total = 0;
    for (i, nd) in tree.nodes.iter().enumerate() {
        if let NodeKind::Decision { acts, .. } = &nd.kind {
            base[i] = total;
            total += N * acts.len();
        }
    }
    (base, total)
}

pub fn solve(tree: Tree, algo: Algo, iters_per_thread: usize, threads: usize, progress: &AtomicUsize) -> Solution {
    let (base, total) = layout(&tree);
    let regret: Vec<AtomicU32> = (0..total).map(|_| AtomicU32::new(0)).collect();
    let ssum: Vec<AtomicU32> = (0..total).map(|_| AtomicU32::new(0)).collect();

    thread::scope(|sc| {
        for t in 0..threads {
            let (tree, base, regret, ssum) = (&tree, &base[..], &regret[..], &ssum[..]);
            sc.spawn(move || {
                let mut ctx = Ctx {
                    tree, base, regret, ssum,
                    class: [0; MAX_P], cards: [[0; 2]; MAX_P], board: [0; 5], score: [NONE; MAX_P],
                    rng: Rng(0x9E3779B97F4A7C15 ^ ((t as u64 + 1) * 0xD1B54A32D192ED03)),
                    accumulate: false, rw: 1.0, sw: 1.0,
                };
                let mut deck: [u8; 52] = std::array::from_fn(|i| i as u8);
                for it in 0..iters_per_thread {
                    (ctx.rw, ctx.sw, ctx.accumulate) = algo.weights((it + 1) as f32 / iters_per_thread as f32);
                    for trav in 0..tree.n {
                        ctx.deal(&mut deck);
                        ctx.traverse(0, trav);
                    }
                    if it % 256 == 0 { progress.fetch_add(256, Relaxed); }
                }
            });
        }
    });

    // Normalise average strategies.
    let mut strat = vec![0f32; total];
    for (i, nd) in tree.nodes.iter().enumerate() {
        if let NodeKind::Decision { acts, .. } = &nd.kind {
            let a_n = acts.len();
            for c in 0..N {
                let off = base[i] + c * a_n;
                let sum: f32 = (0..a_n).map(|a| ld(&ssum[off + a])).sum();
                for a in 0..a_n {
                    strat[off + a] = if sum > 0.0 { ld(&ssum[off + a]) / sum } else { 1.0 / a_n as f32 };
                }
            }
        }
    }

    finish(tree, base, strat)
}

/// Builds a full solution (reach probabilities and overall action frequencies) from average strategies.
pub fn finish(tree: Tree, base: Vec<usize>, strat: Vec<f32>) -> Solution {
    let mut reach = vec![Vec::new(); tree.nodes.len()];
    let mut freq = vec![Vec::new(); tree.nodes.len()];
    let mut stack = vec![(0usize, vec![vec![1f32; N]; tree.n])];
    while let Some((node, rp)) = stack.pop() {
        if let NodeKind::Decision { player, acts, children } = &tree.nodes[node].kind {
            let a_n = acts.len();
            let mut f = vec![0f32; a_n];
            let mut den = 0.0;
            for c in 0..N {
                let w = combo_count(c) * rp[*player][c];
                den += w;
                for a in 0..a_n { f[a] += w * strat[base[node] + c * a_n + a]; }
            }
            if den > 0.0 { for x in f.iter_mut() { *x /= den; } }
            reach[node] = rp[*player].clone();
            freq[node] = f;
            for a in 0..a_n {
                if matches!(tree.nodes[children[a]].kind, NodeKind::Decision { .. }) {
                    let mut nrp = rp.clone();
                    for c in 0..N { nrp[*player][c] *= strat[base[node] + c * a_n + a]; }
                    stack.push((children[a], nrp));
                }
            }
        }
    }
    let _ = Kind::Fold;
    Solution { tree, base, strat, reach, freq }
}
