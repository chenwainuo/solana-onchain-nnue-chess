import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const ROOT = "/home/ubuntu/solana/onchain_chess";
const requireFromClient = createRequire(path.join(ROOT, "client/package.json"));
const { chromium } = requireFromClient("playwright");

const LIVE_URL = process.env.APP_URL || "https://solana-onchain-nnue-chess.vercel.app";
const VIDEO_TMP_DIR = path.join(ROOT, "web/recordings_tmp");
const OUT_MP4 = path.join(ROOT, "onchain_chess_devnet_session.mp4");
const SHOTS_DIR = path.join(ROOT, "web/screenshots");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function cursorMove(page, selector, pause = 400) {
  const loc = page.locator(selector).first();
  await loc.waitFor({ state: "visible", timeout: 30000 });
  const box = await loc.boundingBox();
  if (!box) throw new Error(`No boundingBox for ${selector}`);
  const x = Math.round(box.x + box.width / 2);
  const y = Math.round(box.y + box.height / 2);
  await page.evaluate(
    ({ cx, cy }) => {
      const c = document.getElementById("demo-cursor");
      if (c) {
        c.style.display = "block";
        c.style.left = `${cx}px`;
        c.style.top = `${cy}px`;
      }
    },
    { cx: x, cy: y }
  );
  await sleep(pause);
  return { x, y };
}

async function cursorClick(page, selector, prePause = 420, postPause = 350) {
  const { x, y } = await cursorMove(page, selector, prePause);
  await page.evaluate(() => document.getElementById("demo-cursor")?.classList.add("clicking"));
  await sleep(130);
  await page.mouse.click(x, y);
  await sleep(120);
  await page.evaluate(() => document.getElementById("demo-cursor")?.classList.remove("clicking"));
  await sleep(postPause);
}

async function waitForThinkingDone(page) {
  await page.waitForFunction(
    () => !document.getElementById("thinking-overlay")?.classList.contains("visible"),
    null,
    { timeout: 90000 }
  );
}

async function main() {
  fs.mkdirSync(VIDEO_TMP_DIR, { recursive: true });
  fs.mkdirSync(SHOTS_DIR, { recursive: true });
  for (const f of fs.readdirSync(VIDEO_TMP_DIR)) {
    fs.unlinkSync(path.join(VIDEO_TMP_DIR, f));
  }

  // Local test-only wallet secret injected as a standard `window.solana` Phantom provider in headless Chromium
  const secretBytes = JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployer.json"), "utf8"));

  let browser;
  let context;
  try {
    console.log(`Recording live session against ${LIVE_URL} ...`);
    browser = await chromium.launch({ headless: true });
    context = await browser.newContext({
      viewport: { width: 1520, height: 920 },
      recordVideo: {
        dir: VIDEO_TMP_DIR,
        size: { width: 1520, height: 920 },
      },
      deviceScaleFactor: 1,
    });

    await context.addInitScript((secretArr) => {
      window.DEMO_MAX_PLIES = 8; // 8 live on-chain Bot-vs-Bot plies for crisp video pacing
      window.solana = {
        isPhantom: true,
        publicKey: null,
        async connect() {
          const kp = window.solanaWeb3.Keypair.fromSecretKey(Uint8Array.from(secretArr));
          this.publicKey = kp.publicKey;
          return { publicKey: kp.publicKey };
        },
        async signTransaction(tx) {
          const kp = window.solanaWeb3.Keypair.fromSecretKey(Uint8Array.from(secretArr));
          tx.partialSign(kp);
          return tx;
        },
      };
    }, secretBytes);

    const page = await context.newPage();
    await page.goto(LIVE_URL, { waitUntil: "networkidle" });
    await page.evaluate(() => {
      const c = document.getElementById("demo-cursor");
      if (c) {
        c.style.display = "block";
        c.style.left = "760px";
        c.style.top = "460px";
      }
    });
    await sleep(800);

    // Briefly highlight the Devnet SOL Faucet button, then Connect Wallet
    await cursorMove(page, "#btn-faucet", 550);
    console.log("1. Connecting Phantom Devnet Wallet...");
    await cursorClick(page, "#btn-connect-wallet", 500, 600);
    await page.screenshot({ path: path.join(SHOTS_DIR, "01_wallet_modal.png") });
    await cursorClick(page, "#opt-phantom", 550, 900);

    // Start Human vs On-Chain Bot Match (1 Signature!)
    console.log("2. Starting Human vs On-Chain Bot Match (Single Signature)...");
    await cursorClick(page, "#btn-start-game", 500, 850);
    await page.screenshot({ path: path.join(SHOTS_DIR, "02_approve_modal.png") });
    await sleep(600);
    await cursorClick(page, "#btn-confirm-approve", 500, 300);
    await waitForThinkingDone(page);
    await sleep(700);

    // Play 4 Interactive Human Moves (0 Popups! Each move triggers live Devnet NNUE reply)
    const humanMoves = [
      ["e2", "e4"],
      ["g1", "f3"],
      ["b1", "c3"],
      ["f1", "c4"],
    ];
    for (const [fromAlg, toAlg] of humanMoves) {
      console.log(`3. Playing ${fromAlg} -> ${toAlg} on live Devnet (0 popups)...`);
      await cursorClick(page, `.sq[data-alg="${fromAlg}"]`, 380, 450);
      await cursorClick(page, `.sq[data-alg="${toAlg}"]`, 380, 200);
      await waitForThinkingDone(page);
      await sleep(700);
    }
    await page.screenshot({ path: path.join(SHOTS_DIR, "03_human_vs_bot.png") });

    // End Human match & sweep rent (0 popups)
    console.log("4. Ending Human match & sweeping rent refund (0 popups)...");
    await cursorClick(page, "#btn-end-game", 500, 300);
    await page.locator("#modal-summary.open").waitFor({ state: "visible", timeout: 45000 });
    await sleep(1500);
    await cursorClick(page, "#btn-close-summary", 450, 600);

    // Launch Bot vs Bot Auto-Demo (Sign Once -> Autonomous AI Battle -> Auto End-Game & Rent Sweep!)
    console.log("5. Launching Bot-vs-Bot On-Chain Demo (Single Signature -> Autonomous Battle)...");
    await cursorClick(page, "#btn-bot-vs-bot", 500, 800);
    await cursorClick(page, "#btn-confirm-approve", 500, 300);

    // Capture a mid-battle Bot-vs-Bot screenshot after 4 plies, then wait for End-Game Receipt!
    await page.waitForFunction(
      () => document.getElementById("ply-counter")?.textContent?.startsWith("4 "),
      null,
      { timeout: 90000 }
    );
    await page.screenshot({ path: path.join(SHOTS_DIR, "04_bot_vs_bot_midgame.png") });

    await page.locator("#modal-summary.open").waitFor({ state: "visible", timeout: 120000 });
    await sleep(450);
    await page.screenshot({ path: path.join(SHOTS_DIR, "05_endgame_receipt.png") });
    await sleep(2400);

    const video = page.video();
    await context.close();
    context = null;
    const webmPath = await video.path();
    console.log(`Raw recording saved: ${webmPath}`);

    console.log("Encoding H.264 MP4 via ffmpeg...");
    execFileSync(
      "ffmpeg",
      [
        "-y",
        "-i",
        webmPath,
        "-c:v",
        "libx264",
        "-preset",
        "slow",
        "-crf",
        "19",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        OUT_MP4,
      ],
      { stdio: "inherit" }
    );
    const stat = fs.statSync(OUT_MP4);
    console.log(`\n=== SESSION VIDEO READY: ${OUT_MP4} (${(stat.size / (1024 * 1024)).toFixed(2)} MB) ===`);
  } finally {
    if (context) await context.close().catch(() => {});
    if (browser) await browser.close().catch(() => {});
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
