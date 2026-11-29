# Preflop Solver

A web app that computes approximate equilibrium strategies for **2- to 6-handed Texas Hold'em preflop play with raising**. Choose the stack depth, then explore every decision in the tree by position and spot.

- **2 players:** SB, BB
- **3 players:** BTN, SB, BB
- **4 players:** CO, BTN, SB, BB
- **5 players:** HJ, CO, BTN, SB, BB
- **6 players:** UTG, HJ, CO, BTN, SB, BB
- **Actions:** fold, call/check, raise (fixed sizes), all-in. This includes limping, 3-bets, 4-bets and squeezes.

Written in Rust with no external dependencies. The server uses only the standard library, and the frontend is a single HTML file embedded in the binary.

## Quick start

```sh
cargo run --release
```

Open <http://127.0.0.1:8080>, pick the players and stack, and press **Solve**. A solve takes roughly 5–10 s at the default iterations (more players and larger iteration counts take longer) and is cached per setting. Set a different port with `PORT=3000`.

## Usage

- A **poker table** drawing below the settings shows every seat in clockwise order of action, with the dealer button (D) and the blinds. After a solve it shows what each seat did in the line you are viewing: green outline for the player to act, dimmed seats have folded.
- There is one dropdown per party (for example BTN, SB, BB), each showing that party's action in the current line. Set what the earlier players did, for example BTN: Raise 2.5 and SB: Fold, to see the next player's strategy. The outlined dropdown is the player to act.
- You can also click the action buttons on the right to step through the hand. The path above the grid lets you go back.
- Each hand square is split into coloured segments showing the mixed strategy: fold (blue), call/check (green), raise (red), all-in (dark red). Dimmed hands are ones the player rarely has in this spot.
- The percentages next to the actions are the player's overall frequencies in the spot.
- **Iterations** sets how many hands the solver samples, through a dropdown (1, 5, 10, 20, 50, 100 or 200 million; default 20). The API accepts any value from 100 thousand to 500 million. More iterations give smoother, more accurate strategies, especially in rarely reached spots, but take proportionally longer. For example, 4 players at 25 bb takes about 0.2 s at 1 million, 5 s at 20 million and 27 s at 100 million on an 18-core machine. Results are cached per players, stack and iterations setting.
- The page includes a short beginner guide.

## Game model

- Blinds: SB 0.5 bb, BB 1 bb. All players have equal stacks (3–100 bb).
- Raise sizes by raise number: open to **2.5 bb**, 3-bet to **8 bb**, 4-bet to **18 bb**, then all-in. A fixed-size raise is only offered when the stack is at least twice its size. Otherwise the only raise is all-in.
- **5 and 6 players use a smaller action set** to keep the game tree and memory manageable (the full 6-player tree has about 290,000 decisions at 100 bb): nobody may limp except the small blind completing and the big blind checking. Raise sizes are unchanged. With 6 players at 100 bb the tree has about 39,000 decisions.
- If the hand is not folded or all-in at the end of the betting round, it is settled by showdown on a random board. There is **no postflop betting** and no equity-realization adjustment.

## How it works

1. `src/tree.rs`: builds the betting tree. Because stacks are equal, there are no side pots.
2. `src/mccfr.rs`: external-sampling MCCFR with regret matching+. Each iteration deals real cards, so card removal and multiway showdowns are exact. It runs multithreaded, with lock-free (hogwild-style) shared regrets. Strategies are the average over the last two thirds of iterations, and 169 hand classes are used as information sets.
3. `src/eval.rs`: 7-card hand evaluator.
4. `src/cards.rs`: the 169 starting-hand classes.
5. `src/main.rs`: HTTP server and JSON API.

## API

| Endpoint | Description |
| --- | --- |
| `GET /` | Web UI |
| `GET /api/solve?players=<2\|3\|4>&stack=<bb>[&iterations=<n>]` | Starts the solve if needed. Returns `{"status":"solving","progress":x}` while running, then `{"status":"done", ...}` with the tree: positions, hand names, nodes and actions |
| `GET /api/pf/spots?<preflop setting>` | Lists the heads-up postflop spots of a solved (in memory) or saved preflop result: line, positions, pot, stack and probability |
| `GET /api/pf/solve?<preflop setting>&spot=<id>&board=<cards>[&pfiters=<n>]` | Starts a postflop solve on a 3 to 5 card board. Returns progress, then the betting tree |
| `GET /api/pf/node?<same>&id=` | Postflop strategy for one decision node: `strat` (169 × actions), `reach` (169) and `freq` |
| `GET /api/node?players=&stack=&id=` | Strategy for one decision node: `strat` (169 × actions), `reach` (169) and `freq` (per action) |

## Postflop solver

The **Postflop Solver** tab starts from the ranges of a preflop solution. Choose a preflop setting (it must be solved on the Preflop Solver page, or saved there and loaded from disk), pick a heads-up line such as `BTN: Raise 2.5 → BB: Call 2.5`, enter a board and solve. Each hand's starting weight is the product of its preflop action probabilities along that line. `src/postflop.rs` runs vector-form CFR+ over one betting round (bets of 33% and 75% pot, a raise to 3x, all-in). Cards still to come are settled by exact showdown equity over all runouts, so later streets and equity realization are not modelled.

## Limitations

- Results are sampled. Frequencies for rarely reached spots (deep raise wars) are noisy, and mixed frequencies are approximate.
- The model has no postflop play, so positional advantage and postflop skill are not valued. Limping and calling are somewhat over-valued relative to real solvers.
- Fixed bet sizes only. The solver supports at most 6 players.
- Use it for intuition, not as exact truth.

## Development

```sh
cargo test        # evaluator, hand-class and tree tests
cargo build --release
```

The default iteration count is `DEFAULT_ITERATIONS` in `src/main.rs`.
