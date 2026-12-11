# Solana NNUE Chess v2 — 2216 Elo 100% On-Chain sBPF Neural Inference (Effort Levels + Sign-Once UX)

**Live App (Vercel):** [https://solana-onchain-nnue-chess.vercel.app](https://solana-onchain-nnue-chess.vercel.app)  
**30s Full Bot-vs-Bot Checkmate:** [GIF](https://solana-onchain-nnue-chess.vercel.app/bot-vs-bot-30s.gif) · [MP4](https://solana-onchain-nnue-chess.vercel.app/bot-vs-bot-30s.mp4) | **20s Human-vs-Bot Demo:** [MP4](https://solana-onchain-nnue-chess.vercel.app/demo-20s.mp4)

![Solana NNUE Chess Full 68-Ply On-Chain Bot-vs-Bot Checkmate Match](bot_vs_bot_full_match_30s.gif)

A **100% pure on-chain chess engine** deployed on **Solana Devnet** (`AZDcPd9vMa1WUqTZP6coF9dZDUxizYQhyRNKPFnWMM9Q`), executing `(768 → 768)×2 → 1` SCReLU neural network inference, a 1,544-position Grandmaster Opening Book, and a persistent Zero-Copy Coroutine Principal-Variation Search directly inside the Solana Virtual Machine (sBPF) — with **zero off-chain engines, provers, or move servers**.

## v2 Architecture Highlights

- **Zero-Copy Pinocchio sBPF Coroutine Engine (`program/`):** `#![no_std]` + `no_allocator!()` program (`~256 CU` entrypoint overhead) persisting an explicit 24-ply non-recursive coroutine stack (`166,416`-byte `GameAccount`, `0.42885 SOL` 100%-refundable rent — 57% smaller PDA footprint!) containing a `32 KB` 2-way turn-aged Transposition Table (`4,096` slots, 35-bit Zobrist keys), `16 KB` 43-bit zero-collision `EvalCache`, Countermove + Continuation + Threat-Indexed History, and `74 KB` lazy ply accumulators.
- **Lossless Parallel-Burst Multi-Tx Resumption (Selectable Effort Levels):** Because the explicit coroutine state machine freezes at the exact leaf ply on each `1.4M CU` transaction boundary (`IX_SEARCH_STEP`), parallel bursts of up to 8 `SessionKey` transactions explore **100% bit-for-bit the exact same tree** as a single uninterrupted search with **0 re-walk CUs** and ~7× lower wall-clock latency (`~2.4s` at `16 Txs` Expert default, `~6s` at `Max` ~2200 Master), plus graceful `IX_COMMIT_SEARCH` fallback.
- **Zero-Copy `(768 → 768)×2 → 1` Biased-Unmasked `u16×4` SWAR SCReLU NNUE + GM Book (`1,217,072` B):** Stored in a finalized read-only Devnet PDA (`E76wsdBckzbTXEYzV3sRYCWk4UxKm9oSRPc4FERNwL3G`, `3.134 SOL` rent) combining MIT-licensed `jw1912/akimbo` SCReLU-768 weights (`QA=181, QB=64, SCALE=400`, material-phase scaled) with a `2,048`-slot 64-bit Zobrist Opening Book (`1,544` full-strength Stockfish 14.1 MultiPV lines).
- **1-Instruction Biased-Unmasked 64-Bit SWAR (`4 × u16` per `u64`):** Biasing `fb + 16383` (`0x3FFF`) and `fw + 1024` (`0x0400`) keeps all 4 lanes strictly inside `[8876, 19954]` (`0` cross-lane carries/borrows), reducing incremental accumulator updates to raw `wrapping_add`/`wrapping_sub` with 16-neuron bit-14 (`0x4000`) ReLU zero-skipping.
- **Sign-Once Scoped Session Key UX & Auto-Rent Recovery (`web/public/`):**
  1. **1 Signature to Start:** Creates the `166 KB` `GameAccount` (`0.42885 SOL` refundable rent), funds an ephemeral browser `SessionKey` (`0.01 SOL` gas float), and delegates move-only permissions.
  2. **0 Popups During Gameplay (Human vs Bot or Autonomous Bot-vs-Bot):** `SessionKey` silently fires parallel bursts of `PlayMove`, `SearchStep`, and `AiStep` transactions while streaming live depth, node count, and evaluation telemetry.
  3. **Owner-Locked 100% Rent Refund + Auto Orphan Scanner:** On game end (or mid-search stop), `CloseGame` (`IX_CLOSE_GAME`) strictly enforces on-chain that **100%** of PDA rent + unused gas returns **only** to `game.owner`, AND `reclaimOrphanedRent()` automatically scans `localStorage` + on-chain `getProgramAccounts` on connect to recover any interrupted session's rent automatically.

## Multi-Tier On-Chain Effort Level Elo Gauntlet (576 Games vs Stockfish 14.1)

Verified across **576 full games** (`144` games per Effort Level across 12 openings as both White and Black) executing the exact on-chain Pinocchio sBPF search & CU budgets against official `Stockfish 14.1` (`UCI_LimitStrength=true`):

| Effort Level | On-Chain Compute / Turn | Avg Search Depth | Avg Search Nodes | Match Results vs Stockfish 14.1 `UCI_Elo` | Calibrated Stockfish `UCI_Elo` (95% CI) |
| :--- | :---: | :---: | :---: | :--- | :---: |
| **⚡ Low (`1 Tx`)** | `1.00 Tx` (~1.16M CUs) | `1.34 + Q` (+ GM Book) | `85.5` | `53.1%` vs SF 1450 (`25W-1D-22L`) | **`1440 ± 69`** |
| **⚔️ Med (`6 Txs`)** | `5.55 Txs` (~6.6M CUs) | `3.64 + Q` (+ GM Book) | `629.6` | `57.3%` vs SF 1750 (`26W-3D-19L`) · `33.3%` vs SF 1900 | **`1771 ± 63`** |
| **🔥 High (`24 Txs`)** | `21.98 Txs` (~26M CUs) | `5.97 + Q` (+ GM Book) | `2,465.5` | `65.6%` vs SF 1900 (`29W-5D-14L`) · `54.2%` vs SF 2050 (`21W-10D-17L`) | **`2012 ± 60`** |
| **👑 Max (`116 Txs` cap)** | `99.33 Txs` (~118M CUs) | `8.74 + Q` (+ GM Book) | `10,097.3` | **`80.2%` vs SF 2050 (`36W-5D-7L`)** · `39.6%` vs SF 2200 (`12W-14D-22L`) · **`42.7%` vs SF 2300 (`16W-9D-23L`)** | **`2216 ± 59`** |

*(Strict FIDE / Stockfish `UCI_Elo` scale — corresponds to ~2400–2500+ online rapid/blitz rating on Lichess / Chess.com at Max Effort.)*

## Live Solana Devnet Addresses

- **Program ID:** `AZDcPd9vMa1WUqTZP6coF9dZDUxizYQhyRNKPFnWMM9Q`
- **v2 SCReLU-768 NNUE + GM Opening Book Account (`1,217,072` B):** `E76wsdBckzbTXEYzV3sRYCWk4UxKm9oSRPc4FERNwL3G`

## Repository Layout

- `program/` — Pinocchio zero-copy sBPF Rust smart contract (`board.rs`, `nnue.rs`, `search.rs`, `lib.rs`)
- `arena/` — Multi-threaded 576-game Stockfish 14.1 `UCI_Elo` tournament runner executing the exact sBPF engine
- `scripts/` — `pack_screlu768_v2.py` (`u16×4` Biased-SWAR + GM Opening Book packer) & `build_opening_book.py`
- `weights/` — Opening book binary, metadata (`nnue_v2_meta.json`), and verified 576-game Elo benchmark (`elo_benchmark_v2.json`)
- `client/` — Resumable HTTP-batched Devnet zero-copy weight uploader (`deploy_weights.mjs`)
- `web/` — Static Vercel frontend (`web/public/`) with Effort Level selector, Sign-Once SessionKey UX, & autonomous Bot-vs-Bot mode
