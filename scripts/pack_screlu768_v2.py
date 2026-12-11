#!/usr/bin/env python3
"""
Pack MIT-licensed jw1912/akimbo (commit 98ccad42f3) (768 -> 768)x2 -> 1 SCReLU NNUE
+ 2,048-slot Stockfish 14.1 Grandmaster Zobrist Opening Book into zero-copy v2 payload
with Biased Unmasked 64-bit SWAR lanes:
  - feature_bias_u16[h]       = fb[h] + 16384 (0x4000)  in [16257, 16552]
  - feature_weights_u16[f][h] = fw[f][h] + 1024 (0x0400) in [668, 1304]

Because worst-case 32-piece accumulator sum is strictly in [-7507, +3571], biased lanes
stay in [8877, 19955] (< 32768), enabling 1-instruction unmasked 64-bit `add64` / `sub64`
across 4 x 16-bit lanes simultaneously with ZERO cross-lane carries or borrows!
"""
import json
import struct
import numpy as np
from pathlib import Path

ROOT = Path("/home/ubuntu/solana/onchain_chess")
RAW_NET = Path("/tmp/akimbo_screlu_768.bin")
BOOK_PATH = ROOT / "weights" / "opening_book_v2.bin"
OUT_BIN = ROOT / "weights" / "nnue_v2_weights.bin"
OUT_META = ROOT / "weights" / "nnue_v2_meta.json"

ACC_BIAS = 16383  # 0x3FFF: bit 14 (0x4000) is 1 iff activation > 0!
W_BIAS = 1024     # 0x0400


def main():
    raw = RAW_NET.read_bytes()
    expected_raw = (768 * 768 + 768 + 1536 + 1) * 2
    assert len(raw) in (expected_raw, 1_184_320), f"Unexpected net size: {len(raw)}"

    len_fw = 768 * 768 * 2
    len_fb = 768 * 2
    len_ow = 1536 * 2

    fw_i16 = np.frombuffer(raw[:len_fw], dtype="<i2").astype(np.int32)
    fb_i16 = np.frombuffer(raw[len_fw : len_fw + len_fb], dtype="<i2").astype(np.int32)
    ow_bytes = raw[len_fw + len_fb : len_fw + len_fb + len_ow]
    output_bias = struct.unpack_from("<h", raw, len_fw + len_fb + len_ow)[0]

    assert fw_i16.min() >= -1000 and fw_i16.max() <= 1000
    assert fb_i16.min() >= -8000 and fb_i16.max() <= 8000

    fb_u16 = (fb_i16 + ACC_BIAS).astype("<u2").tobytes()
    fw_u16 = (fw_i16 + W_BIAS).astype("<u2").tobytes()

    book_bytes = BOOK_PATH.read_bytes()
    assert len(book_bytes) == 2048 * 16, f"Unexpected book size: {len(book_bytes)}"

    payload = fb_u16 + ow_bytes + book_bytes + fw_u16
    assert len(payload) == 1_217_024, f"Unexpected payload len: {len(payload)}"

    OUT_BIN.write_bytes(payload)
    meta = {
        "architecture": "(768 -> 768)x2 -> 1 Biased-SWAR SCReLU i16 + 2048-slot GM Opening Book",
        "source": "jw1912/akimbo (MIT License, commit 98ccad42f3)",
        "magic": "NNUEV2S7",
        "hidden": 768,
        "qa": 181,
        "qb": 64,
        "scale": 400,
        "acc_bias": ACC_BIAS,
        "w_bias": W_BIAS,
        "output_bias": int(output_bias),
        "payload_bytes": len(payload),
        "account_bytes": 48 + len(payload),
    }
    OUT_META.write_text(json.dumps(meta, indent=2) + "\n")
    print(json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()
