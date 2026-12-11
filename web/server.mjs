import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { createRequire } from "node:module";

const ROOT = "/home/ubuntu/solana/onchain_chess";
const requireFromClient = createRequire(path.join(ROOT, "client/package.json"));
const {
  ComputeBudgetProgram,
  Connection,
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} = requireFromClient("@solana/web3.js");

const RPC_URL = process.env.RPC_URL || "https://api.devnet.solana.com";
const PORT = Number(process.env.PORT || 4173);
const PUBLIC_DIR = path.join(ROOT, "web/public");

const IX_INIT_GAME = 3;
const IX_PLAY_MOVE = 4;
const IX_CLOSE_GAME = 6;
const IX_AI_STEP = 7;
const GAME_ACCOUNT_LEN = 1040;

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

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const connection = new Connection(RPC_URL, "confirmed");
const mainWallet = Keypair.fromSecretKey(
  Uint8Array.from(JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployer.json"), "utf8")))
);
const deployment = JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployment.json"), "utf8"));
const programId = new PublicKey(deployment.programId);
const weightsPubkey = new PublicKey(deployment.weightsPubkey);

let activeSession = null;

function sqToAlg(sq) {
  return `${FILES[sq & 7]}${(sq >> 3) + 1}`;
}

function decodeMove(mv) {
  if (!mv) return "";
  const from = mv & 0x3f;
  const to = (mv >> 6) & 0x3f;
  const flags = mv >> 12;
  const promo = flags & 8 ? ["n", "b", "r", "q"][flags & 3] : "";
  return `${sqToAlg(from)}${sqToAlg(to)}${promo}`;
}

async function sendAndConfirmHttp(tx, signers) {
  for (let attempt = 1; attempt <= 4; attempt++) {
    try {
      const latest = await connection.getLatestBlockhash("confirmed");
      tx.recentBlockhash = latest.blockhash;
      tx.feePayer = signers[0].publicKey;
      tx.sign(...signers);
      const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
      for (let i = 0; i < 45; i++) {
        await sleep(650);
        const st = await connection.getSignatureStatuses([sig]);
        const v = st.value[0];
        if (v && (v.confirmationStatus === "confirmed" || v.confirmationStatus === "finalized")) {
          if (v.err) throw new Error(`Tx ${sig} failed: ${JSON.stringify(v.err)}`);
          return sig;
        }
      }
      throw new Error(`Timeout confirming ${sig}`);
    } catch (err) {
      if (attempt === 4) throw err;
      await sleep(700 * attempt);
    }
  }
}

// Lightweight legal move generator for UI square dots/highlights (server validates on-chain too!)
function computeUiLegalMoves(board, sideToMove, castling, epSquare) {
  const isWhite = (ch) => ch && ch === ch.toUpperCase();
  const own = (ch) => (ch ? (sideToMove === 0 ? isWhite(ch) : !isWhite(ch)) : false);
  const enemy = (ch) => (ch ? (sideToMove === 0 ? !isWhite(ch) : isWhite(ch)) : false);

  const inBounds = (r, f) => r >= 0 && r < 8 && f >= 0 && f < 8;

  function attackedBy(b, sq, attSide) {
    const r = sq >> 3, f = sq & 7;
    const pDir = attSide === 0 ? -1 : 1;
    for (const df of [-1, 1]) {
      const pr = r + pDir, pf = f + df;
      if (inBounds(pr, pf)) {
        const ch = b[pr * 8 + pf];
        if (ch === (attSide === 0 ? "P" : "p")) return true;
      }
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
          const bCh = attSide === 0 ? "B" : "b";
          const qCh = attSide === 0 ? "Q" : "q";
          if (ch === bCh || ch === qCh) return true;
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
          const rCh = attSide === 0 ? "R" : "r";
          const qCh = attSide === 0 ? "Q" : "q";
          if (ch === rCh || ch === qCh) return true;
          break;
        }
        nr += dr; nf += df;
      }
    }
    return false;
  }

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
        if (r === startRank && !board[nr2 * 8 + f]) {
          pseudo.push({ from: sq, to: nr2 * 8 + f });
        }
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
          pseudo.push({ from: 4, to: 6, castle: true });
        if ((castling & 2) && !board[1] && !board[2] && !board[3] && !attackedBy(board, 4, 1) && !attackedBy(board, 3, 1) && !attackedBy(board, 2, 1))
          pseudo.push({ from: 4, to: 2, castle: true });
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

function decodeGameState(data) {
  const status = data.readUInt8(113);
  const moveCount = data.readUInt16LE(114);
  const lastPlayerMove = data.readUInt16LE(116);
  const lastAiMove = data.readUInt16LE(118);
  const lastEvalInternal = data.readInt16LE(120);
  const lastDepth = data.readUInt8(122);
  const lastNodes = data.readUInt32LE(124);

  const whiteBB = data.readBigUInt64LE(176);
  const mailbox = data.subarray(200, 264);
  const sideToMove = data.readUInt8(264);
  const castling = data.readUInt8(265);
  const epSquare = data.readUInt8(266);

  const board = Array(64).fill(null);
  for (let sq = 0; sq < 64; sq++) {
    const p = mailbox[sq];
    if (p !== 255) {
      const isW = ((whiteBB >> BigInt(sq)) & 1n) === 1n;
      board[sq] = isW ? PIECE_W[p] : PIECE_B[p];
    }
  }

  // `lastEvalInternal` is from the moving AI side's perspective!
  // After AI moved, `sideToMove` flipped to the opponent, so the AI that just moved was `sideToMove ^ 1`.
  const aiSideThatMoved = sideToMove ^ 1;
  const whiteEvalPawns =
    moveCount === 0 ? 0.15 : ((aiSideThatMoved === 0 ? 1 : -1) * lastEvalInternal) / 380.0;

  const legalMoves = status === 0 ? computeUiLegalMoves(board, sideToMove, castling, epSquare) : [];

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
    legalMoves,
  };
}

function readBody(req) {
  return new Promise((resolve) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => resolve(raw ? JSON.parse(raw) : {}));
  });
}

function sendJson(res, obj, code = 200) {
  res.writeHead(code, { "Content-Type": "application/json" });
  res.end(JSON.stringify(obj));
}

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, `http://${req.headers.host}`);

    if (req.method === "GET" && url.pathname === "/api/config") {
      const bal = await connection.getBalance(mainWallet.publicKey, "confirmed");
      return sendJson(res, {
        rpcUrl: RPC_URL,
        programId: programId.toBase58(),
        weightsPubkey: weightsPubkey.toBase58(),
        walletAddress: mainWallet.publicKey.toBase58(),
        balanceSol: bal / 1e9,
        eloLabel: "1-Tx SVM Bot • ~1150 UCI / ~1550 Human Elo",
      });
    }

    if (req.method === "POST" && url.pathname === "/api/wallet/connect") {
      const bal = await connection.getBalance(mainWallet.publicKey, "confirmed");
      return sendJson(res, {
        walletAddress: mainWallet.publicKey.toBase58(),
        balanceSol: bal / 1e9,
      });
    }

    if (req.method === "POST" && url.pathname === "/api/session/prepare") {
      const body = await readBody(req);
      const sessionKey = Keypair.generate();
      const gameKey = Keypair.generate();
      activeSession = {
        mode: body.mode || "human",
        sessionKey,
        gameKey,
        moveHistory: [],
        startBalanceLamports: 0,
        rentLamports: 0,
        gasFloatLamports: body.mode === "bot_vs_bot" ? 1_500_000 : 1_000_000,
      };
      return sendJson(res, {
        sessionPubkey: sessionKey.publicKey.toBase58(),
        gamePubkey: gameKey.publicKey.toBase58(),
      });
    }

    if (req.method === "POST" && url.pathname === "/api/game/start") {
      if (!activeSession) throw new Error("Session not prepared");
      const { sessionKey, gameKey, gasFloatLamports } = activeSession;
      const startBal = await connection.getBalance(mainWallet.publicKey, "confirmed");
      const gameRent = await connection.getMinimumBalanceForRentExemption(GAME_ACCOUNT_LEN);
      activeSession.startBalanceLamports = startBal;
      activeSession.rentLamports = gameRent;

      const expiresAt = Math.floor(Date.now() / 1000) + 7200;
      const initBuf = Buffer.alloc(45);
      initBuf[0] = IX_INIT_GAME;
      sessionKey.publicKey.toBuffer().copy(initBuf, 1);
      initBuf.writeBigInt64LE(BigInt(expiresAt), 33);
      initBuf[41] = 0; // White
      initBuf[42] = 255; // Start from clean initial position so UI shows every move!
      initBuf[43] = 255;
      initBuf[44] = 0;

      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({ units: 400_000 }),
        SystemProgram.createAccount({
          fromPubkey: mainWallet.publicKey,
          newAccountPubkey: gameKey.publicKey,
          lamports: gameRent,
          space: GAME_ACCOUNT_LEN,
          programId,
        }),
        SystemProgram.transfer({
          fromPubkey: mainWallet.publicKey,
          toPubkey: sessionKey.publicKey,
          lamports: gasFloatLamports,
        }),
        new TransactionInstruction({
          programId,
          keys: [
            { pubkey: mainWallet.publicKey, isSigner: true, isWritable: false },
            { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: weightsPubkey, isSigner: false, isWritable: false },
          ],
          data: initBuf,
        })
      );

      const sig = await sendAndConfirmHttp(tx, [mainWallet, gameKey]);
      const txInfo = await connection.getTransaction(sig, {
        commitment: "confirmed",
        maxSupportedTransactionVersion: 0,
      });
      const acc = await connection.getAccountInfo(gameKey.publicKey, "confirmed");
      const bal = await connection.getBalance(mainWallet.publicKey, "confirmed");
      const decoded = decodeGameState(acc.data);

      return sendJson(res, {
        signature: sig,
        cus: txInfo?.meta?.computeUnitsConsumed || 72000,
        sessionPubkey: sessionKey.publicKey.toBase58(),
        gamePubkey: gameKey.publicKey.toBase58(),
        balanceSol: bal / 1e9,
        moveHistory: activeSession.moveHistory,
        highlightSquares: [],
        ...decoded,
      });
    }

    if (req.method === "POST" && url.pathname === "/api/game/move") {
      if (!activeSession) throw new Error("No active session");
      const { fromSq, toSq, promo = 0 } = await readBody(req);
      const { sessionKey, gameKey } = activeSession;

      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
        new TransactionInstruction({
          programId,
          keys: [
            { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
            { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: weightsPubkey, isSigner: false, isWritable: false },
          ],
          data: Buffer.from([IX_PLAY_MOVE, fromSq, toSq, promo, 0]),
        })
      );

      const sig = await sendAndConfirmHttp(tx, [sessionKey]);
      const txInfo = await connection.getTransaction(sig, {
        commitment: "confirmed",
        maxSupportedTransactionVersion: 0,
      });
      const acc = await connection.getAccountInfo(gameKey.publicKey, "confirmed");
      const decoded = decodeGameState(acc.data);

      if (decoded.playerMove) activeSession.moveHistory.push(decoded.playerMove);
      if (decoded.aiMove && decoded.moveCount === activeSession.moveHistory.length + 1) {
        activeSession.moveHistory.push(decoded.aiMove);
      }

      const hi = decoded.lastAiRaw
        ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
        : [fromSq, toSq];

      return sendJson(res, {
        signature: sig,
        cus: txInfo?.meta?.computeUnitsConsumed || 1_200_000,
        moveHistory: activeSession.moveHistory,
        highlightSquares: hi,
        ...decoded,
      });
    }

    if (req.method === "POST" && url.pathname === "/api/game/ai_step") {
      if (!activeSession) throw new Error("No active session");
      const { sessionKey, gameKey } = activeSession;

      const tx = new Transaction().add(
        ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
        new TransactionInstruction({
          programId,
          keys: [
            { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
            { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: weightsPubkey, isSigner: false, isWritable: false },
          ],
          data: Buffer.from([IX_AI_STEP, 0]),
        })
      );

      const sig = await sendAndConfirmHttp(tx, [sessionKey]);
      const txInfo = await connection.getTransaction(sig, {
        commitment: "confirmed",
        maxSupportedTransactionVersion: 0,
      });
      const acc = await connection.getAccountInfo(gameKey.publicKey, "confirmed");
      const decoded = decodeGameState(acc.data);

      if (decoded.aiMove) activeSession.moveHistory.push(decoded.aiMove);
      const hi = decoded.lastAiRaw
        ? [decoded.lastAiRaw & 0x3f, (decoded.lastAiRaw >> 6) & 0x3f]
        : [];

      return sendJson(res, {
        signature: sig,
        cus: txInfo?.meta?.computeUnitsConsumed || 1_200_000,
        moveHistory: activeSession.moveHistory,
        highlightSquares: hi,
        ...decoded,
      });
    }

    if (req.method === "POST" && url.pathname === "/api/game/close") {
      if (!activeSession) throw new Error("No active session");
      const { sessionKey, gameKey, startBalanceLamports } = activeSession;
      const beforeCloseMain = await connection.getBalance(mainWallet.publicKey, "confirmed");
      const sessionRem = await connection.getBalance(sessionKey.publicKey, "confirmed");
      const sweep = Math.max(0, sessionRem - 5000);

      const tx = new Transaction().add(
        new TransactionInstruction({
          programId,
          keys: [
            { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
            { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: mainWallet.publicKey, isSigner: false, isWritable: true },
          ],
          data: Buffer.from([IX_CLOSE_GAME]),
        })
      );
      if (sweep > 0) {
        tx.add(
          SystemProgram.transfer({
            fromPubkey: sessionKey.publicKey,
            toPubkey: mainWallet.publicKey,
            lamports: sweep,
          })
        );
      }

      const sig = await sendAndConfirmHttp(tx, [sessionKey]);
      const afterMain = await connection.getBalance(mainWallet.publicKey, "confirmed");
      const refundedSol = (afterMain - beforeCloseMain) / 1e9;
      const netCostSol = Math.max(0, (startBalanceLamports - afterMain) / 1e9);
      activeSession = null;

      return sendJson(res, {
        closeSignature: sig,
        endBalanceSol: afterMain / 1e9,
        refundedSol,
        netCostSol,
      });
    }

    // Static files
    const filePath = path.join(PUBLIC_DIR, url.pathname === "/" ? "index.html" : url.pathname);
    if (fs.existsSync(filePath) && fs.statSync(filePath).isFile()) {
      const ext = path.extname(filePath);
      const mime =
        ext === ".html"
          ? "text/html"
          : ext === ".css"
          ? "text/css"
          : ext === ".js"
          ? "application/javascript"
          : "application/octet-stream";
      res.writeHead(200, { "Content-Type": mime });
      fs.createReadStream(filePath).pipe(res);
      return;
    }

    res.writeHead(404);
    res.end("Not Found");
  } catch (err) {
    console.error(err);
    sendJson(res, { error: err.message }, 500);
  }
});

server.listen(PORT, "127.0.0.1", () => {
  console.log(`Solana NNUE Chess Web UI listening on http://127.0.0.1:${PORT}`);
});
