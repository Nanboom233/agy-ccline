# Research: Local agy Binary Key Extraction and AES-GCM Feasibility

Date: 2026-12-04.
Host: macOS arm64 (Apple M6, 16 GiB memory).
Source: Read-only binary analysis and synthetic benchmarks by worker `codex-pb-adapt`.
Security note: No key bytes, hashes, or decrypted user content appear in this file.

## Summary

Both `agy 1.5.20` and `agy 1.5.23` embed the same 32-byte printable-ASCII key in `__TEXT,__rodata`.
All six `proto_saver.WithEncryptionKey` construction sites in `1.5.23` reference that same virtual address.
Mach-O `LC_SYMTAB` contains import symbols only, so extraction must read Go `0xfffffff1` pclntab metadata.
Seek-based full discovery on `1.5.23` reads 41.99 MB with a 18.68 ms warm median.
Reading from a cached function and key offset reduces that cost to 5.6 KB and a 0.066 ms warm median.
RustCrypto `aes-gcm` `0.11.1` provides a safe API with hardware acceleration and fits the Rust 1.89 MSRV.

## 1. Key Embedding and Reference Sites

| Property | `agy 1.5.20` | `agy 1.5.23` |
| --- | --- | --- |
| Binary size (bytes) | 229,837,584 | 234,095,040 |
| `language_server.setUpTrajectorySaver` VA | `0x102fd8510` | `0x10313fac0` |
| Function size (bytes) | 1,168 | 1,168 |
| Key data VA (`__TEXT,__rodata`) | `0x103d75b25` | `0x103ed968a` |
| Key file offset (bytes) | 64,445,221 | 65,902,218 |
| Option closure VA | `0x102568e90` | `0x102670570` |

In-memory comparison between `1.5.20` and `1.5.23` confirmed `same_bytes: true` and `all_printable_ascii: true`.
Inside `setUpTrajectorySaver`, ARM64 code allocates `[32]uint8` via `runtime.mallocgcSmallNoScanSC4`, loads the rodata address with `ADRP + ADD`, copies 32 bytes with `LDP q0, q1` and `STP q0, q1`, and passes a length-32 slice to `WithEncryptionKey`.
No hex decoding, base64 decoding, or key derivation occurs.

Seven references in `1.5.23` load that same key VA across six `WithEncryptionKey` sites and one direct `loadTrajectoryFromPath` AES-GCM path:

- `language_server.setUpTrajectorySaver` (`conversations`)
- `language_server.setUpImplicitTrajectorySaver` (`implicit`)
- `jetbox_summaries_store.New` (hub CLI conversation reader)
- `backend.(*ServerBackend).fallbackGetConversationDetail`
- `backend.(*ServerBackend).loadSummaryFromFile`
- `entrypoints.loadTrajectoryFromPath` (option site plus direct AES-GCM path)

Root summary files (`jetbox_summaries_proto.pb` and `agyhub_summaries_proto.pb`) write plaintext protobuf through `AtomicWrite` without `DiskSaver` encryption.

## 2. Go Metadata Lookup and Position-Cache Performance

In `1.5.23`, `LC_SYMTAB` holds 528 import symbols and zero defined symbols.
The Go metadata section `__TEXT,__lrodata_gopcln` spans 82,195,567 bytes (file offset `79,346,560`) and uses magic `0xfffffff1` (Go 1.20+ pclntab, 72-byte header, `nfunc = 200,612`, `textStart = 0`, `funcnametab = 23,597,360` bytes).
Because `functab` stores `(entryOff, funcOff)` pairs and `_func.nameOff` is non-monotonic (1,117 decreases), binary search by `nameOff` is invalid.

Seek-based lookup steps:

1. Parse Mach-O header and load commands to find `__TEXT,__text`, `__TEXT,__rodata`, and `__TEXT,__lrodata_gopcln`.
2. Read the 72-byte pclntab header and search `funcnametab` for the exact NUL-terminated target function name.
3. Read `functab` (`nfunc * 8 + 4` bytes) and scan `_func` records in 1 MiB chunks for the matching `nameOff`, validating against `functab`.
4. Read the target function bytes (`1,168` bytes), decode the `ADRP + ADD` and `LDP/STP` pattern, and read 32 bytes at the resolved `__rodata` file offset.

Measured warm-cache Python timings (10 runs each, file open through close):

| Mode | Version | Bytes read | Read calls | Min (ms) | Median (ms) | p95 (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Full seek discovery | `1.5.23` | 41,985,184 | 23 | 16.67 | 18.68 | 33.90 |
| Full seek discovery | `1.5.20` | 41,408,448 | 23 | 14.96 | 16.25 | 23.23 |
| Known function position | `1.5.23` | 5,632 | 4 | 0.041 | 0.066 | 0.267 |
| Known function position | `1.5.20` | 5,632 | 4 | 0.041 | 0.044 | 0.128 |

Caching only binary fingerprint and position metadata (`path`, `size`, `mtime`, function offset, key offset) avoids storing key bytes on disk and reduces steady-state extraction to under 0.1 ms warm.
True cold-cache timing remains unmeasured.

## 3. Executable Discovery and Cross-Platform Limits

`StatusLineRunner.run` passes `syscall.Environ` directly and exports no self-path environment variable (`AGY_BIN`, `AGY_EXECUTABLE`, and `AGY_BINARY_PATH` do not appear in the binary).
On Unix, `agy` invokes `sh -c <command>`, so a shell sits between `agy` and `agy-ccline`.
Native ancestor-process lookup APIs (`libproc` on macOS, Win32 `QueryFullProcessImageNameW` on Windows) require FFI or helper commands, while `agy-ccline` forbids `unsafe` code in its own crate.
An explicit override env var plus `PATH` lookup (and default `~/.local/bin/agy` fallback) works safely across platforms without `unsafe`, though it finds the installed binary rather than an unlinked older process binary.

Cross-platform binary container status:

| Platform | Container and metadata path | Verification status |
| --- | --- | --- |
| macOS ARM64 | Mach-O `__TEXT,__lrodata_gopcln` + ARM64 `ADRP+ADD` + `LDP/STP` | Verified on `1.5.20` and `1.5.23` |
| Linux ELF | `.gopclntab` or `.data.rel.ro.gopclntab` + arch-specific copy decoder | Unverified (no ELF `agy` binary on host) |
| Windows PE | `runtime.pclntab` symbols or bounded validated magic scan + x86-64 decoder | Unverified (no PE `agy` binary on host) |

On x86-64, Go can lower a 32-byte copy either to RIP-relative `MOVUPS`/`MOVDQU` loads or to immediate `MOVQ` stores.
No x86-64 `agy` binary was available to confirm which lowering occurs.

## 4. Payload Sizes, AES-GCM Dependency, and Latency Budget

Read-only SQLite blob aggregates across 972 CLI databases establish realistic uncompressed trajectory payload bounds:

| Rank | DB size (bytes) | Step payload + metadata (bytes) | Generator metadata (bytes) | Total payload (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Median (487) | 2,752,512 | 1,120,114 | 779,296 | 1.94 |
| p95 (924) | 35,848,192 | 17,655,039 | 16,932,638 | 33.10 |
| Max (972) | 458,653,696 | 229,036,189 | 228,949,310 | 436.88 |

Synthetic PyCryptodome software AES-256-GCM decryption benchmarks on ARM64 (no hardware AES handle):

- 3 MiB: 21.92 ms median (136.9 MiB/s)
- 34 MiB: 248.89 ms median (136.6 MiB/s)
- 436.88 MiB: 3,749.62 ms median (116.5 MiB/s, close to `agy`'s 5-second statusline timeout)

Dependency trade-off:

- `Cargo.toml` currently permits only `serde_json` and `rusqlite`, and the local Cargo cache lacks `aes-gcm`, `ghash`, `polyval`, and `aead`.
- RustCrypto `aes-gcm` `0.11.1` (`default-features = false, features = ["aes"]`) supports Rust 1.85+ (compatible with `rust-version = "1.89"`), exposes a safe in-place detached decryption API, and enables x86 AES-NI and ARMv8 AES/PMULL acceleration.
- Handwritten safe Rust AES-256-GCM avoids new crates but risks timing bugs, lacks hardware acceleration, and can stall or time out on 30+ MiB files.
- Full GCM authentication requires reading and authenticating the entire file before trusting plaintext, so large `.pb` files need an explicit size bound.
