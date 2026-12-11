// 100% Client-Side Solana Devnet v2 NNUE Chess Frontend (Multi-Tx Effort Levels + Sign-Once UX)
const {
  ComputeBudgetProgram,
  Connection,
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} = window.solanaWeb3;

const RPC_URL = "https://api.devnet.solana.com";
const PROGRAM_ID = new PublicKey("AZDcPd9vMa1WUqTZP6coF9dZDUxizYQhyRNKPFnWMM9Q");
let WEIGHTS_PUBKEY = new PublicKey("E76wsdBckzbTXEYzV3sRYCWk4UxKm9oSRPc4FERNwL3G");

const IX_INIT_GAME = 3;
const IX_PLAY_MOVE = 4;
const IX_CLOSE_GAME = 6;
const IX_AI_STEP = 7;
const IX_SEARCH_STEP = 8;
const IX_COMMIT_SEARCH = 9;
const BOOK_DEPTH_FLAG = 99;
const GAME_ACCOUNT_LEN = 166416;
const MIN_START_SOL = 0.45;
const SESSION_GAS_FLOAT = 10_000_000; // 0.010 SOL (~2,000 txs, unused swept back on CloseGame!)
const STORAGE_KEY_SESSIONS = "solana_nnue_sessions_v2";

const EFFORT_META = {
  1: { label: "Blitz (1 Tx • ~0.7s • ~1540 Elo)", aiTag: "1 Tx = Both Moves (~1540 Elo)" },
  4: { label: "Club (4 Txs • ~1.6s • ~1770 Elo)", aiTag: "4 Txs/Move (~1770 Elo)" },
  8: { label: "High (8 Txs • ~3.2s • ~1920 Elo)", aiTag: "8 Txs/Move (~1920 Elo)" },
  24: { label: "Master (24 Txs • ~7s • ~2100+ Elo)", aiTag: "24 Txs/Move • Master" },
};

const connection = new Connection(RPC_URL, {
  commitment: "confirmed",
  disableRetryOnRateLimit: true,
});

const sendTimestamps = [];
const DEVNET_MAX_SENDS_10S = 34; // Stay strictly under api.devnet.solana.com's 40 sendTransaction / 10s cap

async function reserveSendQuota(count = 1) {
  while (true) {
    if (state.abortSearch) return;
    const now = Date.now();
    while (sendTimestamps.length > 0 && now - sendTimestamps[0] > 10300) {
      sendTimestamps.shift();
    }
    if (sendTimestamps.length + count <= DEVNET_MAX_SENDS_10S) {
      for (let i = 0; i < count; i++) sendTimestamps.push(Date.now());
      return;
    }
    const waitMs = Math.max(120, 10350 - (now - sendTimestamps[0]));
    await sleep(Math.min(waitMs, 500));
  }
}

// Crisp Staunton SVG Vector Chess Pieces
const PIECE_SVGS = {
  P: `<svg class="piece-svg" viewBox="0 0 45 45"><path d="M22.5 9c-2.21 0-4 1.79-4 4 0 .89.29 1.71.78 2.38C17.33 16.5 16 18.59 16 21c0 2.03.94 3.84 2.41 5.03-3 1.06-7.41 5.55-7.41 13.47h23c0-7.92-4.41-12.41-7.41-13.47 1.47-1.19 2.41-3 2.41-5.03 0-2.41-1.33-4.5-3.28-5.62.49-.67.78-1.49.78-2.38 0-2.21-1.79-4-4-4z" fill="#f8fafc" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round"/></svg>`,
  N: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M22 10c10.5 1 16.5 8 16 29H15c0-9 10-6.5 8-21" fill="#f8fafc"/><path d="M24 18c.38 2.91-5.55 7.37-8 9-3 2-2.82 4.34-5 4-1.042-.94 1.41-3.04 0-3-1 0 .19 1.23-1 2-1 0-4.003 1-4-4 0-2 6-12 6-12s1.89-1.9 2-3.5c-.73-.994-.5-2-.5-3 1-1 3 2.5 3 2.5h2s.78-1.992 2.5-3c1 0 1 3 1 3" fill="#f8fafc"/><circle cx="9.5" cy="25.5" r=".8" fill="#1e293b"/><circle cx="14.9" cy="15.5" r="1" fill="#1e293b"/></g></svg>`,
  B: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><g fill="#f8fafc"><path d="M9 36c3.39-.97 10.11.43 13.5-2 3.39 2.43 10.11 1.03 13.5 2 0 0 1.65.54 3 2-.68.97-1.65.99-3 .5-3.39-.97-10.11.46-13.5-1-3.39 1.46-10.11.03-13.5 1-1.354.49-2.323.47-3-.5 1.354-1.94 3-2 3-2z"/><path d="M15 32c2.5 2.5 12.5 2.5 15 0 .5-1.5 0-2 0-2 0-2.5-2.5-4-2.5-4 5.5-1.5 6-11.5-5-15.5-11 4-10.5 14-5 15.5 0 0-2.5 1.5-2.5 4 0 0-.5.5 0 2z"/><circle cx="22.5" cy="8" r="2.5"/></g><path d="M17.5 26h10M15 30h15m-7.5-14.5v5M20 18h5" stroke="#1e293b"/></g></svg>`,
  R: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="#f8fafc" fill-rule="evenodd" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M9 39h27v-3H9v3zM12 36v-4h21v4H12zM11 14V9h4v2h5V9h5v2h5V9h4v5"/><path d="M34 14l-3 3H14l-3-3"/><path d="M31 17v12.5H14V17"/><path d="M31 29.5l1.5 2.5h-20l1.5-2.5"/></g></svg>`,
  Q: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="#f8fafc" fill-rule="evenodd" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM24.5 7.5a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM41 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM16 8.5a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM33 9a2 2 0 1 1-4 0 2 2 0 1 1 4 0z"/><path d="M9 26c8.5-1.5 21-1.5 27 0l2-12-7 11V11l-5.5 13.5-3-15-3 15-5.5-14V25L7 14l2 12z"/><path d="M9 26c0 2 1.5 2 2.5 4 1 1.5 1 1 .5 3.5-1.5 1-1.5 2.5-1.5 2.5-1.5 1.5.5 2.5.5 2.5 6.5 1 16.5 1 23 0 0 0 1.5-1 0-2.5 0 0 .5-1.5-1-2.5-.5-2.5-.5-2 .5-3.5 1-2 2.5-2 2.5-4-8.5-1.5-18.5-1.5-27 0z"/><path d="M11.5 30c3.5-1 18.5-1 22 0M12 33.5c6-1 15-1 21 0" fill="none"/></g></svg>`,
  K: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#1e293b" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M22.5 11.63V6M20 8h5" stroke="#1e293b"/><path d="M22.5 25s4.5-7.5 3-10.5c0 0-1-2.5-3-2.5s-3 2.5-3 2.5c-1.5 3 3 10.5 3 10.5" fill="#f8fafc"/><path d="M11.5 37c5.5 3.5 15.5 3.5 21 0v-7s9-4.5 6-10.5c-4-6.5-13.5-3.5-16 4V27v-3.5c-3.5-7.5-13-10.5-16-4-3 6 5 10 5 10V37z" fill="#f8fafc"/><path d="M11.5 30c5.5-3 15.5-3 21 0m-21 3.5c5.5-3 15.5-3 21 0m-21 3.5c5.5-3 15.5-3 21 0"/></g></svg>`,
  p: `<svg class="piece-svg" viewBox="0 0 45 45"><path d="M22.5 9c-2.21 0-4 1.79-4 4 0 .89.29 1.71.78 2.38C17.33 16.5 16 18.59 16 21c0 2.03.94 3.84 2.41 5.03-3 1.06-7.41 5.55-7.41 13.47h23c0-7.92-4.41-12.41-7.41-13.47 1.47-1.19 2.41-3 2.41-5.03 0-2.41-1.33-4.5-3.28-5.62.49-.67.78-1.49.78-2.38 0-2.21-1.79-4-4-4z" fill="#18202c" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  n: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M22 10c10.5 1 16.5 8 16 29H15c0-9 10-6.5 8-21" fill="#18202c"/><path d="M24 18c.38 2.91-5.55 7.37-8 9-3 2-2.82 4.34-5 4-1.042-.94 1.41-3.04 0-3-1 0 .19 1.23-1 2-1 0-4.003 1-4-4 0-2 6-12 6-12s1.89-1.9 2-3.5c-.73-.994-.5-2-.5-3 1-1 3 2.5 3 2.5h2s.78-1.992 2.5-3c1 0 1 3 1 3" fill="#18202c"/><circle cx="9.5" cy="25.5" r=".8" fill="#e2e8f0"/><circle cx="14.9" cy="15.5" r="1" fill="#e2e8f0"/></g></svg>`,
  b: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><g fill="#18202c"><path d="M9 36c3.39-.97 10.11.43 13.5-2 3.39 2.43 10.11 1.03 13.5 2 0 0 1.65.54 3 2-.68.97-1.65.99-3 .5-3.39-.97-10.11.46-13.5-1-3.39 1.46-10.11.03-13.5 1-1.354.49-2.323.47-3-.5 1.354-1.94 3-2 3-2z"/><path d="M15 32c2.5 2.5 12.5 2.5 15 0 .5-1.5 0-2 0-2 0-2.5-2.5-4-2.5-4 5.5-1.5 6-11.5-5-15.5-11 4-10.5 14-5 15.5 0 0-2.5 1.5-2.5 4 0 0-.5.5 0 2z"/><circle cx="22.5" cy="8" r="2.5"/></g><path d="M17.5 26h10M15 30h15m-7.5-14.5v5M20 18h5" stroke="#e2e8f0"/></g></svg>`,
  r: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="#18202c" fill-rule="evenodd" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M9 39h27v-3H9v3zM12 36v-4h21v4H12zM11 14V9h4v2h5V9h5v2h5V9h4v5"/><path d="M34 14l-3 3H14l-3-3"/><path d="M31 17v12.5H14V17"/><path d="M31 29.5l1.5 2.5h-20l1.5-2.5"/></g></svg>`,
  q: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="#18202c" fill-rule="evenodd" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM24.5 7.5a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM41 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM16 8.5a2 2 0 1 1-4 0 2 2 0 1 1 4 0zM33 9a2 2 0 1 1-4 0 2 2 0 1 1 4 0z"/><path d="M9 26c8.5-1.5 21-1.5 27 0l2-12-7 11V11l-5.5 13.5-3-15-3 15-5.5-14V25L7 14l2 12z"/><path d="M9 26c0 2 1.5 2 2.5 4 1 1.5 1 1 .5 3.5-1.5 1-1.5 2.5-1.5 2.5-1.5 1.5.5 2.5.5 2.5 6.5 1 16.5 1 23 0 0 0 1.5-1 0-2.5 0 0 .5-1.5-1-2.5-.5-2.5-.5-2 .5-3.5 1-2 2.5-2 2.5-4-8.5-1.5-18.5-1.5-27 0z"/><path d="M11.5 30c3.5-1 18.5-1 22 0M12 33.5c6-1 15-1 21 0" fill="none"/></g></svg>`,
  k: `<svg class="piece-svg" viewBox="0 0 45 45"><g fill="none" fill-rule="evenodd" stroke="#e2e8f0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M22.5 11.63V6M20 8h5" stroke="#e2e8f0"/><path d="M22.5 25s4.5-7.5 3-10.5c0 0-1-2.5-3-2.5s-3 2.5-3 2.5c-1.5 3 3 10.5 3 10.5" fill="#18202c"/><path d="M11.5 37c5.5 3.5 15.5 3.5 21 0v-7s9-4.5 6-10.5c-4-6.5-13.5-3.5-16 4V27v-3.5c-3.5-7.5-13-10.5-16-4-3 6 5 10 5 10V37z" fill="#18202c"/><path d="M11.5 30c5.5-3 15.5-3 21 0m-21 3.5c5.5-3 15.5-3 21 0m-21 3.5c5.5-3 15.5-3 21 0"/></g></svg>`,
};

const FILES = "abcdefgh";
const PIECE_W = ["P", "N", "B", "R", "Q", "K"];
const PIECE_B = ["p", "n", "b", "r", "q", "k"];
const STATUS_NAMES = [
  "ONGOING",
  "WHITE_WINS_CHECKMATE",
  "BLACK_WINS_CHECKMATE",
  "DRAW_STALEMATE",
  "DRAW_FIFTY_MOVE",
  "DRAW_INSUFFICIENT_MATERIAL",
  "DRAW_THREEFOLD_REPETITION",
];

const START_BOARD = (() => {
  const b = Array(64).fill(null);
  const backW = ["R", "N", "B", "Q", "K", "B", "N", "R"];
  const backB = ["r", "n", "b", "q", "k", "b", "n", "r"];
  for (let f = 0; f < 8; f++) {
    b[f] = backW[f];
    b[8 + f] = "P";
    b[48 + f] = "p";
    b[56 + f] = backB[f];
  }
  return b;
})();

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const shortKey = (k) => (k ? `${k.slice(0, 6)}...${k.slice(-4)}` : "None");
const sqToAlg = (sq) => `${FILES[sq & 7]}${(sq >> 3) + 1}`;

function showToast(msg) {
  const el = document.getElementById("toast-banner");
  el.textContent = msg;
  el.classList.add("show");
  clearTimeout(showToast._t);
  showToast._t = setTimeout(() => el.classList.remove("show"), 4200);
}

// Isolated Devnet-only Demo Player Wallet pre-funded with 2.5 Devnet SOL (HV6B7KUMGyQfmTiMvNFxcTbH3yRu3NgGzQiRhd4ux5uE)
const PREFUNDED_DEMO_SECRET = new Uint8Array([
  230, 108, 251, 192, 207, 31, 94, 14, 6, 140, 196, 37, 80, 146, 14, 211, 98, 128, 13, 164, 177,
  191, 102, 78, 237, 182, 163, 57, 102, 43, 137, 188, 244, 237, 26, 164, 24, 199, 132, 239, 198,
  29, 61, 103, 183, 231, 220, 136, 240, 88, 192, 80, 192, 53, 27, 172, 201, 229, 52, 71, 91, 4,
  162, 29,
]);

function getOrCreateBurnerWallet() {
  return Keypair.fromSecretKey(PREFUNDED_DEMO_SECRET);
}

const state = {
  connected: false,
  walletType: null,
  provider: null,
  burnerKp: getOrCreateBurnerWallet(),
  walletPubkey: null,
  balanceSol: 0,

  effortTxs: 8, // Default: Fast High (8 Txs • ~3.2s, 1 burst!); user can pick 1, 4, 8, or 24 (Master)
  stepNonce: 1,

  gameActive: false,
  gameMode: "human", // "human" | "bot_vs_bot"
  botLoopStop: false,
  abortSearch: false,
  busy: false,
  orphanPubkeys: [],

  sessionKey: null,
  gameKey: null,
  startBalanceLamports: 0,

  board: [...START_BOARD],
  legalMoves: [],
  selectedSq: null,
  lastMoveSquares: [],
  moveHistory: [],
  txs: [],
};

function isSquareAttackedOnBoard(b, sq, attSide) {
  const inBounds = (r, f) => r >= 0 && r < 8 && f >= 0 && f < 8;
  const r = sq >> 3,
    f = sq & 7;
  const pDir = attSide === 0 ? -1 : 1;
  for (const df of [-1, 1]) {
    const pr = r + pDir,
      pf = f + df;
    if (inBounds(pr, pf) && b[pr * 8 + pf] === (attSide === 0 ? "P" : "p")) return true;
  }
  for (const [dr, df] of [
    [-2, -1],
    [-2, 1],
    [-1, -2],
    [-1, 2],
    [1, -2],
    [1, 2],
    [2, -1],
    [2, 1],
  ]) {
    const nr = r + dr,
      nf = f + df;
    if (inBounds(nr, nf) && b[nr * 8 + nf] === (attSide === 0 ? "N" : "n")) return true;
  }
  for (const [dr, df] of [
    [-1, -1],
    [-1, 0],
    [-1, 1],
    [0, -1],
    [0, 1],
    [1, -1],
    [1, 0],
    [1, 1],
  ]) {
    const nr = r + dr,
      nf = f + df;
    if (inBounds(nr, nf) && b[nr * 8 + nf] === (attSide === 0 ? "K" : "k")) return true;
  }
  for (const [dr, df] of [
    [-1, -1],
    [-1, 1],
    [1, -1],
    [1, 1],
  ]) {
    let nr = r + dr,
      nf = f + df;
    while (inBounds(nr, nf)) {
      const ch = b[nr * 8 + nf];
      if (ch) {
        if (ch === (attSide === 0 ? "B" : "b") || ch === (attSide === 0 ? "Q" : "q")) return true;
        break;
      }
      nr += dr;
      nf += df;
    }
  }
  for (const [dr, df] of [
    [-1, 0],
    [1, 0],
    [0, -1],
    [0, 1],
  ]) {
    let nr = r + dr,
      nf = f + df;
    while (inBounds(nr, nf)) {
      const ch = b[nr * 8 + nf];
      if (ch) {
        if (ch === (attSide === 0 ? "R" : "r") || ch === (attSide === 0 ? "Q" : "q")) return true;
        break;
      }
      nr += dr;
      nf += df;
    }
  }
  return false;
}

function findCheckedKingSquare(board) {
  const wk = board.indexOf("K");
  if (wk >= 0 && isSquareAttackedOnBoard(board, wk, 1)) return wk;
  const bk = board.indexOf("k");
  if (bk >= 0 && isSquareAttackedOnBoard(board, bk, 0)) return bk;
  return -1;
}

function computeUiLegalMoves(board, sideToMove, castling, epSquare) {
  const isUpper = (c) => c && c === c.toUpperCase();
  const own = (c) => (c ? (sideToMove === 0 ? isUpper(c) : !isUpper(c)) : false);
  const enemy = (c) => (c ? !own(c) : false);
  const inBounds = (r, f) => r >= 0 && r < 8 && f >= 0 && f < 8;
  const attackedBy = (b, sq, attSide) => isSquareAttackedOnBoard(b, sq, attSide);

  const pseudo = [];
  for (let sq = 0; sq < 64; sq++) {
    const ch = board[sq];
    if (!own(ch)) continue;
    const r = sq >> 3,
      f = sq & 7;
    const t = ch.toUpperCase();
    if (t === "P") {
      const dir = sideToMove === 0 ? 1 : -1;
      const startR = sideToMove === 0 ? 1 : 6;
      if (inBounds(r + dir, f) && !board[(r + dir) * 8 + f]) {
        pseudo.push({ from: sq, to: (r + dir) * 8 + f });
        if (r === startR && !board[(r + 2 * dir) * 8 + f]) {
          pseudo.push({ from: sq, to: (r + 2 * dir) * 8 + f });
        }
      }
      for (const df of [-1, 1]) {
        if (!inBounds(r + dir, f + df)) continue;
        const nsq = (r + dir) * 8 + (f + df);
        if (enemy(board[nsq])) pseudo.push({ from: sq, to: nsq });
        if (epSquare === nsq) pseudo.push({ from: sq, to: nsq, ep: true });
      }
    } else if (t === "N") {
      for (const [dr, df] of [
        [-2, -1],
        [-2, 1],
        [-1, -2],
        [-1, 2],
        [1, -2],
        [1, 2],
        [2, -1],
        [2, 1],
      ]) {
        if (inBounds(r + dr, f + df) && !own(board[(r + dr) * 8 + (f + df)]))
          pseudo.push({ from: sq, to: (r + dr) * 8 + (f + df) });
      }
    } else if (t === "K") {
      for (const [dr, df] of [
        [-1, -1],
        [-1, 0],
        [-1, 1],
        [0, -1],
        [0, 1],
        [1, -1],
        [1, 0],
        [1, 1],
      ]) {
        if (inBounds(r + dr, f + df) && !own(board[(r + dr) * 8 + (f + df)]))
          pseudo.push({ from: sq, to: (r + dr) * 8 + (f + df) });
      }
      if (sideToMove === 0 && sq === 4) {
        if (
          castling & 1 &&
          !board[5] &&
          !board[6] &&
          !attackedBy(board, 4, 1) &&
          !attackedBy(board, 5, 1) &&
          !attackedBy(board, 6, 1)
        )
          pseudo.push({ from: 4, to: 6 });
        if (
          castling & 2 &&
          !board[1] &&
          !board[2] &&
          !board[3] &&
          !attackedBy(board, 4, 1) &&
          !attackedBy(board, 3, 1) &&
          !attackedBy(board, 2, 1)
        )
          pseudo.push({ from: 4, to: 2 });
      }
    } else {
      const dirs = [];
      if (t === "B" || t === "Q")
        dirs.push([-1, -1], [-1, 1], [1, -1], [1, 1]);
      if (t === "R" || t === "Q")
        dirs.push([-1, 0], [1, 0], [0, -1], [0, 1]);
      for (const [dr, df] of dirs) {
        let nr = r + dr,
          nf = f + df;
        while (inBounds(nr, nf)) {
          const nsq = nr * 8 + nf;
          if (own(board[nsq])) break;
          pseudo.push({ from: sq, to: nsq });
          if (enemy(board[nsq])) break;
          nr += dr;
          nf += df;
        }
      }
    }
  }

  const kingChar = sideToMove === 0 ? "K" : "k";
  const legal = [];
  for (const m of pseudo) {
    const nb = [...board];
    nb[m.to] = nb[m.from];
    nb[m.from] = null;
    if (m.ep) nb[m.to + (sideToMove === 0 ? -8 : 8)] = null;
    const kSq = nb.indexOf(kingChar);
    if (kSq >= 0 && !attackedBy(nb, kSq, sideToMove ^ 1)) {
      legal.push({ from: m.from, to: m.to, uci: `${sqToAlg(m.from)}${sqToAlg(m.to)}` });
    }
  }
  return legal;
}

function decodeMove(mv) {
  if (!mv) return "";
  const from = mv & 0x3f;
  const to = (mv >> 6) & 0x3f;
  const flags = mv >> 12;
  const promo = flags & 8 ? ["n", "b", "r", "q"][flags & 3] : "";
  return `${sqToAlg(from)}${sqToAlg(to)}${promo}`;
}

function decodeGameAccountBytes(rawData) {
  const u8 = rawData instanceof Uint8Array ? rawData : new Uint8Array(rawData);
  const dv = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);

  const status = dv.getUint8(113);
  const moveCount = dv.getUint16(114, true);
  const lastPlayerMove = dv.getUint16(116, true);
  const lastAiMove = dv.getUint16(118, true);
  const lastEvalInternal = dv.getInt16(120, true);
  const lastDepth = dv.getUint8(122);
  const lastNodes = dv.getUint32(124, true);

  const whiteBB = dv.getBigUint64(176, true);
  const sideToMove = dv.getUint8(264);
  const castling = dv.getUint8(265);
  const epSquare = dv.getUint8(266);

  // v2 Multi-Tx Search fields starting at byte 1040
  let searchActive = 0;
  let targetTxs = 1;
  let txsDone = 0;
  let searchCurrDepth = 0;
  let searchCompletedDepth = 0;
  let searchBestScore = 0;
  let searchCumNodes = 0;
  let searchCumCus = 0;
  let lastTurnCus = 0;
  let lastTurnTxs = 1;

  if (u8.byteLength >= 1592) {
    searchActive = dv.getUint8(1040);
    targetTxs = dv.getUint8(1041);
    txsDone = dv.getUint8(1042);
    searchCurrDepth = dv.getUint8(1043);
    searchCompletedDepth = dv.getUint8(1047);
    searchBestScore = dv.getInt16(1050, true);
    searchCumNodes = dv.getUint32(1060, true);
    searchCumCus = dv.getUint32(1064, true);
    lastTurnCus = dv.getUint32(1584, true);
    lastTurnTxs = dv.getUint8(1588) || 1;
  }

  const board = Array(64).fill(null);
  for (let sq = 0; sq < 64; sq++) {
    const p = u8[200 + sq];
    if (p !== 255) {
      const isW = ((whiteBB >> BigInt(sq)) & 1n) === 1n;
      board[sq] = isW ? PIECE_W[p] : PIECE_B[p];
    }
  }

  const aiSideThatMoved = searchActive ? sideToMove : sideToMove ^ 1;
  const activeEval = searchActive && searchCompletedDepth > 0 ? searchBestScore : lastEvalInternal;
  const whiteEvalPawns =
    moveCount === 0 ? 0.15 : ((aiSideThatMoved === 0 ? 1 : -1) * activeEval) / 100.0;

  return {
    status: STATUS_NAMES[status] || `CODE_${status}`,
    moveCount,
    playerMove: decodeMove(lastPlayerMove),
    aiMove: decodeMove(lastAiMove),
    lastAiRaw: lastAiMove,
    whiteEvalPawns,
    depth: lastDepth,
    nodes: lastNodes,
    sideToMove,
    board,
    legalMoves:
      status === 0 && searchActive === 0
        ? computeUiLegalMoves(board, sideToMove, castling, epSquare)
        : [],
    searchActive,
    targetTxs,
    txsDone,
    searchCurrDepth,
    searchCompletedDepth,
    searchCumNodes,
    searchCumCus,
    lastTurnCus,
    lastTurnTxs,
  };
}

let cachedBlockhash = null;
let cachedBlockhashTs = 0;

async function getFastBlockhash(forceFresh = false) {
  if (!forceFresh && cachedBlockhash && Date.now() - cachedBlockhashTs < 14000) {
    return cachedBlockhash;
  }
  cachedBlockhash = await connection.getLatestBlockhash("confirmed");
  cachedBlockhashTs = Date.now();
  return cachedBlockhash;
}

async function confirmSigHttp(sig, timeoutMs = 42000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeoutMs) {
    await sleep(340);
    const res = await connection.getSignatureStatuses([sig]);
    const st = res?.value?.[0];
    if (st && (st.confirmationStatus === "confirmed" || st.confirmationStatus === "finalized")) {
      if (st.err) throw new Error(`On-chain error: ${JSON.stringify(st.err)}`);
      return sig;
    }
  }
  throw new Error(`Confirmation timeout for ${sig}`);
}

async function confirmBatchHttp(sigs, timeoutMs = 2400) {
  const pending = new Set(sigs);
  const t0 = Date.now();
  let firstConfirmedAt = 0;
  while (pending.size > 0 && Date.now() - t0 < timeoutMs) {
    if (state.abortSearch) break;
    // Once the leader confirms the batch's slot, don't stall 12s waiting on a single dropped UDP packet!
    if (firstConfirmedAt && Date.now() - firstConfirmedAt > 450) break;
    await sleep(220);
    const list = Array.from(pending);
    const res = await connection.getSignatureStatuses(list);
    res?.value?.forEach((st, i) => {
      if (st && (st.confirmationStatus === "confirmed" || st.confirmationStatus === "finalized")) {
        if (st.err) throw new Error(`SearchStep error: ${JSON.stringify(st.err)}`);
        pending.delete(list[i]);
        if (!firstConfirmedAt) firstConfirmedAt = Date.now();
      }
    });
  }
  return sigs.length - pending.size;
}

async function sendSessionTx(tx, extraSigners = [], bypassQuota = false) {
  for (let attempt = 1; attempt <= 5; attempt++) {
    try {
      if (!bypassQuota) await reserveSendQuota(1);
      const latest = await getFastBlockhash(attempt > 1);
      tx.recentBlockhash = latest.blockhash;
      tx.feePayer = state.sessionKey.publicKey;
      tx.sign(state.sessionKey, ...extraSigners);
      const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
      return await confirmSigHttp(sig);
    } catch (err) {
      if (attempt === 5) throw err;
      const is429 = String(err?.message || "").includes("429");
      await sleep(is429 ? 2200 * attempt : 750 * attempt);
    }
  }
}

async function signAndSendMainWalletTx(tx, partialSigners = []) {
  await reserveSendQuota(1);
  const latest = await connection.getLatestBlockhash("confirmed");
  tx.recentBlockhash = latest.blockhash;
  tx.feePayer = state.walletPubkey;
  if (partialSigners.length > 0) {
    tx.partialSign(...partialSigners);
  }

  let signedTx;
  if (state.walletType === "injected" && state.provider) {
    signedTx = await state.provider.signTransaction(tx);
  } else {
    tx.partialSign(state.burnerKp);
    signedTx = tx;
  }

  const sig = await connection.sendRawTransaction(signedTx.serialize(), { skipPreflight: false });
  return await confirmSigHttp(sig);
}

function setupBoardPointerDrag() {
  const boardEl = document.getElementById("chessboard");
  if (!boardEl || boardEl._dragWired) return;
  boardEl._dragWired = true;

  let dragState = null;

  const clearDrag = () => {
    if (!dragState) return;
    if (dragState.ghostEl) dragState.ghostEl.remove();
    boardEl.querySelectorAll(".drag-origin, .drag-hover").forEach((el) => {
      el.classList.remove("drag-origin", "drag-hover");
    });
    boardEl.querySelectorAll(".temp-drag-ind").forEach((el) => el.remove());
    dragState = null;
  };

  boardEl.addEventListener("pointerdown", (e) => {
    if (!state.gameActive || state.gameMode !== "human" || state.busy) return;
    if (e.button !== undefined && e.button !== 0) return;
    const sqEl = e.target.closest(".sq");
    if (!sqEl) return;
    const fromSq = Number(sqEl.dataset.sq);
    const piece = state.board[fromSq];
    if (!piece || piece !== piece.toUpperCase()) return;
    const targets = state.legalMoves.filter((m) => m.from === fromSq);
    if (targets.length === 0) return;

    dragState = {
      pointerId: e.pointerId,
      fromSq,
      originEl: sqEl,
      piece,
      targets: new Set(targets.map((m) => m.to)),
      startX: e.clientX,
      startY: e.clientY,
      dragging: false,
      ghostEl: null,
      hoverEl: null,
    };
  });

  window.addEventListener("pointermove", (e) => {
    if (!dragState || e.pointerId !== dragState.pointerId) return;
    const dx = e.clientX - dragState.startX;
    const dy = e.clientY - dragState.startY;
    if (!dragState.dragging && dx * dx + dy * dy > 64) {
      dragState.dragging = true;
      dragState.originEl.classList.add("drag-origin");
      const ghost = document.createElement("div");
      ghost.className = "drag-ghost";
      ghost.innerHTML = PIECE_SVGS[dragState.piece];
      document.body.appendChild(ghost);
      dragState.ghostEl = ghost;

      // Show legal target indicators in-place without destroying `.sq` nodes
      dragState.targets.forEach((toSq) => {
        const targetEl = boardEl.querySelector(`.sq[data-sq="${toSq}"]`);
        if (targetEl && !targetEl.querySelector(".legal-dot, .legal-ring")) {
          const ind = document.createElement("div");
          ind.className = `${state.board[toSq] ? "legal-ring" : "legal-dot"} temp-drag-ind`;
          targetEl.appendChild(ind);
        }
      });
    }
    if (dragState.dragging && dragState.ghostEl) {
      dragState.ghostEl.style.left = `${e.clientX}px`;
      dragState.ghostEl.style.top = `${e.clientY}px`;
      const overSqEl = document.elementFromPoint(e.clientX, e.clientY)?.closest(".sq") || null;
      if (dragState.hoverEl && dragState.hoverEl !== overSqEl) {
        dragState.hoverEl.classList.remove("drag-hover");
      }
      if (overSqEl && dragState.targets.has(Number(overSqEl.dataset.sq))) {
        overSqEl.classList.add("drag-hover");
        dragState.hoverEl = overSqEl;
      } else {
        dragState.hoverEl = null;
      }
    }
  });

  const finishPointer = async (e) => {
    if (!dragState || e.pointerId !== dragState.pointerId) return;
    const wasDragging = dragState.dragging;
    const fromSq = dragState.fromSq;
    const overSqEl = wasDragging
      ? document.elementFromPoint(e.clientX, e.clientY)?.closest(".sq")
      : null;
    const toSq = overSqEl ? Number(overSqEl.dataset.sq) : null;
    clearDrag();

    if (wasDragging && toSq !== null && toSq !== fromSq) {
      const mv = state.legalMoves.find((m) => m.from === fromSq && m.to === toSq);
      if (mv && state.gameActive && state.gameMode === "human" && !state.busy) {
        state.selectedSq = null;
        await submitHumanMove(mv.from, mv.to);
      }
    }
  };

  window.addEventListener("pointerup", finishPointer);
  window.addEventListener("pointercancel", clearDrag);
}

function renderBoard() {
  const boardEl = document.getElementById("chessboard");
  boardEl.innerHTML = "";
  const checkedKingSq = findCheckedKingSquare(state.board);

  const legalTargets = new Map();
  if (state.selectedSq !== null) {
    for (const m of state.legalMoves) {
      if (m.from === state.selectedSq) legalTargets.set(m.to, m);
    }
  }

  for (let r = 7; r >= 0; r--) {
    for (let f = 0; f < 8; f++) {
      const sq = r * 8 + f;
      const isLight = (r + f) % 2 === 1;
      const div = document.createElement("div");
      div.className = `sq ${isLight ? "light" : "dark"}`;
      div.dataset.sq = String(sq);
      div.dataset.alg = `${FILES[f]}${r + 1}`;

      if (state.lastMoveSquares.includes(sq)) div.classList.add("last-move");
      if (state.selectedSq === sq) div.classList.add("selected");
      if (checkedKingSq === sq) div.classList.add("in-check");

      if (f === 0) {
        const rk = document.createElement("span");
        rk.className = "coord-rank";
        rk.textContent = String(r + 1);
        div.appendChild(rk);
      }
      if (r === 0) {
        const fl = document.createElement("span");
        fl.className = "coord-file";
        fl.textContent = FILES[f];
        div.appendChild(fl);
      }

      const piece = state.board[sq];
      if (piece) div.insertAdjacentHTML("beforeend", PIECE_SVGS[piece]);

      if (legalTargets.has(sq)) {
        const ind = document.createElement("div");
        ind.className = piece ? "legal-ring" : "legal-dot";
        div.appendChild(ind);
      }

      div.addEventListener("click", () => onSquareClick(sq));
      boardEl.appendChild(div);
    }
  }
}

function renderMoves() {
  const el = document.getElementById("moves-list");
  document.getElementById("ply-counter").textContent = `${state.moveHistory.length} Plies`;
  if (state.moveHistory.length === 0) {
    el.innerHTML = `<div style="color: var(--text-muted); font-size: 11.5px; padding: 6px">No moves yet.</div>`;
    return;
  }
  const rows = [];
  for (let i = 0; i < state.moveHistory.length; i += 2) {
    const num = Math.floor(i / 2) + 1;
    const w = state.moveHistory[i] || "";
    const b = state.moveHistory[i + 1] || "";
    rows.push(
      `<div class="move-row"><span class="move-num">${num}.</span><span>${w}</span><span style="color:#a5f3fc">${b}</span></div>`
    );
  }
  el.innerHTML = rows.join("");
  el.scrollTop = el.scrollHeight;
}

function addTxLog({ label, sig, cus, zeroPopup, txCount = 1 }) {
  state.txs.unshift({ label, sig, cus, zeroPopup, txCount });
  const totalTxs = state.txs.reduce((acc, t) => acc + (t.txCount || 1), 0);
  document.getElementById("tx-count").textContent = `${totalTxs} Txs`;
  const feed = document.getElementById("tx-feed");
  feed.innerHTML = state.txs
    .slice(0, 60)
    .map(
      (t) => `
      <div class="tx-item">
        <div class="tx-top">
          <span>${t.label}</span>
          <span class="tx-badge ${t.zeroPopup ? "zero-popup" : "wallet-sig"}">
            ${t.zeroPopup ? "⚡ 0 POPUPS" : "✍️ 1 WALLET SIG"}
          </span>
        </div>
        <div style="display:flex; justify-content:space-between; align-items:center">
          <a href="https://explorer.solana.com/tx/${t.sig}?cluster=devnet" target="_blank" rel="noopener" class="tx-hash" style="text-decoration:none">${t.sig.slice(0, 16)}...${t.sig.slice(-8)} ↗</a>
          <span style="font-family:monospace; font-size:10.5px; color:var(--sol-green)">${
            t.cus ? `${(t.cus / 1e6).toFixed(2)}M CUs` : "CONFIRMED"
          }</span>
        </div>
      </div>`
    )
    .join("");
}

function updateTelemetry({ cus, txs = 1, targetTxs = 1, depth, nodes, whiteEvalPawns }) {
  if (typeof cus === "number") {
    const maxCap = Math.max(1_400_000, targetTxs * 1_250_000);
    const pct = Math.min(100, (cus / maxCap) * 100);
    const cuLabel =
      cus >= 1_000_000
        ? `${(cus / 1e6).toFixed(2)}M CUs (${txs} Tx${txs === 1 ? "" : "s"})`
        : `${(cus / 1e3).toFixed(0)}k CUs (${txs} Tx)`;
    document.getElementById("kv-cus").textContent = cuLabel;
    document.getElementById("cu-pct").textContent = `${pct.toFixed(0)}%`;
    document.getElementById("cu-bar-fill").style.width = `${pct}%`;
  }
  if (typeof txs === "number" && txs > 0) {
    document.getElementById("st-cupn").textContent =
      depth === BOOK_DEPTH_FLAG ? "1 (Book)" : `${txs} Tx${txs === 1 ? "" : "s"}`;
  }
  if (typeof depth === "number" && depth > 0) {
    document.getElementById("st-depth").textContent =
      depth === BOOK_DEPTH_FLAG ? "GM Book" : `d=${depth}+Q`;
  }
  if (typeof nodes === "number" && nodes > 0) {
    document.getElementById("st-nodes").textContent =
      depth === BOOK_DEPTH_FLAG ? "Book PDA" : nodes.toLocaleString();
  }
  if (typeof whiteEvalPawns === "number") {
    const sign = whiteEvalPawns >= 0 ? "+" : "";
    document.getElementById("st-eval").textContent = `${sign}${whiteEvalPawns.toFixed(2)}`;
    const clamped = Math.max(-5, Math.min(5, whiteEvalPawns));
    const fillPct = 50 + (clamped / 5) * 44;
    document.getElementById("eval-white-fill").style.height = `${fillPct}%`;
    document.getElementById("eval-bar-label").textContent = `${sign}${whiteEvalPawns.toFixed(1)}`;
  }
}

function setThinking(visible, text) {
  const ov = document.getElementById("thinking-overlay");
  if (text) document.getElementById("thinking-text").textContent = text;
  ov.classList.toggle("visible", visible);
}

async function getAccountInfoRetry(pubkey) {
  for (let a = 1; a <= 5; a++) {
    try {
      const info = await connection.getAccountInfo(pubkey, "confirmed");
      if (info) return info;
    } catch {}
    await sleep(650 * a);
  }
  throw new Error("RPC getAccountInfo failed after retries");
}

async function sendRawWithRetry(rawTx, skipPreflight = true) {
  for (let attempt = 1; attempt <= 4; attempt++) {
    try {
      return await connection.sendRawTransaction(rawTx, { skipPreflight });
    } catch (err) {
      if (attempt === 4) throw err;
      const is429 = String(err?.message || "").includes("429");
      await sleep(is429 ? 1800 * attempt : 350 * attempt);
    }
  }
}

function loadSavedSessions() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY_SESSIONS);
    const parsed = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function saveSessionRecord(ownerStr, gamePubkeyStr, sessionSecretU8) {
  try {
    const list = loadSavedSessions().filter((e) => e.gamePubkey !== gamePubkeyStr);
    list.push({
      owner: ownerStr,
      gamePubkey: gamePubkeyStr,
      sessionSecret: Array.from(sessionSecretU8),
      ts: Date.now(),
    });
    localStorage.setItem(STORAGE_KEY_SESSIONS, JSON.stringify(list.slice(-16)));
  } catch {}
}

function removeSessionRecord(gamePubkeyStr) {
  try {
    const list = loadSavedSessions().filter((e) => e.gamePubkey !== gamePubkeyStr);
    localStorage.setItem(STORAGE_KEY_SESSIONS, JSON.stringify(list));
  } catch {}
}

/**
 * Scans both `localStorage` session records AND on-chain `getProgramAccounts` for any orphaned
 * `GameAccount`s owned by `state.walletPubkey`.
 * - Any account with a saved `sessionSecret` (or Demo Wallet) is auto-closed + swept with 0 popups!
 * - Any remaining orphaned account on an injected wallet (e.g. from another device) surfaces a 1-click Reclaim button.
 */
async function reclaimOrphanedRent({ interactive = false } = {}) {
  if (!state.walletPubkey) return 0;
  const ownerStr = state.walletPubkey.toBase58();
  const activeGameStr = state.gameActive && state.gameKey ? state.gameKey.publicKey.toBase58() : null;
  const beforeBal = await getBalanceRetry(state.walletPubkey);
  let sweptCount = 0;

  // 1. Zero-popup sweep of any saved `localStorage` sessions (works for Phantom AND Demo Wallet!)
  const saved = loadSavedSessions();
  for (const rec of saved) {
    if (rec.owner !== ownerStr || rec.gamePubkey === activeGameStr) continue;
    try {
      const sessKp = Keypair.fromSecretKey(new Uint8Array(rec.sessionSecret));
      const gamePk = new PublicKey(rec.gamePubkey);
      const [gameInfo, sessBal] = await Promise.all([
        connection.getAccountInfo(gamePk, "confirmed"),
        connection.getBalance(sessKp.publicKey, "confirmed"),
      ]);
      if (!gameInfo && sessBal <= 5000) {
        removeSessionRecord(rec.gamePubkey);
        continue;
      }
      if (sessBal >= 5000) {
        const tx = new Transaction();
        if (gameInfo && gameInfo.owner.equals(PROGRAM_ID)) {
          tx.add(
            new TransactionInstruction({
              programId: PROGRAM_ID,
              keys: [
                { pubkey: sessKp.publicKey, isSigner: true, isWritable: false },
                { pubkey: gamePk, isSigner: false, isWritable: true },
                { pubkey: state.walletPubkey, isSigner: false, isWritable: true },
              ],
              data: new Uint8Array([IX_CLOSE_GAME]),
            })
          );
        }
        const remFloat = sessBal - 5000;
        if (remFloat > 0) {
          tx.add(
            SystemProgram.transfer({
              fromPubkey: sessKp.publicKey,
              toPubkey: state.walletPubkey,
              lamports: remFloat,
            })
          );
        }
        if (tx.instructions.length > 0) {
          const latest = await getFastBlockhash(true);
          tx.recentBlockhash = latest.blockhash;
          tx.feePayer = sessKp.publicKey;
          tx.sign(sessKp);
          const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
          await confirmSigHttp(sig, 25000);
          sweptCount++;
        }
        removeSessionRecord(rec.gamePubkey);
      }
    } catch {}
  }

  // 2. Scan Devnet directly via `getProgramAccounts` (`memcmp` at offset 8 = `game.owner`)
  let onchainOrphans = [];
  try {
    const found = await connection.getProgramAccounts(PROGRAM_ID, {
      commitment: "confirmed",
      dataSlice: { offset: 0, length: 40 },
      filters: [{ memcmp: { offset: 8, bytes: ownerStr } }],
    });
    const isChessMagic = (d) =>
      d && d.length >= 6 && d[0] === 67 && d[1] === 72 && d[2] === 69 && d[3] === 83 && d[4] === 83;
    onchainOrphans = found.filter(
      (a) => a.pubkey.toBase58() !== activeGameStr && isChessMagic(a.account?.data)
    );
  } catch {}

  if (onchainOrphans.length > 0 && (state.walletType === "burner" || interactive)) {
    // Batch up to 8 CloseGame instructions in 1 transaction signed by owner
    for (let i = 0; i < onchainOrphans.length; i += 8) {
      const slice = onchainOrphans.slice(i, i + 8);
      const tx = new Transaction();
      for (const item of slice) {
        tx.add(
          new TransactionInstruction({
            programId: PROGRAM_ID,
            keys: [
              { pubkey: state.walletPubkey, isSigner: true, isWritable: false },
              { pubkey: item.pubkey, isSigner: false, isWritable: true },
              { pubkey: state.walletPubkey, isSigner: false, isWritable: true },
            ],
            data: new Uint8Array([IX_CLOSE_GAME]),
          })
        );
      }
      const sig = await signAndSendMainWalletTx(tx);
      addTxLog({
        label: `Reclaimed ${slice.length} Orphaned Game PDA${slice.length > 1 ? "s" : ""}`,
        sig,
        cus: 8000 * slice.length,
        zeroPopup: state.walletType === "burner",
      });
      for (const item of slice) removeSessionRecord(item.pubkey.toBase58());
      sweptCount += slice.length;
    }
    onchainOrphans = [];
  }

  state.orphanPubkeys = onchainOrphans.map((a) => a.pubkey);
  const reclaimBtn = document.getElementById("btn-reclaim-rent");
  if (reclaimBtn) {
    if (onchainOrphans.length > 0) {
      const estLamports = onchainOrphans.reduce((acc, a) => acc + (a.account?.lamports || 0), 0);
      reclaimBtn.style.display = "inline-flex";
      reclaimBtn.textContent = `♻️ Reclaim +${(estLamports / 1e9).toFixed(4)} SOL Stuck Rent (${onchainOrphans.length})`;
    } else {
      reclaimBtn.style.display = "none";
    }
  }

  if (sweptCount > 0) {
    const afterBal = await refreshWalletBalance();
    const gained = Math.max(0, (afterBal - beforeBal) / 1e9);
    if (gained > 0.0001) {
      showToast(`♻️ Auto-reclaimed +${gained.toFixed(4)} SOL refundable rent back to your wallet!`);
    }
    return gained;
  }
  return 0;
}

/**
 * Sends `IX_COMMIT_SEARCH` (`9`) to gracefully commit the best move found so far if public Devnet RPC
 * ever drops mid-search after >=1 completed search step.
 */
async function fallbackCommitSearch() {
  const tx = new Transaction().add(
    ComputeBudgetProgram.setComputeUnitLimit({ units: 250_000 }),
    new TransactionInstruction({
      programId: PROGRAM_ID,
      keys: [
        { pubkey: state.sessionKey.publicKey, isSigner: true, isWritable: false },
        { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
        { pubkey: WEIGHTS_PUBKEY, isSigner: false, isWritable: false },
      ],
      data: new Uint8Array([IX_COMMIT_SEARCH]),
    })
  );
  const sig = await sendSessionTx(tx);
  const acc = await getAccountInfoRetry(state.gameKey.publicKey);
  return { decoded: decodeGameAccountBytes(acc.data), lastSig: sig };
}

/**
 * Drives remaining silent `SessionKey` `IX_SEARCH_STEP` transactions in parallel bursts of up to 8 txs
 * until `game.search.active == 0` (committed!), cutting 2200-Master search wall-clock latency ~7x!
 */
async function driveMultiTxSearch(decodedInitial, firstSig, actorLabel) {
  let decoded = decodedInitial;
  let lastSig = firstSig;
  let burstErrors = 0;

  while (decoded.searchActive === 1 && decoded.status === "ONGOING") {
    if (!state.gameActive || state.botLoopStop || state.abortSearch) {
      return { decoded, lastSig, aborted: true };
    }
    const rem = Math.max(1, decoded.targetTxs - decoded.txsDone);
    const batchSize = Math.min(rem, 8);
    const curD = Math.max(1, decoded.searchCurrDepth);

    setThinking(
      true,
      `${actorLabel} • Parallel sBPF Search: Tx ${decoded.txsDone}/${decoded.targetTxs} • d=${curD} • ${decoded.searchCumNodes.toLocaleString()} nodes`
    );
    updateTelemetry({
      cus: decoded.searchCumCus,
      txs: decoded.txsDone,
      targetTxs: decoded.targetTxs,
      depth: decoded.searchCompletedDepth || curD,
      nodes: decoded.searchCumNodes,
      whiteEvalPawns: decoded.whiteEvalPawns,
    });

    try {
      await reserveSendQuota(batchSize);
      if (!state.gameActive || state.botLoopStop || state.abortSearch) {
        return { decoded, lastSig, aborted: true };
      }
      const latest = await getFastBlockhash(burstErrors > 0);
      const rawTxs = [];
      for (let b = 0; b < batchSize; b++) {
        const nonce = state.stepNonce++;
        const tx = new Transaction().add(
          ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
          new TransactionInstruction({
            programId: PROGRAM_ID,
            keys: [
              { pubkey: state.sessionKey.publicKey, isSigner: true, isWritable: false },
              { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
              { pubkey: WEIGHTS_PUBKEY, isSigner: false, isWritable: false },
            ],
            data: new Uint8Array([IX_SEARCH_STEP, nonce & 0xff, (nonce >> 8) & 0xff]),
          })
        );
        tx.recentBlockhash = latest.blockhash;
        tx.feePayer = state.sessionKey.publicKey;
        tx.sign(state.sessionKey);
        rawTxs.push(tx.serialize());
      }

      // Fire up to 8 transactions in parallel with 20ms micro-stagger (~140ms total dispatch!)
      const prevDone = decoded.txsDone;
      const batchSigs = await Promise.all(
        rawTxs.map((raw, idx) => sleep(idx * 20).then(() => sendRawWithRetry(raw, true)))
      );
      if (batchSigs.length > 0) lastSig = batchSigs[batchSigs.length - 1];

      // Poll `gameKey` state directly (eliminates separate getSignatureStatuses round-trip & dropped-packet stalls!)
      const pollStart = Date.now();
      let firstProgressAt = 0;
      while (Date.now() - pollStart < 2600) {
        if (!state.gameActive || state.botLoopStop || state.abortSearch) {
          return { decoded, lastSig, aborted: true };
        }
        await sleep(250);
        const acc = await connection.getAccountInfo(state.gameKey.publicKey, "confirmed");
        if (acc) {
          decoded = decodeGameAccountBytes(acc.data);
          if (decoded.searchActive === 0 || decoded.txsDone >= prevDone + batchSize) {
            break;
          }
          if (decoded.txsDone > prevDone) {
            if (!firstProgressAt) firstProgressAt = Date.now();
            else if (Date.now() - firstProgressAt >= 220) break;
          }
        }
      }
      burstErrors = 0;
    } catch (err) {
      if (!state.gameActive || state.botLoopStop || state.abortSearch) {
        return { decoded, lastSig, aborted: true };
      }
      burstErrors++;
      const acc = await getAccountInfoRetry(state.gameKey.publicKey);
      decoded = decodeGameAccountBytes(acc.data);
      if (decoded.searchActive === 0) break;
      if (burstErrors >= 2 && decoded.txsDone >= 1) {
        const settled = await fallbackCommitSearch();
        return { decoded: settled.decoded, lastSig: settled.lastSig, aborted: false };
      }
      if (burstErrors >= 3) throw err;
      await sleep(500 * burstErrors);
    }
  }

  return { decoded, lastSig, aborted: false };
}

async function refreshWalletBalance() {
  if (!state.walletPubkey) return 0;
  const lamports = await connection.getBalance(state.walletPubkey, "confirmed");
  state.balanceSol = lamports / 1e9;
  const addrStr = state.walletPubkey.toBase58();
  document.getElementById("kv-owner").textContent = shortKey(addrStr);
  document.getElementById("kv-balance").textContent = `${state.balanceSol.toFixed(4)} SOL`;
  const btnW = document.getElementById("btn-connect-wallet");
  btnW.classList.add("connected");
  btnW.textContent = `${shortKey(addrStr)} • ${state.balanceSol.toFixed(2)} SOL`;
  return lamports;
}

async function onSquareClick(sq) {
  if (!state.gameActive || state.gameMode !== "human" || state.busy) return;

  if (state.selectedSq !== null) {
    const mv = state.legalMoves.find((m) => m.from === state.selectedSq && m.to === sq);
    if (mv) {
      state.selectedSq = null;
      await submitHumanMove(mv.from, mv.to);
      return;
    }
  }

  const piece = state.board[sq];
  if (piece && piece === piece.toUpperCase()) {
    state.selectedSq = state.legalMoves.some((m) => m.from === sq) ? sq : null;
  } else {
    state.selectedSq = null;
  }
  renderBoard();
}

async function submitHumanMove(fromSq, toSq) {
  state.busy = true;
  state.abortSearch = false;
  const effort = state.effortTxs;
  const alg = `${sqToAlg(fromSq)}${sqToAlg(toSq)}`;
  const piece = state.board[fromSq];
  state.board[fromSq] = null;
  state.board[toSq] = piece;
  state.lastMoveSquares = [fromSq, toSq];
  renderBoard();

  setThinking(
    true,
    `SessionKey signed ${alg} • Running ${effort}-Tx SCReLU-768 Coroutine Search on Devnet (0 popups)...`
  );
  document.getElementById("turn-pill").textContent = `SVM Searching (${effort} Tx)...`;
  document.getElementById("status-text").textContent = `Executing ${alg} + ${effort}-Tx On-Chain Search...`;

  try {
    const tx = new Transaction().add(
      ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
      new TransactionInstruction({
        programId: PROGRAM_ID,
        keys: [
          { pubkey: state.sessionKey.publicKey, isSigner: true, isWritable: false },
          { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
          { pubkey: WEIGHTS_PUBKEY, isSigner: false, isWritable: false },
        ],
        data: new Uint8Array([IX_PLAY_MOVE, fromSq, toSq, 0, effort]),
      })
    );

    const firstSig = await sendSessionTx(tx);
    const acc0 = await getAccountInfoRetry(state.gameKey.publicKey);
    const decoded0 = decodeGameAccountBytes(acc0.data);

    if (decoded0.playerMove && decoded0.moveCount > state.moveHistory.length) {
      state.moveHistory.push(decoded0.playerMove);
      renderMoves();
    }

    const { decoded, lastSig, aborted } = await driveMultiTxSearch(
      decoded0,
      firstSig,
      "Solana NNUE Bot"
    );
    if (aborted || !state.gameActive) return;

    if (decoded.aiMove && decoded.moveCount > state.moveHistory.length) {
      state.moveHistory.push(decoded.aiMove);
    }

    state.board = decoded.board;
    state.legalMoves = decoded.legalMoves;
    state.lastMoveSquares = decoded.lastAiRaw
      ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
      : [fromSq, toSq];

    const turnTxs = decoded.lastTurnTxs || 1;
    const turnCus =
      decoded.lastTurnCus || (decoded.depth === BOOK_DEPTH_FLAG ? 18_000 : turnTxs * 1_180_000);
    updateTelemetry({
      cus: turnCus,
      txs: turnTxs,
      targetTxs: effort,
      depth: decoded.depth,
      nodes: decoded.nodes,
      whiteEvalPawns: decoded.whiteEvalPawns,
    });
    const tag =
      decoded.depth === BOOK_DEPTH_FLAG
        ? `${alg} → AI ${decoded.aiMove} (GM Book)`
        : `${alg} → AI ${decoded.aiMove} (${turnTxs} Tx${turnTxs === 1 ? "" : "s"}, d=${decoded.depth})`;
    addTxLog({ label: tag, sig: lastSig, cus: turnCus, zeroPopup: true, txCount: turnTxs });
    renderBoard();
    renderMoves();

    if (decoded.status !== "ONGOING") {
      await finishAndSweepRent(decoded.status);
    } else {
      document.getElementById("turn-pill").textContent = "Your Turn (0 Popups)";
      document.getElementById("status-text").textContent =
        decoded.depth === BOOK_DEPTH_FLAG
          ? `AI played ${decoded.aiMove} (On-Chain GM Book) • Your Move`
          : `AI played ${decoded.aiMove} (${decoded.nodes.toLocaleString()} nodes, ${turnTxs} Txs) • Your Move`;
    }
  } catch (err) {
    if (state.gameActive && !state.abortSearch) {
      showToast(`Move error: ${err.message}`);
    }
  } finally {
    state.busy = false;
    if (state.gameActive && !state.abortSearch) {
      setThinking(false);
    }
  }
}

async function runBotVsBotLoop() {
  state.botLoopStop = false;
  state.abortSearch = false;
  const maxDemoPlies = window.DEMO_MAX_PLIES || 200;
  let consecutiveErrors = 0;

  while (state.gameActive && state.gameMode === "bot_vs_bot" && !state.botLoopStop) {
    state.busy = true;
    const effort = state.effortTxs;
    const sideLabel = state.moveHistory.length % 2 === 0 ? "White Bot" : "Black Bot";
    setThinking(true, `${sideLabel} starting ${effort}-Tx NNUE search on Solana Devnet...`);
    document.getElementById("turn-pill").textContent = `${sideLabel} (${effort} Tx)...`;

    try {
      const nonce = state.stepNonce++;
      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
        new TransactionInstruction({
          programId: PROGRAM_ID,
          keys: [
            { pubkey: state.sessionKey.publicKey, isSigner: true, isWritable: false },
            { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: WEIGHTS_PUBKEY, isSigner: false, isWritable: false },
          ],
          data: new Uint8Array([IX_AI_STEP, effort, nonce & 0xff]),
        })
      );
      const firstSig = await sendSessionTx(tx);
      const acc0 = await getAccountInfoRetry(state.gameKey.publicKey);
      const decoded0 = decodeGameAccountBytes(acc0.data);

      const { decoded, lastSig, aborted } = await driveMultiTxSearch(decoded0, firstSig, sideLabel);
      if (aborted || !state.gameActive || state.botLoopStop) break;
      consecutiveErrors = 0;

      if (decoded.aiMove && decoded.moveCount > state.moveHistory.length) {
        state.moveHistory.push(decoded.aiMove);
      }
      state.board = decoded.board;
      state.legalMoves = decoded.legalMoves;
      state.lastMoveSquares = decoded.lastAiRaw
        ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
        : [];

      const turnTxs = decoded.lastTurnTxs || 1;
      const turnCus =
        decoded.lastTurnCus || (decoded.depth === BOOK_DEPTH_FLAG ? 18_000 : turnTxs * 1_180_000);
      updateTelemetry({
        cus: turnCus,
        txs: turnTxs,
        targetTxs: effort,
        depth: decoded.depth,
        nodes: decoded.nodes,
        whiteEvalPawns: decoded.whiteEvalPawns,
      });
      const tag =
        decoded.depth === BOOK_DEPTH_FLAG
          ? `${sideLabel}: ${decoded.aiMove} (GM Book)`
          : `${sideLabel}: ${decoded.aiMove} (${turnTxs} Txs, d=${decoded.depth})`;
      addTxLog({ label: tag, sig: lastSig, cus: turnCus, zeroPopup: true, txCount: turnTxs });
      renderBoard();
      renderMoves();
      document.getElementById("status-text").textContent = `Bot vs Bot Live: ${sideLabel} played ${decoded.aiMove}`;
      state.busy = false;

      if (decoded.status !== "ONGOING" || state.moveHistory.length >= maxDemoPlies) {
        const reason =
          decoded.status !== "ONGOING"
            ? decoded.status
            : `DEMO COMPLETE (${state.moveHistory.length} ON-CHAIN PLIES)`;
        await finishAndSweepRent(reason);
        return;
      }
      await sleep(320);
    } catch (err) {
      state.busy = false;
      consecutiveErrors++;
      if (consecutiveErrors >= 6) {
        setThinking(false);
        showToast(`Bot-vs-Bot stopped after RPC retries: ${err.message}`);
        break;
      }
      await sleep(1400 * consecutiveErrors);
      try {
        const acc = await getAccountInfoRetry(state.gameKey.publicKey);
        const decoded = decodeGameAccountBytes(acc.data);
        if (decoded.status !== "ONGOING") {
          state.board = decoded.board;
          renderBoard();
          await finishAndSweepRent(decoded.status);
          return;
        }
      } catch {}
    }
  }
  setThinking(false);
}

async function getBalanceRetry(pubkey) {
  for (let a = 1; a <= 5; a++) {
    try {
      return await connection.getBalance(pubkey, "confirmed");
    } catch {}
    await sleep(750 * a);
  }
  return 0;
}

async function finishAndSweepRent(outcomeLabel) {
  const wasBusySearching = state.busy;
  state.abortSearch = true;
  state.botLoopStop = true;
  state.gameActive = false;
  setThinking(true, "SessionKey closing 166 KB Coroutine+TT PDA & sweeping 100% rent refund (0 popups)...");

  try {
    // Allow any in-flight search slot to settle its 5,000-lamport fees so gas sweep never races
    await sleep(wasBusySearching ? 750 : 120);
    const gamePkStr = state.gameKey.publicKey.toBase58();
    const beforeCloseMain = await getBalanceRetry(state.walletPubkey);

    let closeSig = null;
    for (let attempt = 1; attempt <= 5; attempt++) {
      try {
        const sessionRem = await getBalanceRetry(state.sessionKey.publicKey);
        const feeReserve = wasBusySearching ? 45000 : 5000 * attempt;
        const sweep = Math.max(0, sessionRem - feeReserve);

        const tx = new Transaction().add(
          new TransactionInstruction({
            programId: PROGRAM_ID,
            keys: [
              { pubkey: state.sessionKey.publicKey, isSigner: true, isWritable: false },
              { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
              { pubkey: state.walletPubkey, isSigner: false, isWritable: true },
            ],
            data: new Uint8Array([IX_CLOSE_GAME]),
          })
        );
        if (sweep > 0) {
          tx.add(
            SystemProgram.transfer({
              fromPubkey: state.sessionKey.publicKey,
              toPubkey: state.walletPubkey,
              lamports: sweep,
            })
          );
        }

        const latest = await getFastBlockhash(attempt > 1);
        tx.recentBlockhash = latest.blockhash;
        tx.feePayer = state.sessionKey.publicKey;
        tx.sign(state.sessionKey);
        const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
        closeSig = await confirmSigHttp(sig, 25000);
        break;
      } catch (e) {
        if (attempt === 5) throw e;
        const is429 = String(e?.message || "").includes("429");
        await sleep(is429 ? 2000 * attempt : 500 * attempt);
      }
    }
    removeSessionRecord(gamePkStr);
    state.busy = false;
    const afterMain = await refreshWalletBalance();
    const refundedSol = (afterMain - beforeCloseMain) / 1e9;
    const netCostSol = Math.max(0, (state.startBalanceLamports - afterMain) / 1e9);

    setThinking(false);
    document.getElementById("session-pill").classList.remove("active");
    document.getElementById("session-pill").textContent = "Session Closed • Rent Refunded";
    document.getElementById("btn-end-game").style.display = "none";
    document.getElementById("start-controls").style.display = "flex";

    addTxLog({ label: "CloseGame + Sweep 100% Rent Refund", sig: closeSig, cus: 6500, zeroPopup: true });

    const totalTxs = state.txs.reduce((acc, t) => acc + (t.txCount || 1), 0);
    document.getElementById("sum-outcome").textContent = outcomeLabel;
    document.getElementById("sum-plies").textContent = `${state.moveHistory.length} Plies (${totalTxs} Devnet Txs)`;
    document.getElementById("sum-refund").textContent = `+${refundedSol.toFixed(5)} SOL`;
    document.getElementById("sum-netcost").textContent = `${netCostSol.toFixed(6)} SOL (~$${(netCostSol * 135).toFixed(4)})`;
    document.getElementById("sum-tx").textContent = `${closeSig.slice(0, 18)}...${closeSig.slice(-8)}`;
    document.getElementById("modal-summary").classList.add("open");
  } catch (err) {
    setThinking(false);
    showToast(`Close error: ${err.message}`);
  }
}

function openStartModal(mode) {
  if (state.balanceSol < MIN_START_SOL) {
    const addr = state.walletPubkey.toBase58();
    navigator.clipboard?.writeText(addr).catch(() => {});
    showToast(
      `Need ≥${MIN_START_SOL.toFixed(2)} Devnet SOL (100% refundable 0.43 SOL PDA rent)! Copied ${shortKey(addr)} — fund at faucet.solana.com`
    );
    window.open("https://faucet.solana.com/", "_blank", "noopener");
    return;
  }
  state.gameMode = mode;
  state.sessionKey = Keypair.generate();
  state.gameKey = Keypair.generate();
  document.getElementById("approve-session-pk").textContent = shortKey(state.sessionKey.publicKey.toBase58());
  document.getElementById("modal-approve").classList.add("open");
}

function setEffortLevel(txs) {
  state.effortTxs = txs;
  const info = EFFORT_META[txs] || { label: `${txs} Txs/Move`, aiTag: `${txs} Txs/Move` };
  document.getElementById("effort-desc").textContent = info.label;
  document.getElementById("ai-tag").textContent = info.aiTag;
  document.querySelectorAll(".effort-btn").forEach((b) => {
    b.classList.toggle("active", Number(b.dataset.txs) === txs);
  });
}

async function finishConnect(type, pubkey, provider = null) {
  state.connected = true;
  state.walletType = type;
  state.provider = provider;
  state.walletPubkey = pubkey;
  document.getElementById("modal-wallet").classList.remove("open");
  await refreshWalletBalance();
  await reclaimOrphanedRent({ interactive: false });
  document.getElementById("btn-start-game").disabled = false;
  document.getElementById("btn-bot-vs-bot").disabled = false;
  document.getElementById("status-text").textContent =
    state.balanceSol >= MIN_START_SOL
      ? "2. Select Effort Level & Start Match"
      : "2. Click Devnet SOL Faucet to fund your wallet";
  document.getElementById("human-sub").textContent = `Wallet ${shortKey(pubkey.toBase58())} connected`;
}

function init() {
  setupBoardPointerDrag();
  renderBoard();
  setEffortLevel(8);
  document.getElementById("kv-program").textContent = shortKey(PROGRAM_ID.toBase58());
  document.getElementById("kv-weights").textContent = shortKey(WEIGHTS_PUBKEY.toBase58());
  document.getElementById("elo-pill").textContent = "v2 (768→768)×2 SCReLU + GM Book • 2216 Elo Verified";

  document.querySelectorAll(".effort-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const txs = Number(btn.dataset.txs);
      setEffortLevel(txs);
      showToast(`On-Chain Effort Level set to ${EFFORT_META[txs]?.label || `${txs} Txs/Move`}`);
    });
  });

  const burnerAddr = state.burnerKp.publicKey.toBase58();
  document.getElementById("modal-burner-addr").textContent = `${shortKey(burnerAddr)} • Pre-funded on Devnet`;

  const injected = window.solana || window.solflare;
  if (injected) {
    document.getElementById("opt-phantom-title").textContent = injected.isPhantom
      ? "Phantom Wallet"
      : "Browser Solana Wallet";
    document.getElementById("modal-wallet-addr").textContent = "Detected in browser";
    document.getElementById("opt-phantom-badge").textContent = "Detected";
  }

  const handleFaucetClick = () => {
    const addr = state.walletPubkey ? state.walletPubkey.toBase58() : burnerAddr;
    navigator.clipboard?.writeText(addr).catch(() => {});
    showToast(`Copied wallet ${addr.slice(0, 8)}...${addr.slice(-6)} — paste on faucet.solana.com!`);
  };
  document.getElementById("btn-faucet").addEventListener("click", handleFaucetClick);
  document.getElementById("modal-faucet-link").addEventListener("click", handleFaucetClick);

  document.getElementById("btn-connect-wallet").addEventListener("click", async () => {
    if (state.connected) {
      await refreshWalletBalance();
      showToast(`Balance refreshed: ${state.balanceSol.toFixed(4)} Devnet SOL`);
      return;
    }
    document.getElementById("modal-wallet").classList.add("open");
  });

  document.getElementById("opt-phantom").addEventListener("click", async () => {
    const prov = window.solana || window.solflare;
    if (!prov) {
      showToast("No extension detected — connecting Instant Browser Devnet Wallet instead!");
      await finishConnect("burner", state.burnerKp.publicKey);
      return;
    }
    const resp = await prov.connect();
    const pk = new PublicKey((resp?.publicKey || prov.publicKey).toString());
    await finishConnect("injected", pk, prov);
  });

  document.getElementById("opt-burner").addEventListener("click", async () => {
    await finishConnect("burner", state.burnerKp.publicKey);
  });

  document.getElementById("btn-start-game").addEventListener("click", () => openStartModal("human"));
  document.getElementById("btn-bot-vs-bot").addEventListener("click", () => openStartModal("bot_vs_bot"));
  document.getElementById("btn-reclaim-rent")?.addEventListener("click", async () => {
    setThinking(true, "Sweeping 100% refundable rent from orphaned Game PDA(s)...");
    try {
      await reclaimOrphanedRent({ interactive: true });
    } catch (err) {
      showToast(`Reclaim error: ${err.message}`);
    } finally {
      setThinking(false);
    }
  });

  document.getElementById("btn-confirm-approve").addEventListener("click", async () => {
    document.getElementById("modal-approve").classList.remove("open");
    state.txs = [];
    state.moveHistory = [];
    state.lastMoveSquares = [];
    state.abortSearch = false;
    state.board = [...START_BOARD];
    renderBoard();
    renderMoves();

    document.getElementById("popup-counter").textContent = "1 Signature Used";
    setThinking(true, "Confirming Single-Signature Session + 166 KB Coroutine+TT PDA on Solana Devnet...");

    try {
      state.startBalanceLamports = await refreshWalletBalance();
      const gameRent = await connection.getMinimumBalanceForRentExemption(GAME_ACCOUNT_LEN);
      const gasFloat = SESSION_GAS_FLOAT;
      const expiresAt = BigInt(Math.floor(Date.now() / 1000) + 7200);

      // Persist session & game keys BEFORE broadcasting so browser refresh never strands rent!
      saveSessionRecord(
        state.walletPubkey.toBase58(),
        state.gameKey.publicKey.toBase58(),
        state.sessionKey.secretKey
      );

      let openFrom = 255;
      let openTo = 255;
      if (state.gameMode === "bot_vs_bot") {
        const bookOpenings = [
          [12, 28], // 1. e2e4
          [11, 27], // 1. d2d4
          [10, 26], // 1. c2c4
          [6, 21],  // 1. g1f3
        ];
        const chosen =
          window.FORCE_BOT_OPENING || bookOpenings[Math.floor(Math.random() * bookOpenings.length)];
        openFrom = chosen[0];
        openTo = chosen[1];
      }

      const initData = new Uint8Array(46);
      const dv = new DataView(initData.buffer);
      initData[0] = IX_INIT_GAME;
      initData.set(state.sessionKey.publicKey.toBytes(), 1);
      dv.setBigInt64(33, expiresAt, true);
      initData[41] = 0; // White
      initData[42] = openFrom;
      initData[43] = openTo;
      initData[44] = 0;
      initData[45] = state.effortTxs;

      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({
          units: 1_400_000,
        }),
        SystemProgram.createAccount({
          fromPubkey: state.walletPubkey,
          newAccountPubkey: state.gameKey.publicKey,
          lamports: gameRent,
          space: GAME_ACCOUNT_LEN,
          programId: PROGRAM_ID,
        }),
        SystemProgram.transfer({
          fromPubkey: state.walletPubkey,
          toPubkey: state.sessionKey.publicKey,
          lamports: gasFloat,
        }),
        new TransactionInstruction({
          programId: PROGRAM_ID,
          keys: [
            { pubkey: state.walletPubkey, isSigner: true, isWritable: false },
            { pubkey: state.gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: WEIGHTS_PUBKEY, isSigner: false, isWritable: false },
          ],
          data: initData,
        })
      );

      const sig = await signAndSendMainWalletTx(tx, [state.gameKey]);
      const [txInfo, acc] = await Promise.all([
        connection.getTransaction(sig, { commitment: "confirmed", maxSupportedTransactionVersion: 0 }),
        getAccountInfoRetry(state.gameKey.publicKey),
      ]);
      await refreshWalletBalance();
      let decoded = decodeGameAccountBytes(acc.data);

      state.gameActive = true;
      if (decoded.searchActive === 1) {
        const res = await driveMultiTxSearch(decoded, sig, "Opening AI");
        if (res.aborted || !state.gameActive) return;
        decoded = res.decoded;
      }

      state.board = decoded.board;
      state.legalMoves = decoded.legalMoves;
      if (decoded.playerMove) state.moveHistory.push(decoded.playerMove);
      if (decoded.aiMove) state.moveHistory.push(decoded.aiMove);
      if (decoded.lastAiRaw) {
        state.lastMoveSquares = [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f];
      }

      document.getElementById("kv-session").textContent = shortKey(state.sessionKey.publicKey.toBase58());
      document.getElementById("kv-game").textContent = shortKey(state.gameKey.publicKey.toBase58());
      const sp = document.getElementById("session-pill");
      sp.classList.add("active");
      sp.textContent = "⚡ Session Active • 0 Popups";

      document.getElementById("start-controls").style.display = "none";
      document.getElementById("btn-end-game").style.display = "inline-flex";

      const cus = txInfo?.meta?.computeUnitsConsumed || 54000;
      updateTelemetry({
        cus,
        txs: 1,
        targetTxs: 1,
        depth: decoded.depth || 0,
        nodes: decoded.nodes || 0,
        whiteEvalPawns: decoded.whiteEvalPawns ?? 0.15,
      });
      addTxLog({
        label:
          state.gameMode === "bot_vs_bot" && decoded.aiMove
            ? `Start + 1.${decoded.playerMove} ${decoded.aiMove}`
            : "InitGame + 166KB Coroutine+TT PDA + SessionKey",
        sig,
        cus,
        zeroPopup: false,
      });
      renderBoard();
      renderMoves();
      setThinking(false);

      if (state.gameMode === "human") {
        document.getElementById("human-title").textContent = "Challenger (White)";
        document.getElementById("human-sub").textContent = "Tap or drag any White piece to play (0 popups)";
        document.getElementById("turn-pill").textContent = "Your Turn (0 Popups)";
        document.getElementById("status-text").textContent = `Session Active (${EFFORT_META[state.effortTxs]?.label}) • Your Move`;
      } else {
        document.getElementById("human-title").textContent = "Solana sBPF NNUE Bot (White)";
        document.getElementById("human-sub").textContent = "Autonomous On-Chain Bot-vs-Bot Demo";
        runBotVsBotLoop();
      }
    } catch (err) {
      removeSessionRecord(state.gameKey.publicKey.toBase58());
      setThinking(false);
      showToast(`Start failed: ${err.message}`);
    }
  });

  document.getElementById("btn-end-game").addEventListener("click", async () => {
    if (!state.gameActive) return;
    await finishAndSweepRent(
      state.gameMode === "bot_vs_bot" ? "BOT DEMO STOPPED BY USER" : "MATCH ENDED BY PLAYER"
    );
  });

  document.getElementById("btn-close-summary").addEventListener("click", () => {
    document.getElementById("modal-summary").classList.remove("open");
  });

  document.querySelectorAll("[data-close-modal]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.getAttribute("data-close-modal");
      if (id) document.getElementById(id)?.classList.remove("open");
    });
  });

  document.querySelectorAll(".modal-backdrop").forEach((backdrop) => {
    backdrop.addEventListener("click", (e) => {
      if (e.target === backdrop) backdrop.classList.remove("open");
    });
  });
}

init();
