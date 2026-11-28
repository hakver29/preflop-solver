//! Fixed-size preflop betting tree for 2 (SB, BB) or 3 (BTN, SB, BB) players with equal stacks.
pub const MAX_P: usize = 6;
/// Raise-to sizes by raise number: open, 3-bet, 4-bet. After that only all-in.
const LADDER: [f32; 3] = [2.5, 8.0, 18.0];
/// For 5+ players: how many fixed raise sizes are offered, and whether non-blind players may limp.
const LIMIT_LADDER: usize = 3;
const LIMIT_LIMP: bool = false;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Fold = 0, Call = 1, Raise = 2, AllIn = 3 }

pub struct Act { pub label: String, pub kind: Kind }

pub enum NodeKind {
    Decision { player: usize, acts: Vec<Act>, children: Vec<usize> },
    Terminal { inv: [f32; MAX_P], folded: [bool; MAX_P] },
}

pub struct Node { pub kind: NodeKind, pub parent: Option<usize>, pub via: String }

pub struct Tree { pub n: usize, pub stack: f32, pub nodes: Vec<Node>, ladder_len: usize, allow_limp: bool }

pub fn positions(n: usize) -> &'static [&'static str] {
    match n { 2 => &["SB", "BB"], 3 => &["BTN", "SB", "BB"], 4 => &["CO", "BTN", "SB", "BB"], 5 => &["HJ", "CO", "BTN", "SB", "BB"], _ => &["UTG", "HJ", "CO", "BTN", "SB", "BB"] }
}

#[derive(Clone)]
struct St { inv: [f32; MAX_P], folded: [bool; MAX_P], cur: f32, raises: usize, pending: usize, to_act: usize }

fn fmt(x: f32) -> String {
    if x.fract() == 0.0 { format!("{x}") } else { format!("{x:.1}") }
}

impl Tree {
    pub fn build(n: usize, stack: f32) -> Tree {
        let mut inv = [0.0; MAX_P];
        inv[n - 2] = 0.5;
        inv[n - 1] = 1.0;
        // With many players the full tree becomes huge, so 5+ player games use a smaller action set.
        let (ladder_len, allow_limp) = if n >= 5 { (LIMIT_LADDER, LIMIT_LIMP) } else { (LADDER.len(), true) };
        let mut t = Tree { n, stack, nodes: Vec::new(), ladder_len, allow_limp };
        let st = St { inv, folded: [false; MAX_P], cur: 1.0, raises: 0, pending: n, to_act: 0 };
        t.add(st, None, String::new());
        t
    }

    fn add(&mut self, st: St, parent: Option<usize>, via: String) -> usize {
        let id = self.nodes.len();
        let (n, s, p) = (self.n, self.stack, st.to_act);
        self.nodes.push(Node { kind: NodeKind::Terminal { inv: st.inv, folded: st.folded }, parent, via });

        let to_call = st.cur - st.inv[p];
        let mut opts: Vec<(Act, St)> = Vec::new();
        let raise_to = |opts: &mut Vec<(Act, St)>, tgt: f32, kind: Kind, label: String| {
            let mut ns = st.clone();
            ns.inv[p] = tgt;
            ns.cur = tgt;
            ns.raises += 1;
            ns.pending = (0..n).filter(|&q| q != p && !ns.folded[q] && ns.inv[q] < s).count();
            opts.push((Act { label, kind }, ns));
        };
        if to_call > 0.0 {
            let mut ns = st.clone();
            ns.folded[p] = true;
            ns.pending = ns.pending.saturating_sub(1);
            opts.push((Act { label: "Fold".into(), kind: Kind::Fold }, ns));
        }
        let limp = st.raises == 0 && to_call > 0.0 && p != n - 2; // SB completing the blind is allowed
        if !limp || self.allow_limp {
            let mut ns = st.clone();
            ns.inv[p] = st.cur;
            ns.pending = ns.pending.saturating_sub(1);
            let label = if to_call == 0.0 { "Check".to_string() } else { format!("Call {}", fmt(st.cur)) };
            opts.push((Act { label, kind: Kind::Call }, ns));
        }
        if st.raises < self.ladder_len {
            let tgt = LADDER[st.raises];
            if tgt > st.cur && s >= 2.0 * tgt {
                raise_to(&mut opts, tgt, Kind::Raise, format!("Raise {}", fmt(tgt)));
            }
        }
        if st.cur < s {
            raise_to(&mut opts, s, Kind::AllIn, format!("All-in {}", fmt(s)));
        }

        let pos = positions(n)[p];
        let mut acts = Vec::new();
        let mut children = Vec::new();
        for (act, mut ns) in opts {
            let alive = (0..n).filter(|&q| !ns.folded[q]).count();
            let can_act = (0..n).filter(|&q| !ns.folded[q] && ns.inv[q] < s).count();
            let label = format!("{pos}: {}", act.label);
            let child = if alive == 1 || ns.pending == 0 || can_act == 0 {
                let c = self.nodes.len();
                self.nodes.push(Node { kind: NodeKind::Terminal { inv: ns.inv, folded: ns.folded }, parent: Some(id), via: label });
                c
            } else {
                let mut q = p;
                loop {
                    q = (q + 1) % n;
                    if !ns.folded[q] && ns.inv[q] < s { break; }
                }
                ns.to_act = q;
                self.add(ns, Some(id), label)
            };
            acts.push(act);
            children.push(child);
        }
        self.nodes[id].kind = NodeKind::Decision { player: p, acts, children };
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        for (n, s) in [(2, 10.0), (3, 25.0), (3, 100.0), (2, 5.0), (4, 25.0), (4, 100.0), (5, 25.0), (5, 100.0), (6, 25.0), (6, 100.0)] {
            let t = Tree::build(n, s);
            let dec = t.nodes.iter().filter(|x| matches!(x.kind, NodeKind::Decision { .. })).count();
            println!("n={n} stack={s} nodes={} decisions={dec}", t.nodes.len());
            for node in &t.nodes {
                if let NodeKind::Terminal { inv, folded } = &node.kind {
                    let alive: Vec<_> = (0..n).filter(|&q| !folded[q]).collect();
                    if alive.len() > 1 {
                        assert!(alive.iter().all(|&q| inv[q] == inv[alive[0]]), "unmatched showdown {}", node.via);
                    }
                }
            }
        }
    }
}
