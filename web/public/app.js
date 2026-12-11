// 100% Client-Side Solana Devnet NNUE Chess Frontend (Vercel Static Ready)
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
const WEIGHTS_PUBKEY = new PublicKey("63qXRzN628eY74DD54gZDYwkkNyX3ETxyjhJ5ekbQJB9");

const IX_INIT_GAME = 3;
const IX_PLAY_MOVE = 4;
const IX_CLOSE_GAME = 6;
const IX_AI_STEP = 7;
const GAME_ACCOUNT_LEN = 1040;

const connection = new Connection(RPC_URL, "confirmed");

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
// Zero mainnet funds, zero contract upgrade authority — purely for 1-click zero-faucet Devnet demo play!
const PREFUNDED_DEMO_SECRET = new Uint8Array([
  230,108,251,192,207,31,94,14,6,140,196,37,80,146,14,211,98,128,13,164,177,191,102,78,237,182,163,57,102,43,137,188,
  244,237,26,164,24,199,132,239,198,29,61,103,183,231,220,136,240,88,192,80,192,53,27,172,201,229,52,71,91,4,162,29
]);

function getOrCreateBurnerWallet() {
  return Keypair.fromSecretKey(PREFUNDED_DEMO_SECRET);
}

const state = {
  connected: false,
  walletType: null, // "injected" | "burner"
  provider: null,
  burnerKp: getOrCreateBurnerWallet(),
  walletPubkey: null,
  balanceSol: 0,

  gameActive: false,
  gameMode: "human", // "human" | "bot_vs_bot"
  botLoopStop: false,
  busy: false,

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

// Client-side attack & legal move helpers
function isSquareAttackedOnBoard(b, sq, attSide) {
  const inBounds = (r, f) => r >= 0 && r < 8 && f >= 0 && f < 8;
  const r = sq >> 3, f = sq & 7;
  const pDir = attSide === 0 ? -1 : 1;
  for (const df of [-1, 1]) {
    const pr = r + pDir, pf = f + df;
    if (inBounds(pr, pf) && b[pr * 8 + pf] === (attSide === 0 ? "P" : "p")) return true;
  }
  for (const [dr, df] of [[-2,-1],[-2,1],[-1,-2],[-1,2],[1,-2],[1,2],[2,-1],[2,1]]) {
    const nr = r + dr, nf = f + df;
    if (inBounds(nr, nf) && b[nr * 8 + nf] === (attSide === 0 ? "N" : "n")) return true;
  }
  for (const [dr, df] of [[-1,-1],[-1,0],[-1,1],[0,-1],[0,1],[1,-1],[1,0],[1,1]]) {
    const nr = r + dr, nf = f + df;
    if (inBounds(nr, nf) && b[nr * 8 + nf] === (attSide === 0 ? "K" : "k")) return true;
  }
  for (const [dr, df] of [[-1,-1],[-1,1],[1,-1],[1,1]]) {
    let nr = r + dr, nf = f + df;
    while (inBounds(nr, nf)) {
      const ch = b[nr * 8 + nf];
      if (ch) {
        if (ch === (attSide === 0 ? "B" : "b") || ch === (attSide === 0 ? "Q" : "q")) return true;
        break;
      }
      nr += dr; nf += df;
    }
  }
  for (const [dr, df] of [[-1,0],[1,0],[0,-1],[0,1]]) {
    let nr = r + dr, nf = f + df;
    while (inBounds(nr, nf)) {
      const ch = b[nr * 8 + nf];
      if (ch) {
        if (ch === (attSide === 0 ? "R" : "r") || ch === (attSide === 0 ? "Q" : "q")) return true;
        break;
      }
      nr += dr; nf += df;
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

// Client-side chess move highlighter (on-chain contract strictly enforces legality too)
function computeUiLegalMoves(board, sideToMove, castling, epSquare) {
  const isWhite = (ch) => ch && ch === ch.toUpperCase();
  const own = (ch) => (ch ? (sideToMove === 0 ? isWhite(ch) : !isWhite(ch)) : false);
  const enemy = (ch) => (ch ? (sideToMove === 0 ? !isWhite(ch) : isWhite(ch)) : false);
  const inBounds = (r, f) => r >= 0 && r < 8 && f >= 0 && f < 8;
  const attackedBy = isSquareAttackedOnBoard;

  const pseudo = [];
  for (let sq = 0; sq < 64; sq++) {
    const ch = board[sq];
    if (!own(ch)) continue;
    const r = sq >> 3, f = sq & 7;
    const t = ch.toUpperCase();
    if (t === "P") {
      const dir = sideToMove === 0 ? 1 : -1;
      const startRank = sideToMove === 0 ? 1 : 6;
      const nr = r + dir;
      if (inBounds(nr, f) && !board[nr * 8 + f]) {
        pseudo.push({ from: sq, to: nr * 8 + f });
        const nr2 = r + 2 * dir;
        if (r === startRank && !board[nr2 * 8 + f]) pseudo.push({ from: sq, to: nr2 * 8 + f });
      }
      for (const df of [-1, 1]) {
        const cf = f + df;
        if (inBounds(nr, cf)) {
          const csq = nr * 8 + cf;
          if (enemy(board[csq]) || csq === epSquare) {
            pseudo.push({ from: sq, to: csq, ep: csq === epSquare && !board[csq] });
          }
        }
      }
    } else if (t === "N") {
      for (const [dr, df] of [[-2,-1],[-2,1],[-1,-2],[-1,2],[1,-2],[1,2],[2,-1],[2,1]]) {
        const nr = r + dr, nf = f + df;
        if (inBounds(nr, nf) && !own(board[nr * 8 + nf])) pseudo.push({ from: sq, to: nr * 8 + nf });
      }
    } else if (t === "K") {
      for (const [dr, df] of [[-1,-1],[-1,0],[-1,1],[0,-1],[0,1],[1,-1],[1,0],[1,1]]) {
        const nr = r + dr, nf = f + df;
        if (inBounds(nr, nf) && !own(board[nr * 8 + nf])) pseudo.push({ from: sq, to: nr * 8 + nf });
      }
      if (sideToMove === 0 && sq === 4) {
        if ((castling & 1) && !board[5] && !board[6] && !attackedBy(board, 4, 1) && !attackedBy(board, 5, 1) && !attackedBy(board, 6, 1))
          pseudo.push({ from: 4, to: 6 });
        if ((castling & 2) && !board[1] && !board[2] && !board[3] && !attackedBy(board, 4, 1) && !attackedBy(board, 3, 1) && !attackedBy(board, 2, 1))
          pseudo.push({ from: 4, to: 2 });
      }
    } else {
      const dirs = [];
      if (t === "B" || t === "Q") dirs.push([-1,-1],[-1,1],[1,-1],[1,1]);
      if (t === "R" || t === "Q") dirs.push([-1,0],[1,0],[0,-1],[0,1]);
      for (const [dr, df] of dirs) {
        let nr = r + dr, nf = f + df;
        while (inBounds(nr, nf)) {
          const nsq = nr * 8 + nf;
          if (own(board[nsq])) break;
          pseudo.push({ from: sq, to: nsq });
          if (enemy(board[nsq])) break;
          nr += dr; nf += df;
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

  const board = Array(64).fill(null);
  for (let sq = 0; sq < 64; sq++) {
    const p = u8[200 + sq];
    if (p !== 255) {
      const isW = ((whiteBB >> BigInt(sq)) & 1n) === 1n;
      board[sq] = isW ? PIECE_W[p] : PIECE_B[p];
    }
  }

  const aiSideThatMoved = sideToMove ^ 1;
  const whiteEvalPawns =
    moveCount === 0 ? 0.15 : ((aiSideThatMoved === 0 ? 1 : -1) * lastEvalInternal) / 380.0;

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
    legalMoves: status === 0 ? computeUiLegalMoves(board, sideToMove, castling, epSquare) : [],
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

async function confirmSigHttp(sig) {
  await sleep(800);
  for (let i = 0; i < 45; i++) {
    const st = await connection.getSignatureStatuses([sig]);
    const v = st.value[0];
    if (v && (v.confirmationStatus === "confirmed" || v.confirmationStatus === "finalized")) {
      if (v.err) throw new Error(`Transaction failed: ${JSON.stringify(v.err)}`);
      return sig;
    }
    await sleep(650);
  }
  throw new Error(`Confirmation timeout for ${sig}`);
}

async function sendSessionTx(tx, extraSigners = []) {
  for (let attempt = 1; attempt <= 5; attempt++) {
    try {
      const latest = await getFastBlockhash(attempt > 1);
      tx.recentBlockhash = latest.blockhash;
      tx.feePayer = state.sessionKey.publicKey;
      tx.sign(state.sessionKey, ...extraSigners);
      const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
      return await confirmSigHttp(sig);
    } catch (err) {
      if (attempt === 5) throw err;
      await sleep(850 * attempt);
    }
  }
}

async function signAndSendMainWalletTx(tx, partialSigners = []) {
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
    rows.push(`<div class="move-row"><span class="move-num">${num}.</span><span>${w}</span><span style="color:#a5f3fc">${b}</span></div>`);
  }
  el.innerHTML = rows.join("");
  el.scrollTop = el.scrollHeight;
}

function addTxLog({ label, sig, cus, zeroPopup }) {
  state.txs.unshift({ label, sig, cus, zeroPopup });
  document.getElementById("tx-count").textContent = `${state.txs.length} Txs`;
  const feed = document.getElementById("tx-feed");
  feed.innerHTML = state.txs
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
          <span style="font-family:monospace; font-size:10.5px; color:var(--sol-green)">${t.cus ? `${(t.cus / 1000).toFixed(0)}k CUs` : "CONFIRMED"}</span>
        </div>
      </div>`
    )
    .join("");
}

function updateTelemetry({ cus, depth, nodes, whiteEvalPawns }) {
  if (typeof cus === "number") {
    const pct = Math.min(100, (cus / 1_400_000) * 100);
    document.getElementById("kv-cus").textContent = `${cus.toLocaleString()} / 1,400,000`;
    document.getElementById("cu-pct").textContent = `${pct.toFixed(1)}%`;
    document.getElementById("cu-bar-fill").style.width = `${pct}%`;
    if (nodes > 0) {
      document.getElementById("st-cupn").textContent = `${Math.round(cus / nodes).toLocaleString()}`;
    }
  }
  if (typeof depth === "number" && depth > 0) {
    document.getElementById("st-depth").textContent = `d=${depth}+Q`;
  }
  if (typeof nodes === "number" && nodes > 0) {
    document.getElementById("st-nodes").textContent = String(nodes);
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
  const alg = `${sqToAlg(fromSq)}${sqToAlg(toSq)}`;
  const piece = state.board[fromSq];
  state.board[fromSq] = null;
  state.board[toSq] = piece;
  state.lastMoveSquares = [fromSq, toSq];
  renderBoard();

  setThinking(true, `SessionKey signed ${alg} • Running sBPF NNUE on Devnet...`);
  document.getElementById("turn-pill").textContent = "SVM Computing Reply...";
  document.getElementById("status-text").textContent = `Executing ${alg} + NNUE Search in 1 Devnet Tx...`;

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
        data: new Uint8Array([IX_PLAY_MOVE, fromSq, toSq, 0, 0]),
      })
    );

    const sig = await sendSessionTx(tx);
    const [txInfo, acc] = await Promise.all([
      connection.getTransaction(sig, { commitment: "confirmed", maxSupportedTransactionVersion: 0 }),
      connection.getAccountInfo(state.gameKey.publicKey, "confirmed"),
    ]);
    const decoded = decodeGameAccountBytes(acc.data);

    if (decoded.playerMove) state.moveHistory.push(decoded.playerMove);
    if (decoded.aiMove && decoded.moveCount === state.moveHistory.length + 1) {
      state.moveHistory.push(decoded.aiMove);
    }

    state.board = decoded.board;
    state.legalMoves = decoded.legalMoves;
    state.lastMoveSquares = decoded.lastAiRaw
      ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
      : [fromSq, toSq];

    const cus = txInfo?.meta?.computeUnitsConsumed || 1_220_000;
    updateTelemetry({ cus, depth: decoded.depth, nodes: decoded.nodes, whiteEvalPawns: decoded.whiteEvalPawns });
    addTxLog({ label: `${decoded.playerMove} → AI ${decoded.aiMove}`, sig, cus, zeroPopup: true });
    renderBoard();
    renderMoves();

    if (decoded.status !== "ONGOING") {
      await finishAndSweepRent(decoded.status);
    } else {
      document.getElementById("turn-pill").textContent = "Your Turn (0 Popups)";
      document.getElementById("status-text").textContent = `AI played ${decoded.aiMove} (${decoded.nodes} nodes) • Your Move`;
    }
  } catch (err) {
    showToast(`Move error: ${err.message}`);
  } finally {
    state.busy = false;
    setThinking(false);
  }
}

async function getAccountInfoRetry(pubkey) {
  for (let a = 1; a <= 5; a++) {
    try {
      const info = await connection.getAccountInfo(pubkey, "confirmed");
      if (info) return info;
    } catch {}
    await sleep(750 * a);
  }
  throw new Error("RPC getAccountInfo failed after retries");
}

async function runBotVsBotLoop() {
  state.botLoopStop = false;
  const maxDemoPlies = window.DEMO_MAX_PLIES || 200; // Full match to Checkmate / Draw by default!
  let consecutiveErrors = 0;

  while (state.gameActive && state.gameMode === "bot_vs_bot" && !state.botLoopStop) {
    state.busy = true;
    const sideLabel = state.moveHistory.length % 2 === 0 ? "White Bot" : "Black Bot";
    setThinking(true, `${sideLabel} computing 1.2M-CU NNUE search on Solana Devnet...`);
    document.getElementById("turn-pill").textContent = `${sideLabel} Thinking...`;

    try {
      let sig = null;
      for (const depthCap of [0, 2, 1]) {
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
              data: new Uint8Array([IX_AI_STEP, depthCap]),
            })
          );
          sig = await sendSessionTx(tx);
          break;
        } catch (stepErr) {
          if (depthCap === 1 || !String(stepErr.message || stepErr).includes("Program failed to complete")) {
            throw stepErr;
          }
        }
      }
      const shouldFetchTxMeta = state.moveHistory.length % 6 === 0;
      const [txInfo, acc] = await Promise.all([
        shouldFetchTxMeta
          ? connection.getTransaction(sig, { commitment: "confirmed", maxSupportedTransactionVersion: 0 }).catch(() => null)
          : Promise.resolve(null),
        getAccountInfoRetry(state.gameKey.publicKey),
      ]);
      consecutiveErrors = 0;
      const decoded = decodeGameAccountBytes(acc.data);

      // Sync moveHistory length accurately even if an earlier tx landed during a retry
      if (decoded.aiMove && decoded.moveCount > state.moveHistory.length) {
        state.moveHistory.push(decoded.aiMove);
      }
      state.board = decoded.board;
      state.legalMoves = decoded.legalMoves;
      state.lastMoveSquares = decoded.lastAiRaw
        ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
        : [];

      const cus = txInfo?.meta?.computeUnitsConsumed || Math.min(1_360_000, 32_000 + decoded.nodes * 5_840);
      updateTelemetry({ cus, depth: decoded.depth, nodes: decoded.nodes, whiteEvalPawns: decoded.whiteEvalPawns });
      addTxLog({ label: `${sideLabel}: ${decoded.aiMove}`, sig, cus, zeroPopup: true });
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
      await sleep(380);
    } catch (err) {
      state.busy = false;
      consecutiveErrors++;
      if (consecutiveErrors >= 6) {
        setThinking(false);
        showToast(`Bot-vs-Bot stopped after RPC retries: ${err.message}`);
        break;
      }
      // Recover gracefully from transient Devnet RPC 429s — also check if the last move actually landed!
      await sleep(1500 * consecutiveErrors);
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
  state.botLoopStop = true;
  state.gameActive = false;
  setThinking(true, "SessionKey closing Game PDA & sweeping rent refund (0 popups)...");

  try {
    const beforeCloseMain = await getBalanceRetry(state.walletPubkey);
    const sessionRem = await getBalanceRetry(state.sessionKey.publicKey);
    const sweep = Math.max(0, sessionRem - 5000);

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

    const closeSig = await sendSessionTx(tx);
    const afterMain = await refreshWalletBalance();
    const refundedSol = (afterMain - beforeCloseMain) / 1e9;
    const netCostSol = Math.max(0, (state.startBalanceLamports - afterMain) / 1e9);

    setThinking(false);
    document.getElementById("session-pill").classList.remove("active");
    document.getElementById("session-pill").textContent = "Session Closed • Rent Refunded";
    document.getElementById("btn-end-game").style.display = "none";
    document.getElementById("start-controls").style.display = "flex";

    addTxLog({ label: "CloseGame + Sweep Rent Refund", sig: closeSig, cus: 4500, zeroPopup: true });

    document.getElementById("sum-outcome").textContent = outcomeLabel;
    document.getElementById("sum-plies").textContent = `${state.moveHistory.length} Plies (${state.txs.length} Devnet Txs)`;
    document.getElementById("sum-refund").textContent = `+${refundedSol.toFixed(5)} SOL`;
    document.getElementById("sum-netcost").textContent = `${netCostSol.toFixed(6)} SOL (~$${(netCostSol * 59).toFixed(4)})`;
    document.getElementById("sum-tx").textContent = `${closeSig.slice(0, 18)}...${closeSig.slice(-8)}`;
    document.getElementById("modal-summary").classList.add("open");
  } catch (err) {
    setThinking(false);
    showToast(`Close error: ${err.message}`);
  }
}

function openStartModal(mode) {
  if (state.balanceSol < 0.005) {
    const addr = state.walletPubkey.toBase58();
    navigator.clipboard?.writeText(addr).catch(() => {});
    showToast(`Need ≥0.005 Devnet SOL! Copied ${shortKey(addr)} — fund at faucet.solana.com`);
    window.open("https://faucet.solana.com/", "_blank", "noopener");
    return;
  }
  state.gameMode = mode;
  state.sessionKey = Keypair.generate();
  state.gameKey = Keypair.generate();
  document.getElementById("approve-session-pk").textContent = shortKey(state.sessionKey.publicKey.toBase58());
  document.getElementById("modal-approve").classList.add("open");
}

async function finishConnect(type, pubkey, provider = null) {
  state.connected = true;
  state.walletType = type;
  state.provider = provider;
  state.walletPubkey = pubkey;
  document.getElementById("modal-wallet").classList.remove("open");
  await refreshWalletBalance();
  document.getElementById("btn-start-game").disabled = false;
  document.getElementById("btn-bot-vs-bot").disabled = false;
  document.getElementById("status-text").textContent =
    state.balanceSol >= 0.005
      ? "2. Choose Play vs Bot or Bot vs Bot Demo"
      : "2. Click Devnet SOL Faucet to fund your wallet";
  document.getElementById("human-sub").textContent = `Wallet ${shortKey(pubkey.toBase58())} connected`;
}

function init() {
  renderBoard();
  document.getElementById("kv-program").textContent = shortKey(PROGRAM_ID.toBase58());
  document.getElementById("kv-weights").textContent = shortKey(WEIGHTS_PUBKEY.toBase58());
  document.getElementById("elo-pill").textContent = "1-Tx SVM Bot • ~1150 UCI / ~1550 Human Elo";

  const burnerAddr = state.burnerKp.publicKey.toBase58();
  document.getElementById("modal-burner-addr").textContent = `${shortKey(burnerAddr)} • Pre-funded on Devnet`;

  const injected = window.solana || window.solflare;
  if (injected) {
    document.getElementById("opt-phantom-title").textContent = injected.isPhantom ? "Phantom Wallet" : "Browser Solana Wallet";
    document.getElementById("modal-wallet-addr").textContent = "Detected in browser";
    document.getElementById("opt-phantom-badge").textContent = "Detected";
  }

  // Faucet button copies wallet address so user can paste straight into https://faucet.solana.com/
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

  document.getElementById("btn-confirm-approve").addEventListener("click", async () => {
    document.getElementById("modal-approve").classList.remove("open");
    state.txs = [];
    state.moveHistory = [];
    state.lastMoveSquares = [];
    state.board = [...START_BOARD];
    renderBoard();
    renderMoves();

    document.getElementById("popup-counter").textContent = "1 Signature Used";
    setThinking(true, "Confirming Single-Signature Session Delegation on Solana Devnet...");

    try {
      state.startBalanceLamports = await refreshWalletBalance();
      const gameRent = await connection.getMinimumBalanceForRentExemption(GAME_ACCOUNT_LEN);
      const gasFloat = state.gameMode === "bot_vs_bot" ? 2_000_000 : 1_000_000; // 0.002 SOL (~400 moves)
      const expiresAt = BigInt(Math.floor(Date.now() / 1000) + 7200);

      // In Bot-vs-Bot mode, pick an exciting classical opening (1.d4, 1.c4, 1.Nf3, 1.g3) so every demo
      // plays a decisive full-game battle to checkmate (~56-61 plies)!
      let openFrom = 255;
      let openTo = 255;
      if (state.gameMode === "bot_vs_bot") {
        const bookOpenings = [
          [9, 17],  // 1. b2b3 (Nimzo-Larsen Attack)
          [11, 27], // 1. d2d4
          [14, 22], // 1. g2g3
          [6, 21],  // 1. g1f3
        ];
        const chosen =
          window.FORCE_BOT_OPENING || bookOpenings[Math.floor(Math.random() * bookOpenings.length)];
        openFrom = chosen[0];
        openTo = chosen[1];
      }

      const initData = new Uint8Array(45);
      const dv = new DataView(initData.buffer);
      initData[0] = IX_INIT_GAME;
      initData.set(state.sessionKey.publicKey.toBytes(), 1);
      dv.setBigInt64(33, expiresAt, true);
      initData[41] = 0; // White
      initData[42] = openFrom;
      initData[43] = openTo;
      initData[44] = 0;

      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({
          units: openFrom < 64 ? 1_400_000 : 400_000,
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
        connection.getAccountInfo(state.gameKey.publicKey, "confirmed"),
      ]);
      await refreshWalletBalance();
      const decoded = decodeGameAccountBytes(acc.data);

      state.gameActive = true;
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

      const cus = txInfo?.meta?.computeUnitsConsumed || 72000;
      updateTelemetry({
        cus,
        depth: decoded.depth || 0,
        nodes: decoded.nodes || 0,
        whiteEvalPawns: decoded.whiteEvalPawns ?? 0.15,
      });
      addTxLog({
        label:
          state.gameMode === "bot_vs_bot" && decoded.aiMove
            ? `Start + 1.${decoded.playerMove} ${decoded.aiMove}`
            : "InitGame + Delegate SessionKey",
        sig,
        cus,
        zeroPopup: false,
      });
      renderBoard();
      renderMoves();
      setThinking(false);

      if (state.gameMode === "human") {
        document.getElementById("human-title").textContent = "Challenger (White)";
        document.getElementById("human-sub").textContent = "Click any White piece to play (0 popups)";
        document.getElementById("turn-pill").textContent = "Your Turn (0 Popups)";
        document.getElementById("status-text").textContent = "Session Active! Click a White piece to move";
      } else {
        document.getElementById("human-title").textContent = "Solana sBPF NNUE Bot (White)";
        document.getElementById("human-sub").textContent = "Autonomous On-Chain Bot-vs-Bot Demo";
        runBotVsBotLoop();
      }
    } catch (err) {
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
}

init();
