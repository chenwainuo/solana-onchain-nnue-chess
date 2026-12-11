import fs from "node:fs";
import path from "node:path";
import {
  Connection,
  Keypair,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} from "@solana/web3.js";

const ROOT = "/home/ubuntu/solana/onchain_chess";
const RPC_URL = process.env.RPC_URL || "https://api.devnet.solana.com";

const IX_INIT_WEIGHTS = 0;
const IX_WRITE_WEIGHTS = 1;
const IX_FINALIZE_WEIGHTS = 2;
const WEIGHTS_HEADER_LEN = 48;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function loadKeypair(filePath) {
  return Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(filePath, "utf8"))));
}

async function confirmSignaturesHttp(connection, sigs, timeoutMs = 45000) {
  const pending = new Set(sigs);
  const start = Date.now();
  while (pending.size > 0 && Date.now() - start < timeoutMs) {
    await sleep(900);
    const list = Array.from(pending);
    const res = await connection.getSignatureStatuses(list);
    res.value.forEach((st, idx) => {
      if (st && (st.confirmationStatus === "confirmed" || st.confirmationStatus === "finalized")) {
        if (st.err) throw new Error(`Tx ${list[idx]} failed: ${JSON.stringify(st.err)}`);
        pending.delete(list[idx]);
      }
    });
  }
  return pending.size === 0;
}

async function sendSingleHttp(connection, tx, signers) {
  const latest = await connection.getLatestBlockhash("confirmed");
  tx.recentBlockhash = latest.blockhash;
  tx.feePayer = signers[0].publicKey;
  tx.sign(...signers);
  const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: false });
  const ok = await confirmSignaturesHttp(connection, [sig]);
  if (!ok) throw new Error(`Timeout confirming ${sig}`);
  return sig;
}

async function main() {
  const connection = new Connection(RPC_URL, { commitment: "confirmed", disableRetryOnRateLimit: false });
  const deployer = loadKeypair(path.join(ROOT, "keys/deployer.json"));
  const programKp = loadKeypair(path.join(ROOT, "program/target/deploy/onchain_chess-keypair.json"));
  const programId = programKp.publicKey;

  const payloadFile = process.env.PAYLOAD_FILE || "weights/nnue_v2_weights.bin";
  const metaFile = process.env.META_FILE || "weights/nnue_v2_meta.json";
  const keyFile = process.env.WEIGHTS_KEY_FILE || "keys/weights_account_v2.json";

  const payload = fs.readFileSync(path.join(ROOT, payloadFile));
  const meta = JSON.parse(fs.readFileSync(path.join(ROOT, metaFile), "utf8"));
  const accountLen = WEIGHTS_HEADER_LEN + payload.length;

  const weightsKeyPath = path.join(ROOT, keyFile);
  let weightsKp;
  if (fs.existsSync(weightsKeyPath)) {
    weightsKp = loadKeypair(weightsKeyPath);
  } else {
    weightsKp = Keypair.generate();
    fs.writeFileSync(weightsKeyPath, JSON.stringify(Array.from(weightsKp.secretKey)));
  }

  const startBalance = await connection.getBalance(deployer.publicKey);
  const rentLamports = await connection.getMinimumBalanceForRentExemption(accountLen);

  console.log(`RPC:             ${RPC_URL}`);
  console.log(`Deployer:        ${deployer.publicKey.toBase58()} (${(startBalance / 1e9).toFixed(4)} SOL)`);
  console.log(`Program ID:      ${programId.toBase58()}`);
  console.log(`Weights Account: ${weightsKp.publicKey.toBase58()} (${accountLen} bytes, rent=${(rentLamports / 1e9).toFixed(6)} SOL)`);

  let existing = await connection.getAccountInfo(weightsKp.publicKey, "confirmed");
  if (!existing) {
    console.log("Creating & initializing zero-copy NNUE Weights Account...");
    const initIx = new TransactionInstruction({
      programId,
      keys: [
        { pubkey: deployer.publicKey, isSigner: true, isWritable: true },
        { pubkey: weightsKp.publicKey, isSigner: false, isWritable: true },
      ],
      data: Buffer.from([IX_INIT_WEIGHTS]),
    });
    const createTx = new Transaction().add(
      SystemProgram.createAccount({
        fromPubkey: deployer.publicKey,
        newAccountPubkey: weightsKp.publicKey,
        lamports: rentLamports,
        space: accountLen,
        programId,
      }),
      initIx
    );
    const createSig = await sendSingleHttp(connection, createTx, [deployer, weightsKp]);
    console.log(`  Created & initialized: ${createSig}`);
    existing = await connection.getAccountInfo(weightsKp.publicKey, "confirmed");
  } else if (existing.data[40] === 1) {
    console.log("Weights account is already uploaded and finalized!");
    return;
  }

  // Diff against on-chain bytes so resuming skips already-written chunks (1020 B fits inside 1232 B Solana tx MTU)!
  const CHUNK_SIZE = 1020;
  const t0 = Date.now();
  let totalTxsSent = 0;

  for (let pass = 1; pass <= 3; pass++) {
    existing = await connection.getAccountInfo(weightsKp.publicKey, "confirmed");
    const onchainPayload = existing.data.subarray(WEIGHTS_HEADER_LEN, WEIGHTS_HEADER_LEN + payload.length);

    const missing = [];
    for (let offset = 0; offset < payload.length; offset += CHUNK_SIZE) {
      const end = Math.min(offset + CHUNK_SIZE, payload.length);
      const localSlice = payload.subarray(offset, end);
      const remoteSlice = onchainPayload.subarray(offset, end);
      if (!localSlice.equals(remoteSlice)) {
        missing.push({ offset, slice: localSlice });
      }
    }

    if (missing.length === 0) break;
    console.log(`Pass ${pass}: uploading ${missing.length} missing chunks (HTTP batching, zero WebSockets)...`);

    const BATCH = 35;
    for (let i = 0; i < missing.length; i += BATCH) {
      const window = missing.slice(i, i + BATCH);
      const latest = await connection.getLatestBlockhash("confirmed");
      const sigs = [];

      for (const { offset, slice } of window) {
        const buf = Buffer.allocUnsafe(5 + slice.length);
        buf[0] = IX_WRITE_WEIGHTS;
        buf.writeUInt32LE(offset, 1);
        slice.copy(buf, 5);
        const tx = new Transaction().add(
          new TransactionInstruction({
            programId,
            keys: [
              { pubkey: deployer.publicKey, isSigner: true, isWritable: false },
              { pubkey: weightsKp.publicKey, isSigner: false, isWritable: true },
            ],
            data: buf,
          })
        );
        tx.recentBlockhash = latest.blockhash;
        tx.feePayer = deployer.publicKey;
        tx.sign(deployer);
        const sig = await connection.sendRawTransaction(tx.serialize(), { skipPreflight: true });
        sigs.push(sig);
        totalTxsSent++;
        await sleep(280); // Stay strictly under api.devnet.solana.com's 40 req/10s limit
      }

      await confirmSignaturesHttp(connection, sigs, 30000);
      console.log(`  Confirmed ${Math.min(i + BATCH, missing.length)}/${missing.length} chunks...`);
    }
  }

  const uploadSec = ((Date.now() - t0) / 1000).toFixed(1);

  // Finalize & permanently lock weights
  const finBuf = Buffer.allocUnsafe(5);
  finBuf[0] = IX_FINALIZE_WEIGHTS;
  finBuf.writeInt32LE(meta.output_bias, 1);
  const finTx = new Transaction().add(
    new TransactionInstruction({
      programId,
      keys: [
        { pubkey: deployer.publicKey, isSigner: true, isWritable: false },
        { pubkey: weightsKp.publicKey, isSigner: false, isWritable: true },
      ],
      data: finBuf,
    })
  );
  const finSig = await sendSingleHttp(connection, finTx, [deployer]);
  const endBalance = await connection.getBalance(deployer.publicKey, "confirmed");

  const onchainAcc = await connection.getAccountInfo(weightsKp.publicKey, "confirmed");
  const onchainPayload = onchainAcc.data.subarray(WEIGHTS_HEADER_LEN, WEIGHTS_HEADER_LEN + payload.length);
  if (!onchainPayload.equals(payload)) {
    throw new Error("On-chain weight verification mismatch!");
  }

  const manifest = {
    rpcUrl: RPC_URL,
    programId: programId.toBase58(),
    weightsPubkey: weightsKp.publicKey.toBase58(),
    deployerPubkey: deployer.publicKey.toBase58(),
    weightsBytes: accountLen,
    weightsRentSol: rentLamports / 1e9,
    uploadTransactionsSentThisRun: totalTxsSent + 1,
    uploadSeconds: Number(uploadSec),
    finalizeSignature: finSig,
  };
  fs.writeFileSync(path.join(ROOT, "keys/deployment.json"), JSON.stringify(manifest, null, 2));
  console.log("\n=== WEIGHTS DEPLOYED & VERIFIED BIT-FOR-BIT ON-CHAIN ===");
  console.log(JSON.stringify(manifest, null, 2));
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
