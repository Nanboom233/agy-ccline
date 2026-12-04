# Research: Pre-Implementation Encrypted .pb Performance Benchmark

Date: 2026-12-04.
Host: macOS 27.0.1 ARM64 (Apple M6, 16 GiB RAM), `rustc 1.99.0`, offline `aes 0.8.4` (`Aes256Enc`, `#![forbid(unsafe_code)]`, release profile `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`).
Source: Isolated `/tmp` prototype benchmark by worker `codex-pb-adapt`.
Security note: Synthetic random 32-byte key encrypted all `.pb` fixtures in `agy`'s exact AES-256-GCM layout (`nonce12 || ciphertext || tag16`, no AAD, no compression). No real key bytes or hashes appear in output or reports.

## Summary

Pre-implementation Rust `--release` benchmarks confirm that AES-256-CTR partial seeking combined with parsed-step caching makes even 437 MiB encrypted `.pb` files fast and memory-bounded:

- **Partial seek vs full decrypt (default `aes 0.8.4` software backend)**:
  - `2 MiB` (58 steps): `7.38 ms` E2E p50 (`5.28 ms` in-process, `2.31 MiB` peak RSS, `516 KB` read) vs `10.70 ms` full CTR (`-75.4%` I/O, `-44.4%` RSS).
  - `34 MiB` (140 steps): `13.98 ms` E2E p50 (`11.78 ms` in-process, `2.52 MiB` peak RSS, `1.16 MiB` read) vs `152.50 ms` full CTR (`10.9x` faster, `-96.6%` I/O, `-93.1%` RSS).
  - `437 MiB` (24 steps): `4.28 ms` E2E p50 (`2.43 ms` in-process, `2.22 MiB` peak RSS, `221 KB` read) vs `1,951.36 ms` full CTR (`456x` faster, `-99.95%` I/O, `-99.5%` RSS).
- **Warm `.pb` parsed-step cache hit**: `1.68` / `1.71` / `1.76 ms` E2E p50 (`0.023` to `0.053 ms` in-process, `2.19` to `2.44 MiB` RSS), faster than SQLite `.db` baseline (`2.34` to `2.65 ms` E2E p50, `3.50` to `5.55 MiB` RSS).
- **Real `agy 1.5.23` key extraction**: `36.51 ms` E2E p50 cold miss (`41.99 MB`, 23 reads) vs `1.54 ms` E2E p50 (`0.008 ms` in-process, `177 B`, 1 read) warm cache hit.
- **Release binary size cost of `Aes256Enc`**: `+4,032 B` (`+3.94 KiB`) in `__text` (`+48 B` stripped file delta after Mach-O alignment).

## 1. Benchmark Matrix (Default `aes 0.8.4`, 2 Warmups + 20 Timed Runs)

All latencies are milliseconds. Peak RSS is the 22-run batch maximum via `/usr/bin/time -l`. Operating-system page cache remained warm.

| Mode | Input | E2E min | E2E p50 | E2E p95 | E2E mean | In-process p50 | Peak RSS (KiB) | Bytes read | Read calls |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| partial (miss) | 2 MiB | 7.11 | 7.38 | 8.13 | 7.48 | 5.28 | 2,368 | 516,124 | 65 |
| `.pb` cache (hit) | 2 MiB | 1.57 | 1.68 | 2.08 | 1.72 | 0.027 | 2,288 | 5,794 JSON | `fs::read` |
| full CTR | 2 MiB | 10.42 | 10.70 | 11.11 | 10.72 | 8.75 | 4,256 | 2,097,180 | 3 |
| SQLite `.db` | 2 MiB | 2.16 | 2.34 | 2.92 | 2.46 | 0.107 | 5,680 | mmap | mmap |
| partial (miss) | 34 MiB | 13.58 | 13.98 | 14.53 | 14.11 | 11.78 | 2,576 | 1,212,444 | 150 |
| `.pb` cache (hit) | 34 MiB | 1.59 | 1.71 | 2.06 | 1.79 | 0.053 | 2,496 | 13,865 JSON | `fs::read` |
| full CTR | 34 MiB | 151.67 | 152.50 | 153.85 | 152.60 | 148.37 | 37,120 | 35,651,612 | 3 |
| SQLite `.db` | 34 MiB | 2.37 | 2.65 | 3.31 | 2.74 | 0.140 | 5,440 | mmap | mmap |
| partial (miss) | 437 MiB | 4.03 | 4.28 | 4.88 | 4.37 | 2.43 | 2,272 | 221,212 | 29 |
| `.pb` cache (hit) | 437 MiB | 1.48 | 1.76 | 2.36 | 1.77 | 0.023 | 2,240 | 2,496 JSON | `fs::read` |
| full CTR | 437 MiB | 1,930.43 | 1,951.36 | 2,019.66 | 1,961.55 | 1,927.43 | 449,568 | 458,227,740 | 3 |
| SQLite `.db` | 437 MiB | 2.31 | 2.63 | 3.05 | 2.70 | 0.160 | 3,584 | mmap | mmap |
| key-miss | real `agy` | 34.47 | 36.51 | 39.33 | 36.47 | 34.98 | 28,784 | 41,985,180 | 23 |
| key-hit | real `agy` | 1.43 | 1.54 | 1.90 | 1.62 | 0.008 | 2,016 | 177 | 1 |

## 2. Optional `RUSTFLAGS="--cfg aes_armv8"` Observations

`aes 0.8.4` defaults to software AES on ARM64 without `--cfg aes_armv8`.
Enabling `--cfg aes_armv8` reduced 437 MiB full CTR in-process p50 from `1,927.43 ms` to `366.36 ms`, and reduced 34 MiB partial seek in-process p50 from `11.78 ms` to `8.04 ms` (`+384 B` in `__text`).
Even without `--cfg aes_armv8`, default partial seek stays under `14 ms` E2E p50 across all three tiers.

## 3. Correctness, Validation, and Design Takeaways

- Partial seek, parsed-step cache, full CTR, and SQLite returned identical step counts, token totals, timestamps, context categories, and final metrics on all three non-empty fixtures.
- Nested `Step.f6` `subtrajectory` tokens were ignored cleanly.
- Decoded-step cache refolded against shifted `now_ms` (`+2,500 ms` shift yielded exact `+2,500 ms` `live_age_ms`).
- Valid 28-byte empty `J_0` passed, 1-bit flipped 28-byte tag failed, wrong random key on 2 MiB failed, zero field tag failed, trailing byte failed, and wrong wire type on known field failed.
- Confirmed trade-off: modifying ciphertext inside a skipped payload or modifying the non-empty GCM tag was accepted by CTR partial seek and rejected by full GCM authentication.
- **Concrete optimization uncovered**: Eagerly decrypting an 8 KiB read-ahead buffer on each step jump caused the 140-step 34 MiB fixture to read and decrypt `1.21 MB` for only `220 KB` of step metadata. Using `Aes256Enc` (encrypt-only) with a smaller header buffer (`1 KiB`) or lazy per-slice decryption cuts partial-seek work further.

## 4. Caveats

- Real-key cache timing used a masked 32-byte surrogate in `/tmp` so raw real-key bytes were never written to disk during research.
- Temporary workspace `/tmp/agy-pb-bench-70460` was moved to `/Users/minami/.Trash/agy-pb-bench-70460` (`1,187,268 KiB`, ~`1.13 GiB`) due to the environment's no-permanent-deletion hook.
- Repository working tree stayed untouched outside `.trellis/tasks/12-04-adapt-agy-pb-writes/`.
