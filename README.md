# Solana NNUE Chess — 100% On-Chain sBPF Neural Inference (Sign-Once UX)

**Live App (Vercel):** [https://solana-onchain-nnue-chess.vercel.app](https://solana-onchain-nnue-chess.vercel.app)  
**30s Full Bot-vs-Bot Checkmate:** [GIF](https://solana-onchain-nnue-chess.vercel.app/bot-vs-bot-30s.gif) · [MP4](https://solana-onchain-nnue-chess.vercel.app/bot-vs-bot-30s.mp4) | **20s Human-vs-Bot Demo:** [MP4](https://solana-onchain-nnue-chess.vercel.app/demo-20s.mp4)

![Solana NNUE Chess Full 68-Ply On-Chain Bot-vs-Bot Checkmate Match](bot_vs_bot_full_match_30s.gif)

A 100% on-chain chess AI deployed on **Solana Devnet** (`AZDcPd9vMa1WUqTZP6coF9dZDUxizYQhyRNKPFnWMM9Q`), executing quantized neural network inference and alpha-beta search directly inside the Solana Virtual Machine (sBPF) within a single transaction.

## Highlights

- **Zero-Copy Pinocchio sBPF Engine (`program/`):** `#![no_std]` + `no_allocator!()` program (`104 KB` binary, ~256 CU entrypoint overhead) placing a `31.5 KB` `SearchWorkspace` (transposition table, ply accumulators, move buffers, killer/history tables) directly in sBPF's static heap at `0 CU` allocation cost.
- **Zero-Copy `(768 → 128)×2 → 1` SCReLU NNUE (`192.8 KB`):** Stored in a single read-only Devnet account (`63qXRzN628eY74DD54gZDYwkkNyX3ETxyjhJ5ekbQJB9`), distilled across 140,000 legal chess game positions from `jw1912/akimbo`'s 3500-Elo Bullet NNUE.
- **64-Bit SWAR (`4 × i16` per `u64` register) + 4-Lane ReLU Sparsity:** Custom 64-bit SIMD-Within-A-Register accumulator updates and 4-neuron sign-bit ReLU skipping cut per-node compute in half (~`5,700 CUs/node`), fitting **~215 evaluated NNUE + quiescence nodes** (`depth 2–3 + Q`) inside a single 1.4M CU transaction.
- **Sign-Once Scoped Session Key UX (`web/public/`):**
  1. **1 Signature to Start:** Creates the `1,040`-byte `GameAccount`, funds an ephemeral in-memory `SessionKey` with a tiny `0.001 SOL` gas float, and authorizes move-only delegation.
  2. **0 Popups During Gameplay (or Autonomous Bot-vs-Bot Demo):** `SessionKey` silently signs every `PlayMove` (`IX_PLAY_MOVE`) or autonomous `AiStep` (`IX_AI_STEP`).
  3. **Owner-Locked Rent Refund:** On game end, `SessionKey` triggers `CloseGame` (`IX_CLOSE_GAME`), which strictly enforces on-chain that 100% of rent + unused gas returns **only** to `game.owner`.

## Single-Transaction Elo Gauntlet (160 Games)

Measured under the exact stateless single-transaction `1.14M–1.31M CU` budget across 10 balanced openings (playing both White and Black):

| Opponent | W – D – L | Score % | Avg Search Depth | Avg Nodes / Tx |
| :--- | :---: | :---: | :---: | :---: |
| Random Legal Mover | `20 - 0 - 0` | **100.0%** | 1.87 + Q | 206.6 |
| Greedy Material+PST (1-Ply) | `20 - 0 - 0` | **100.0%** | 2.04 + Q | 212.1 |
| Classical PeSTO Alpha-Beta (3-Ply) | `8 - 5 - 7` | **52.5%** | 1.95 + Q | 214.2 |
| Stockfish 14.1 (`UCI_Elo 1350`) | `2 - 1 - 17` | **12.5%** | 1.84 + Q | 208.7 |
| Stockfish 14.1 (`UCI_Elo 1550`) | `2 - 0 - 18` | **10.0%** | 1.77 + Q | 211.3 |

*(~1100–1200 strict FIDE/Stockfish `UCI_Elo` scale; ~1500–1600 casual Chess.com/Lichess rapid/blitz human scale.)*

## Live Solana Devnet Addresses

- **Program ID:** `AZDcPd9vMa1WUqTZP6coF9dZDUxizYQhyRNKPFnWMM9Q`
- **NNUE Weights Account (`197,424` B):** `63qXRzN628eY74DD54gZDYwkkNyX3ETxyjhJ5ekbQJB9`

## Repository Layout

- `program/` — Pinocchio zero-copy sBPF Rust smart contract (`board.rs`, `nnue.rs`, `search.rs`, `lib.rs`)
- `arena/` — Native legal-position generator & 160-game Stockfish UCI Elo tournament runner
- `scripts/distill_akimbo_nnue.py` — PyTorch quantization-aware NNUE distillation script
- `weights/` — Quantized `192.8 KB` NNUE payload (`nnue_768x128_payload.bin`), metadata, and Elo benchmark JSON
- `client/` — Devnet chunked zero-copy weight uploader & CLI sign-once demo script
- `web/` — Static Vercel frontend (`web/public/`) & Playwright Devnet video recorder (`record_session.mjs`)
