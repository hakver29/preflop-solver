mod cards;
mod eval;
mod mccfr;
mod odds;
mod postflop;
mod tree;

use mccfr::{Algo, Solution};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use tree::{positions, NodeKind, Tree};

enum Job {
    Solving(Arc<AtomicUsize>, usize),
    Done(Arc<Solution>),
}
type Key = (usize, u32, usize, Algo); // players, stack (bb), total iterations, algorithm
type Jobs = Arc<Mutex<HashMap<Key, Job>>>;
enum PfJob {
    Solving(Arc<AtomicUsize>, usize),
    Done(Arc<postflop::PfSolution>),
}
type PfJobs = Arc<Mutex<HashMap<String, PfJob>>>;
static SOLVE_LOCK: Mutex<()> = Mutex::new(());

/// Default total iterations (summed over all threads). One iteration deals one hand for every player
/// and updates each player once.
const DEFAULT_ITERATIONS: usize = 20_000_000;
const MIN_ITERATIONS: usize = 100_000;
const MAX_ITERATIONS: usize = 2_000_000_000;

fn arr(v: &[f32], d: usize) -> String {
    let items: Vec<String> = v.iter().map(|x| format!("{:.*}", d, x)).collect();
    format!("[{}]", items.join(","))
}

fn esc(s: &str) -> String { s.replace('\\', "\\\\").replace('"', "\\\"") }

fn tree_json(sol: &Solution) -> String {
    let t = &sol.tree;
    let pos: Vec<String> = positions(t.n).iter().map(|p| format!("\"{p}\"")).collect();
    let names: Vec<String> = (0..cards::N).map(|i| format!("\"{}\"", cards::class_name(i))).collect();
    let mut nodes = Vec::new();
    for (i, nd) in t.nodes.iter().enumerate() {
        let parent = nd.parent.map(|p| p.to_string()).unwrap_or("null".into());
        match &nd.kind {
            NodeKind::Decision { player, acts, children } => {
                let a: Vec<String> = acts.iter().zip(children).map(|(a, c)| {
                    format!("{{\"label\":\"{}\",\"kind\":{},\"child\":{c}}}", esc(&a.label), a.kind as u8)
                }).collect();
                nodes.push(format!("{{\"id\":{i},\"parent\":{parent},\"via\":\"{}\",\"player\":{player},\"acts\":[{}]}}", esc(&nd.via), a.join(",")));
            }
            NodeKind::Terminal { .. } => {
                nodes.push(format!("{{\"id\":{i},\"parent\":{parent},\"via\":\"{}\",\"player\":-1,\"acts\":[]}}", esc(&nd.via)));
            }
        }
    }
    format!("{{\"status\":\"done\",\"players\":{},\"stack\":{},\"positions\":[{}],\"names\":[{}],\"nodes\":[{}]}}",
        t.n, t.stack, pos.join(","), names.join(","), nodes.join(","))
}

fn node_json(sol: &Solution, id: usize) -> Option<String> {
    let NodeKind::Decision { acts, .. } = &sol.tree.nodes.get(id)?.kind else { return None };
    let a_n = acts.len();
    let off = sol.base[id];
    Some(format!("{{\"id\":{id},\"freq\":{},\"reach\":{},\"strat\":{}}}",
        arr(&sol.freq[id], 4), arr(&sol.reach[id], 3), arr(&sol.strat[off..off + cards::N * a_n], 3)))
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn param<T: std::str::FromStr>(q: &str, k: &str) -> Option<T> {
    q.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))?.parse().ok()
}

fn save_dir() -> std::path::PathBuf { std::env::var("SAVE_DIR").unwrap_or_else(|_| "saves".into()).into() }

fn save_path(key: Key) -> std::path::PathBuf {
    save_dir().join(format!("p{}_s{}bb_i{}_{}.strat", key.0, key.1, key.2, key.3.name()))
}

/// Writes the average strategies as raw little-endian f32 values. Everything else is rebuilt on load.
fn save_solution(key: Key, sol: &Solution) -> std::io::Result<()> {
    std::fs::create_dir_all(save_dir())?;
    let bytes: Vec<u8> = sol.strat.iter().flat_map(|x| x.to_le_bytes()).collect();
    let tmp = save_path(key).with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, save_path(key))
}

fn load_solution(key: Key) -> Option<Solution> {
    let bytes = std::fs::read(save_path(key)).ok()?;
    let tree = Tree::build(key.0, key.1 as f32);
    let (base, total) = mccfr::layout(&tree);
    if bytes.len() != total * 4 { return None; }
    let strat = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Some(mccfr::finish(tree, base, strat))
}

/// `hands` is one or more two-card hands separated by '-', for example "AsKh-QdQc". `board` is optional.
fn odds_json(q: &str) -> String {
    let fail = |e: String| format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(&e));
    let hands: Result<Vec<[u8; 2]>, String> = param::<String>(q, "hands").unwrap_or_default().split('-').map(|h| {
        let c = odds::parse_cards(h)?;
        if c.len() != 2 { return Err(format!("Each player needs exactly 2 cards (got \"{h}\")")); }
        Ok([c[0], c[1]])
    }).collect();
    let board = odds::parse_cards(&param::<String>(q, "board").unwrap_or_default());
    match (hands, board) {
        (Err(e), _) | (_, Err(e)) => fail(e),
        (Ok(h), Ok(b)) => match odds::equity(&h, &b) {
            Err(e) => fail(e),
            Ok((res, total)) => {
                let p: Vec<String> = res.iter().map(|r| format!("{{\"win\":{:.5},\"tie\":{:.5},\"equity\":{:.5}}}", r.win, r.tie, r.equity)).collect();
                format!("{{\"ok\":true,\"boards\":{total},\"players\":[{}]}}", p.join(","))
            }
        },
    }
}

/// A solved preflop result for `key`: from memory, or else from a saved file.
fn preflop_solution(key: Key, jobs: &Jobs) -> Result<Arc<Solution>, String> {
    match jobs.lock().unwrap().get(&key) {
        Some(Job::Done(s)) => return Ok(s.clone()),
        Some(Job::Solving(..)) => return Err("That preflop setting is still being solved. Wait for it to finish.".into()),
        None => {}
    }
    let sol = Arc::new(load_solution(key).ok_or("No solved or saved preflop result for this setting. Solve it on the Preflop Solver page first (save it with the largest iteration setting to keep it).")?);
    jobs.lock().unwrap().insert(key, Job::Done(sol.clone()));
    Ok(sol)
}

fn spots_json(sol: &Solution) -> String {
    let items: Vec<String> = postflop::spots(sol).iter().map(|s| {
        format!("{{\"id\":{},\"label\":\"{}\",\"oop\":\"{}\",\"ip\":\"{}\",\"pot\":{:.2},\"stack\":{:.2},\"prob\":{:.5}}}",
            s.id, esc(&s.label), s.names[0], s.names[1], s.pot, s.stack, s.prob)
    }).collect();
    format!("{{\"ok\":true,\"spots\":[{}]}}", items.join(","))
}

fn pf_tree_json(sol: &postflop::PfSolution) -> String {
    let t = &sol.tree;
    let names: Vec<String> = (0..cards::N).map(|i| format!("\"{}\"", cards::class_name(i))).collect();
    let nodes: Vec<String> = t.nodes.iter().enumerate().map(|(i, nd)| {
        let parent = t.parent[i].map(|p| p.to_string()).unwrap_or("null".into());
        let (player, acts) = match nd {
            postflop::PNode::Dec { player, acts, children } => {
                let a: Vec<String> = acts.iter().zip(children).map(|(a, c)| {
                    format!("{{\"label\":\"{}\",\"kind\":{},\"child\":{c}}}", esc(&a.label), a.kind as u8)
                }).collect();
                (*player as i32, a.join(","))
            }
            _ => (-1, String::new()),
        };
        format!("{{\"id\":{i},\"parent\":{parent},\"via\":\"{}\",\"player\":{player},\"acts\":[{acts}]}}", esc(&t.via[i]))
    }).collect();
    let board: Vec<String> = sol.board.iter().map(|&c| format!("\"{}\"", odds::card_name(c))).collect();
    let sp = &sol.spot;
    format!("{{\"status\":\"done\",\"names\":[{}],\"nodes\":[{}],\"board\":[{}],\"players\":[\"{}\",\"{}\"],\"pot\":{:.2},\"stack\":{:.2},\"label\":\"{}\"}}",
        names.join(","), nodes.join(","), board.join(","), sp.names[0], sp.names[1], sp.pot, sp.stack, esc(&sp.label))
}

fn pf_node_json(sol: &postflop::PfSolution, id: usize) -> Option<String> {
    if !matches!(sol.tree.nodes.get(id)?, postflop::PNode::Dec { .. }) { return None; }
    Some(format!("{{\"id\":{id},\"freq\":{},\"reach\":{},\"strat\":{}}}",
        arr(&sol.freq[id], 4), arr(&sol.reach[id], 3), arr(&sol.strat[id], 3)))
}

fn pf_key(key: Key, q: &str) -> String {
    let board = param::<String>(q, "board").unwrap_or_default();
    format!("{key:?}|{}|{board}|{}", param::<usize>(q, "spot").unwrap_or(usize::MAX), param::<usize>(q, "pfiters").unwrap_or(0))
}

fn pf_start(key: Key, q: &str, jobs: &Jobs, pf: &PfJobs) -> Result<(), String> {
    let board = odds::parse_cards(&param::<String>(q, "board").unwrap_or_default())?;
    if !(3..=5).contains(&board.len()) { return Err("The board must have 3 (flop), 4 (turn) or 5 (river) cards".into()); }
    let mut seen = 0u64;
    for &c in &board {
        if seen >> c & 1 == 1 { return Err("The same card is used more than once".into()); }
        seen |= 1 << c;
    }
    let iters = param::<usize>(q, "pfiters").unwrap_or(300).clamp(10, 5000);
    let sol = preflop_solution(key, jobs)?;
    let spot = postflop::analyze(&sol, param(q, "spot").unwrap_or(usize::MAX)).ok_or("Unknown postflop spot")?;
    let pk = pf_key(key, q);
    let progress = Arc::new(AtomicUsize::new(0));
    pf.lock().unwrap().insert(pk.clone(), PfJob::Solving(progress.clone(), iters));
    let pf = pf.clone();
    thread::spawn(move || {
        let _g = SOLVE_LOCK.lock().unwrap();
        let t0 = std::time::Instant::now();
        let sol = postflop::solve(spot, board, iters, &progress);
        eprintln!("postflop solved iterations={iters} in {:.1?}", t0.elapsed());
        pf.lock().unwrap().insert(pk, PfJob::Done(Arc::new(sol)));
    });
    Ok(())
}

fn threads() -> usize { thread::available_parallelism().map(|n| n.get()).unwrap_or(4) }

fn start_job(key: Key, jobs: &Jobs) {
    let progress = Arc::new(AtomicUsize::new(0));
    let per_thread = key.2.div_ceil(threads());
    jobs.lock().unwrap().insert(key, Job::Solving(progress.clone(), per_thread * threads()));
    let jobs = jobs.clone();
    thread::spawn(move || {
        let _g = SOLVE_LOCK.lock().unwrap();
        let t0 = std::time::Instant::now();
        let tree = Tree::build(key.0, key.1 as f32);
        let sol = mccfr::solve(tree, key.3, per_thread, threads(), &progress);
        eprintln!("solved players={} stack={}bb algo={} iterations={} in {:.1?}", key.0, key.1, key.3.name(), per_thread * threads(), t0.elapsed());
        jobs.lock().unwrap().insert(key, Job::Done(Arc::new(sol)));
    });
}

fn handle(mut s: TcpStream, jobs: Jobs, pf: PfJobs) {
    let mut line = String::new();
    if BufReader::new(&s).read_line(&mut line).is_err() { return; }
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let players: usize = param(q, "players").unwrap_or(3).clamp(2, 6);
    let stack: u32 = param::<f32>(q, "stack").unwrap_or(25.0).round().clamp(3.0, 100.0) as u32;
    let iterations: usize = param::<f64>(q, "iterations").map(|v| v as usize).unwrap_or(DEFAULT_ITERATIONS).clamp(MIN_ITERATIONS, MAX_ITERATIONS);
    let algo = param::<String>(q, "algo").and_then(|a| Algo::parse(&a)).unwrap_or(Algo::Mccfr);
    let key = (players, stack, iterations, algo);
    match path {
        "/" => respond(&mut s, "200 OK", "text/html; charset=utf-8", include_str!("web/index.html")),
        "/api/solve" => {
            let body = {
                let g = jobs.lock().unwrap();
                match g.get(&key) {
                    Some(Job::Done(sol)) => tree_json(sol),
                    Some(Job::Solving(p, total)) => format!("{{\"status\":\"solving\",\"progress\":{:.3}}}", (p.load(Relaxed) as f32 / *total as f32).min(1.0)),
                    None => {
                        drop(g);
                        start_job(key, &jobs);
                        "{\"status\":\"solving\",\"progress\":0}".to_string()
                    }
                }
            };
            respond(&mut s, "200 OK", "application/json", &body);
        }
        "/api/pf/spots" => {
            let body = match preflop_solution(key, &jobs) {
                Ok(sol) => spots_json(&sol),
                Err(e) => format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(&e)),
            };
            respond(&mut s, "200 OK", "application/json", &body);
        }
        "/api/pf/solve" => {
            let pk = pf_key(key, q);
            let state = match pf.lock().unwrap().get(&pk) {
                Some(PfJob::Done(sol)) => Some(Ok(pf_tree_json(sol))),
                Some(PfJob::Solving(p, total)) => Some(Ok(format!("{{\"status\":\"solving\",\"progress\":{:.3}}}", (p.load(Relaxed) as f32 / *total as f32).min(1.0)))),
                None => None,
            };
            let body = match state.unwrap_or_else(|| pf_start(key, q, &jobs, &pf).map(|_| "{\"status\":\"solving\",\"progress\":0}".to_string())) {
                Ok(b) => b,
                Err(e) => format!("{{\"status\":\"error\",\"error\":\"{}\"}}", esc(&e)),
            };
            respond(&mut s, "200 OK", "application/json", &body);
        }
        "/api/pf/node" => {
            let sol = match pf.lock().unwrap().get(&pf_key(key, q)) { Some(PfJob::Done(s)) => Some(s.clone()), _ => None };
            match sol.and_then(|sol| pf_node_json(&sol, param(q, "id").unwrap_or(usize::MAX))) {
                Some(b) => respond(&mut s, "200 OK", "application/json", &b),
                None => respond(&mut s, "404 Not Found", "application/json", "{}"),
            }
        }
        "/api/odds" => respond(&mut s, "200 OK", "application/json", &odds_json(q)),
        "/api/saved" => {
            let saved = save_path(key).is_file();
            respond(&mut s, "200 OK", "application/json", &format!("{{\"saved\":{saved}}}"));
        }
        "/api/save" => {
            let sol = match jobs.lock().unwrap().get(&key) { Some(Job::Done(s)) => Some(s.clone()), _ => None };
            let body = match sol {
                None => "{\"ok\":false,\"error\":\"Nothing solved for this setting yet\"}".to_string(),
                Some(sol) => match save_solution(key, &sol) {
                    Ok(()) => format!("{{\"ok\":true,\"path\":\"{}\"}}", esc(&save_path(key).display().to_string())),
                    Err(e) => format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(&e.to_string())),
                },
            };
            respond(&mut s, "200 OK", "application/json", &body);
        }
        "/api/load" => {
            let body = match load_solution(key) {
                Some(sol) => {
                    let body = tree_json(&sol);
                    jobs.lock().unwrap().insert(key, Job::Done(Arc::new(sol)));
                    body
                }
                None => "{\"status\":\"missing\"}".to_string(),
            };
            respond(&mut s, "200 OK", "application/json", &body);
        }
        "/api/node" => {
            let sol = match jobs.lock().unwrap().get(&key) { Some(Job::Done(s)) => Some(s.clone()), _ => None };
            let body = sol.and_then(|sol| node_json(&sol, param(q, "id").unwrap_or(usize::MAX)));
            match body {
                Some(b) => respond(&mut s, "200 OK", "application/json", &b),
                None => respond(&mut s, "404 Not Found", "application/json", "{}"),
            }
        }
        _ => respond(&mut s, "404 Not Found", "text/plain", "not found"),
    }
}

fn main() {
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("bind");
    eprintln!("Preflop solver on http://127.0.0.1:{port}");
    let jobs: Jobs = Arc::default();
    let pf: PfJobs = Arc::default();
    for conn in listener.incoming().flatten() {
        let (j, p) = (jobs.clone(), pf.clone());
        thread::spawn(move || handle(conn, j, p));
    }
}
