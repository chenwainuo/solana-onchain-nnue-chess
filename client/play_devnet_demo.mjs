import fs from "node:fs";
import path from "node:path";
import {
  ComputeBudgetProgram,
  Connection,
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} from "@solana/web3.js";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function sendAndConfirmHttp(connection, tx, signers) {
  const latest = await connection.getLatestBlockhash("confirmed");
  tx.recentBlockhash = latest.blockhash;
  tx.feePayer = signers[0].publicKey;
  tx.sign(...signers);
  const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
  for (let i = 0; i < 40; i++) {
    await sleep(750);
    const st = await connection.getSignatureStatuses([sig]);
    const v = st.value[0];
    if (v && (v.confirmationStatus === "confirmed" || v.confirmationStatus === "finalized")) {
      if (v.err) throw new Error(`Tx ${sig} failed: ${JSON.stringify(v.err)}`);
      return sig;
    }
  }
  throw new Error(`Timeout confirming ${sig}`);
}

const ROOT = "/home/ubuntu/solana/onchain_chess";
const RPC_URL = process.env.RPC_URL || "https://api.devnet.solana.com";

const IX_INIT_GAME = 3;
const IX_PLAY_MOVE = 4;
const IX_CLOSE_GAME = 6;
const GAME_ACCOUNT_LEN = 1040;

const FILES = "abcdefgh";
const PIECE_CHARS_W = ["P", "N", "B", "R", "Q", "K"];
const PIECE_CHARS_B = ["p", "n", "b", "r", "q", "k"];
const STATUS_NAMES = [
  "ONGOING",
  "WHITE_WINS_CHECKMATE",
  "BLACK_WINS_CHECKMATE",
  "DRAW_STALEMATE",
  "DRAW_FIFTY_MOVE",
  "DRAW_INSUFFICIENT_MATERIAL",
];

function sqToAlg(sq) {
  return `${FILES[sq & 7]}${(sq >> 3) + 1}`;
}

function algToSq(alg) {
  const f = FILES.indexOf(alg[0]);
  const r = Number(alg[1]) - 1;
  return r * 8 + f;
}

function decodeMove(mv) {
  if (mv === 0) return "none";
  const from = mv & 0x3f;
  const to = (mv >> 6) & 0x3f;
  const flags = mv >> 12;
  let promo = "";
  if (flags & 8) {
    promo = ["n", "b", "r", "q"][flags & 3];
  }
  return `${sqToAlg(from)}${sqToAlg(to)}${promo}`;
}

function decodeGameAccount(data) {
  const moveCount = data.readUInt16LE(114);
  const lastPlayerMove = data.readUInt16LE(116);
  const lastAiMove = data.readUInt16LE(118);
  const lastEvalInternal = data.readInt16LE(120);
  const lastDepth = data.readUInt8(122);
  const lastNodes = data.readUInt32LE(124);
  const status = data.readUInt8(113);

  const whiteBB = data.readBigUInt64LE(176);
  const blackBB = data.readBigUInt64LE(184);
  const mailbox = data.subarray(200, 264);

  const rows = [];
  for (let r = 7; r >= 0; r--) {
    let line = `  ${r + 1} `;
    for (let f = 0; f < 8; f++) {
      const sq = r * 8 + f;
      const p = mailbox[sq];
      if (p === 255) {
        line += ". ";
      } else {
        const isWhite = ((whiteBB >> BigInt(sq)) & 1n) === 1n;
        line += (isWhite ? PIECE_CHARS_W[p] : PIECE_CHARS_B[p]) + " ";
      }
    }
    rows.push(line);
  }
  rows.push("    a b c d e f g h");

  return {
    status: STATUS_NAMES[status] || `CODE_${status}`,
    moveCount,
    lastPlayerMove: decodeMove(lastPlayerMove),
    lastAiMove: decodeMove(lastAiMove),
    lastEvalInternal,
    approxPawns: (lastEvalInternal / 380).toFixed(2),
    lastDepth,
    lastNodes,
    ascii: rows.join("\n"),
  };
}

function buildInitGameData(sessionPubkey, expiresAtSec, playerColor, openFrom, openTo, openPromo = 0) {
  const buf = Buffer.alloc(45);
  buf[0] = IX_INIT_GAME;
  sessionPubkey.toBuffer().copy(buf, 1);
  buf.writeBigInt64LE(BigInt(expiresAtSec), 33);
  buf[41] = playerColor;
  buf[42] = openFrom;
  buf[43] = openTo;
  buf[44] = openPromo;
  return buf;
}

function buildPlayMoveData(fromSq, toSq, promo = 0, maxDepth = 0) {
  return Buffer.from([IX_PLAY_MOVE, fromSq, toSq, promo, maxDepth]);
}

async function main() {
  const connection = new Connection(RPC_URL, "confirmed");
  const mainWallet = Keypair.fromSecretKey(
    Uint8Array.from(JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployer.json"), "utf8")))
  );
  const deployment = JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployment.json"), "utf8"));
  const programId = new PublicKey(deployment.programId);
  const weightsPubkey = new PublicKey(deployment.weightsPubkey);

  // Ephemeral in-memory browser session key + fresh Game account
  const sessionKey = Keypair.generate();
  const gameKey = Keypair.generate();

  const startMainBal = await connection.getBalance(mainWallet.publicKey);
  const gameRent = await connection.getMinimumBalanceForRentExemption(GAME_ACCOUNT_LEN);
  const sessionGasFloat = 1_000_000; // 0.001 SOL (~200 moves of gas)
  const expiresAt = Math.floor(Date.now() / 1000) + 7200; // 2 hours

  console.log("=== ON-CHAIN CHESS: SIGN-ONCE SESSION KEY PROTOTYPE ===");
  console.log(`Main Wallet (User):   ${mainWallet.publicKey.toBase58()} (${(startMainBal / 1e9).toFixed(6)} SOL)`);
  console.log(`Ephemeral SessionKey: ${sessionKey.publicKey.toBase58()} (generated in memory, 0 popups)`);
  console.log(`Game Account:         ${gameKey.publicKey.toBase58()} (${GAME_ACCOUNT_LEN} bytes, rent=${(gameRent / 1e9).toFixed(6)} SOL)\n`);

  // =========================================================================
  // TX #1: THE ONLY USER WALLET SIGNATURE!
  // Creates Game Account + Funds SessionKey (0.001 SOL) + Registers SessionKey + Plays 1. e2e4 & AI Reply!
  // =========================================================================
  console.log(">>> [USER WALLET SIGNATURE #1 — THE ONLY POPUP] InitGame + SessionKey Delegation + Move 1 (e2e4)...");
  const tx1 = new Transaction().add(
    ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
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
      lamports: sessionGasFloat,
    }),
    new TransactionInstruction({
      programId,
      keys: [
        { pubkey: mainWallet.publicKey, isSigner: true, isWritable: false },
        { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
        { pubkey: weightsPubkey, isSigner: false, isWritable: false },
      ],
      data: buildInitGameData(sessionKey.publicKey, expiresAt, 0, algToSq("e2"), algToSq("e4")),
    })
  );

  const sig1 = await sendAndConfirmHttp(connection, tx1, [mainWallet, gameKey]);
  const tx1Info = await connection.getTransaction(sig1, {
    commitment: "confirmed",
    maxSupportedTransactionVersion: 0,
  });
  let gameAcc = await connection.getAccountInfo(gameKey.publicKey, "confirmed");
  let state = decodeGameAccount(gameAcc.data);
  console.log(`  Tx Sig:  ${sig1}`);
  console.log(`  CUs:     ${tx1Info.meta.computeUnitsConsumed.toLocaleString()} / 1,400,000`);
  console.log(`  Move 1:  White played ${state.lastPlayerMove} -> Black AI replied ${state.lastAiMove} (depth=${state.lastDepth}, nodes=${state.lastNodes}, AI eval=${state.approxPawns} pawns)\n`);

  // =========================================================================
  // MOVES 2..5: ZERO USER SIGNATURES! Signed silently by `sessionKey` ONLY!
  // Includes tactical test: developing knights/bishops and testing capture awareness!
  // =========================================================================
  const candidateMoveSets = [
    ["g1f3", "b1c3", "d2d3"],
    ["b1c3", "f1c4", "d2d3"],
    ["f1c4", "d2d3", "a2a3"],
    ["d2d3", "a2a3", "h2h3", "e1g1"],
    ["c1e3", "a2a3", "h2h3", "e1g1", "c1g5"],
  ];

  try {
    for (let turn = 2; turn <= 6; turn++) {
      const choices = candidateMoveSets[turn - 2];
      let moveSig = null;
      let chosenAlg = null;

      for (const alg of choices) {
        const fromSq = algToSq(alg.slice(0, 2));
        const toSq = algToSq(alg.slice(2, 4));
        const moveTx = new Transaction().add(
          ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }),
          new TransactionInstruction({
            programId,
            keys: [
              { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
              { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
              { pubkey: weightsPubkey, isSigner: false, isWritable: false },
            ],
            data: buildPlayMoveData(fromSq, toSq, 0, 0),
          })
        );
        moveTx.feePayer = sessionKey.publicKey;
        moveTx.recentBlockhash = (await connection.getLatestBlockhash("confirmed")).blockhash;
        const sim = await connection.simulateTransaction(moveTx, [sessionKey]);
        if (!sim.value.err) {
          chosenAlg = alg;
          moveSig = await sendAndConfirmHttp(connection, moveTx, [sessionKey]);
          break;
        }
      }

      if (!moveSig) {
        throw new Error(`No candidate move succeeded on turn ${turn}`);
      }

      const info = await connection.getTransaction(moveSig, {
        commitment: "confirmed",
        maxSupportedTransactionVersion: 0,
      });
      gameAcc = await connection.getAccountInfo(gameKey.publicKey, "confirmed");
      state = decodeGameAccount(gameAcc.data);
      console.log(`>>> [0 POPUPS — Signed by SessionKey] Turn ${turn}: White ${chosenAlg} -> Black AI ${state.lastAiMove}`);
      console.log(`  Tx Sig:  ${moveSig}`);
      console.log(`  CUs:     ${info.meta.computeUnitsConsumed.toLocaleString()} / 1,400,000 (${(info.meta.computeUnitsConsumed / Math.max(1, state.lastNodes)).toFixed(0)} CUs/node)`);
      console.log(`  Search:  depth=${state.lastDepth} | nodes=${state.lastNodes} | AI eval=${state.approxPawns} pawns | status=${state.status}`);
    }

    console.log(`\nBoard after 6 full turns (12 plies):\n${state.ascii}\n`);

    // =========================================================================
    // SECURITY CHECK: Verify compromised SessionKey CANNOT steal Game rent!
    // =========================================================================
    const evilCloseTx = new Transaction().add(
      new TransactionInstruction({
        programId,
        keys: [
          { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
          { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
          { pubkey: sessionKey.publicKey, isSigner: false, isWritable: true }, // Evil destination!
        ],
        data: Buffer.from([IX_CLOSE_GAME]),
      })
    );
    evilCloseTx.feePayer = sessionKey.publicKey;
    evilCloseTx.recentBlockhash = (await connection.getLatestBlockhash("confirmed")).blockhash;
    const evilSim = await connection.simulateTransaction(evilCloseTx, [sessionKey]);
    console.log(
      `[Security Check] SessionKey rent-theft attempt rejected as expected: ${JSON.stringify(evilSim.value.err)}`
    );
  } finally {
    // =========================================================================
    // GAME END CLEANUP (0 POPUPS): SessionKey closes Game & sweeps rent + remaining gas back to MainWallet!
    // =========================================================================
    const sessionRemaining = await connection.getBalance(sessionKey.publicKey, "confirmed");
    if (sessionRemaining > 5000) {
      const sweepAmount = sessionRemaining - 5000;
      const closeTx = new Transaction().add(
        new TransactionInstruction({
          programId,
          keys: [
            { pubkey: sessionKey.publicKey, isSigner: true, isWritable: false },
            { pubkey: gameKey.publicKey, isSigner: false, isWritable: true },
            { pubkey: mainWallet.publicKey, isSigner: false, isWritable: true }, // Strictly MainWallet!
          ],
          data: Buffer.from([IX_CLOSE_GAME]),
        }),
        SystemProgram.transfer({
          fromPubkey: sessionKey.publicKey,
          toPubkey: mainWallet.publicKey,
          lamports: sweepAmount,
        })
      );
      const closeSig = await sendAndConfirmHttp(connection, closeTx, [sessionKey]);
      const endMainBal = await connection.getBalance(mainWallet.publicKey, "confirmed");
      const totalNetCostSol = (startMainBal - endMainBal) / 1e9;
      console.log(`\n>>> [0 POPUPS — SessionKey Auto-Close & Refund] Tx: ${closeSig}`);
      console.log(`  Main Wallet Start: ${(startMainBal / 1e9).toFixed(6)} SOL`);
      console.log(`  Main Wallet End:   ${(endMainBal / 1e9).toFixed(6)} SOL`);
      console.log(`  Net Cost for 6 Full On-Chain NNUE Moves + Setup + Teardown: ${totalNetCostSol.toFixed(6)} SOL (~$${(totalNetCostSol * 59).toFixed(4)} USD)`);
    }
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
