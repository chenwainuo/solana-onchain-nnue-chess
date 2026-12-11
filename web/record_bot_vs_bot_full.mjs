import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const ROOT = "/home/ubuntu/solana/onchain_chess";
const requireFromClient = createRequire(path.join(ROOT, "client/package.json"));
const { chromium } = requireFromClient("playwright");

const LIVE_URL = process.env.APP_URL || "https://solana-onchain-nnue-chess.vercel.app";
const VIDEO_TMP_DIR = path.join(ROOT, "web/recordings_bvb_tmp");
const OUT_FULL_MP4 = path.join(ROOT, "bot_vs_bot_full_match_raw.mp4");
const OUT_30S_MP4 = path.join(ROOT, "bot_vs_bot_full_match_30s.mp4");
const OUT_30S_GIF = path.join(ROOT, "bot_vs_bot_full_match_30s.gif");
const SHOTS_DIR = path.join(ROOT, "web/screenshots");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function cursorMove(page, selector, pause = 380) {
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

async function cursorClick(page, selector, prePause = 400, postPause = 350) {
  const { x, y } = await cursorMove(page, selector, prePause);
  await page.evaluate(() => document.getElementById("demo-cursor")?.classList.add("clicking"));
  await sleep(130);
  await page.mouse.click(x, y);
  await sleep(120);
  await page.evaluate(() => document.getElementById("demo-cursor")?.classList.remove("clicking"));
  await sleep(postPause);
}

async function main() {
  fs.mkdirSync(VIDEO_TMP_DIR, { recursive: true });
  fs.mkdirSync(SHOTS_DIR, { recursive: true });
  for (const f of fs.readdirSync(VIDEO_TMP_DIR)) {
    fs.unlinkSync(path.join(VIDEO_TMP_DIR, f));
  }

  const secretBytes = JSON.parse(fs.readFileSync(path.join(ROOT, "keys/deployer.json"), "utf8"));

  let browser;
  let context;
  try {
    console.log(`Recording FULL Bot-vs-Bot Checkmate Match on ${LIVE_URL} ...`);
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
      window.DEMO_MAX_PLIES = 200; // Play ALL THE WAY to real on-chain CHECKMATE!
      window.FORCE_BOT_OPENING = [9, 17]; // 1. b2b3 -> 68-ply decisive BLACK_WINS_CHECKMATE!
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
    page.on("pageerror", (e) => console.error("[pageerror]", e.message));
    await page.goto(LIVE_URL, { waitUntil: "networkidle" });
    await page.evaluate(() => {
      const c = document.getElementById("demo-cursor");
      if (c) {
        c.style.display = "block";
        c.style.left = "760px";
        c.style.top = "460px";
      }
    });
    await sleep(700);

    // 1. Connect Wallet
    console.log("1. Connecting Wallet...");
    await cursorClick(page, "#btn-connect-wallet", 450, 500);
    await cursorClick(page, "#opt-phantom", 450, 700);

    // 2. Click "Bot vs Bot Demo (Sign Once)" -> Approve 1 Transaction!
    console.log("2. Starting Full On-Chain Bot-vs-Bot Match (1 Signature)...");
    await cursorClick(page, "#btn-bot-vs-bot", 500, 800);
    await cursorClick(page, "#btn-confirm-approve", 500, 300);

    // Hide cursor out of the chessboard area so viewers get an unobstructed view of all 56 plies!
    await page.evaluate(() => {
      const c = document.getElementById("demo-cursor");
      if (c) {
        c.style.left = "1460px";
        c.style.top = "880px";
        c.style.opacity = "0.25";
      }
    });

    // Log live progress every few plies until real on-chain CHECKMATE & Rent Refund modal opens!
    let lastLoggedPly = "";
    const t0 = Date.now();
    while (true) {
      const isDone = await page.locator("#modal-summary.open").isVisible();
      if (isDone) break;
      const plyTxt = await page.locator("#ply-counter").textContent();
      const toastTxt = await page.locator("#toast-banner.show").textContent().catch(() => "");
      if (toastTxt) console.log(`  [Toast] ${toastTxt}`);
      if (plyTxt && plyTxt !== lastLoggedPly) {
        lastLoggedPly = plyTxt;
        console.log(`  [Live Devnet Bot-vs-Bot] ${plyTxt} (${((Date.now() - t0) / 1000).toFixed(0)}s)...`);
      }
      if (Date.now() - t0 > 300000) {
        throw new Error("Timeout waiting for full match checkmate");
      }
      await sleep(1200);
    }

    console.log("3. CHECKMATE & Rent Refund reached! Holding final receipt frame...");
    await sleep(500);
    await page.screenshot({ path: path.join(SHOTS_DIR, "06_bot_vs_bot_checkmate_receipt.png") });
    // Hold final checkmate receipt long enough so after ~3x speedup it stays readable for ~2.5s!
    await sleep(6500);

    const video = page.video();
    await context.close();
    context = null;
    const webmPath = await video.path();

    // First convert raw webm -> clean mp4 to get exact frame-accurate duration
    execFileSync(
      "ffmpeg",
      ["-y", "-i", webmPath, "-c:v", "libx264", "-preset", "fast", "-crf", "18", "-pix_fmt", "yuv420p", OUT_FULL_MP4],
      { stdio: "inherit" }
    );

    const durStr = execFileSync(
      "ffprobe",
      ["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1", OUT_FULL_MP4],
      { encoding: "utf8" }
    ).trim();
    const dur = parseFloat(durStr);
    console.log(`Raw full match duration: ${dur.toFixed(2)}s -> Speeding up to exact 30.0s MP4 & GIF...`);

    // 30.0-second H.264 MP4
    execFileSync(
      "ffmpeg",
      [
        "-y",
        "-i",
        OUT_FULL_MP4,
        "-filter:v",
        `setpts=30.0/${dur}*PTS,fps=30`,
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
        OUT_30S_MP4,
      ],
      { stdio: "inherit" }
    );

    // 30.0-second 2-pass palette-optimized GIF (1040px wide, 12 fps)
    execFileSync(
      "ffmpeg",
      [
        "-y",
        "-i",
        OUT_30S_MP4,
        "-vf",
        "fps=12,scale=1040:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle",
        "-loop",
        "0",
        OUT_30S_GIF,
      ],
      { stdio: "inherit" }
    );

    const mp4Stat = fs.statSync(OUT_30S_MP4);
    const gifStat = fs.statSync(OUT_30S_GIF);
    console.log(
      `\n=== FULL MATCH 30S READY ===\nMP4: ${OUT_30S_MP4} (${(mp4Stat.size / 1048576).toFixed(2)} MB)\nGIF: ${OUT_30S_GIF} (${(gifStat.size / 1048576).toFixed(2)} MB)`
    );
  } finally {
    if (context) await context.close().catch(() => {});
    if (browser) await browser.close().catch(() => {});
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
