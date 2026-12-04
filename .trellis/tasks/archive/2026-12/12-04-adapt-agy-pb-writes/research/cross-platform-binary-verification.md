# Research: Cross-Platform Real agy Binary Verification

Date: 2026-12-04.
Sources: Real `agy` binaries inspected read-only on macOS ARM64, remote Windows AMD64 (`nanboom_laptop`), and offline WSL Linux AMD64 (`nanboom_laptop`).
Security note: No key bytes, fragments, hashes, or decrypted user content appear in this file. Key equality used ephemeral random-nonce HMAC comparisons in memory.

## Summary

Real binaries verify extraction across all three operating systems:

- macOS ARM64 Mach-O (`1.5.20` and `1.5.23`)
- Windows AMD64 PE (`1.5.14` and `1.5.18`)
- Linux AMD64 ELF (offline Kali WSL `/home/nanboom233/.local/bin/agy`)

All five inspected binaries contain the exact same 32-byte printable-ASCII key.
Both AMD64 binaries (Windows PE and Linux ELF) use the identical RIP-relative `LEA` plus four `MOVUPS` copy sequence.
Linux ELF requires resolving `moduledata.text` through `.go.module` and `.rela.dyn` because its Go text base is `.text + 0x80` rather than `.text` start, and its `pclntab` resides in `.lrodata` rather than `.gopclntab`.

## 1. Inspected Binaries and Key Equality

| Platform | Binary | Version | Size (bytes) | Arch / Format | `same_key_as_macos_1_5_23` | `all_printable_ascii` |
| --- | --- | --- | ---: | --- | --- | --- |
| macOS | `/Users/minami/.local/bin/agy` | `1.5.23` | 234,095,040 | Thin Mach-O ARM64 | Baseline | true |
| macOS | `/Users/minami/.local/bin/agy.1796351340689168000.old` | `1.5.20` | 229,837,584 | Thin Mach-O ARM64 | true | true |
| Windows | `%LOCALAPPDATA%\agy\bin\agy.exe` | `1.5.18` | 245,461,240 | PE32+ AMD64 (`0x8664`) | true | true |
| Windows | `%LOCALAPPDATA%\agy\bin\agy.exe.bak` | `1.5.14` | 238,615,704 | PE32+ AMD64 (`0x8664`) | true | true |
| Linux | WSL `/home/nanboom233/.local/bin/agy` | Unexecuted | 273,240,776 | ELF64 PIE (`ET_DYN`) AMD64 | true | true |

Windows `agy.exe` `1.5.18` also hardcodes SQLite enabled (`mov byte ptr [rsp+0x10], 1` before `NewDefaultManager`).
On `nanboom_laptop`, `%USERPROFILE%\.gemini\antigravity-cli\conversations\` held 47 `.db` files and zero `.pb` files.
The desktop directory `%USERPROFILE%\.gemini\antigravity\conversations\` held 91 `.pb` files (473 bytes to 34.55 MB) and zero `.db` files.
No macOS x86-64, Linux ARM64, or Windows ARM64 `agy` binary existed on either host.

## 2. Verified Container Rules

All inspected binaries share Go `0xfffffff1` pclntab metadata (`pad = 0, 0`, `ptrsize = 8`, 72-byte header, `textStart = 0`, `nameOff` at `_func` offset 4, non-monotonic `nameOff` requiring linear `_func` scan).
Instruction quantum is `4` on ARM64 and `1` on AMD64.

| Container | Symbol table status | Verified `pclntab` location | VA to file offset | Actual Go text base |
| --- | --- | --- | --- | --- |
| Mach-O ARM64 | `LC_SYMTAB` imports only | `__TEXT,__lrodata_gopcln` | `sec.offset + VA - sec.addr` | `__TEXT,__text` VA (`0x100001180`) |
| PE32+ AMD64 | COFF symbols stripped (`0`) | Inside `.rdata` (1 unique 8-byte prefix `f1 ff ff ff 00 00 01 08`, vs 223 4-byte matches) | `PointerToRawData + (VA - ImageBase - VirtualAddress)` | `ImageBase + .text.VirtualAddress` (`0x140001000`) |
| ELF64 PIE AMD64 | `.symtab` stripped (`.dynsym` only) | Start of `.lrodata` (no `.gopclntab` section) | `sh_offset + VA - sh_addr` | `.go.module` `moduledata.text` via `.rela.dyn` `R_X86_64_RELATIVE` (`.text + 0x80` = `0x72a5080`) |

Container validation requirements:

- Reject truncated executables (for example, Windows `%LOCALAPPDATA%\agy\bin\.new` had 50.3 MB on disk while its section table required 227.5 MB).
- Validate that every mapped read range stays inside file-backed section bounds (excluding ELF `SHT_NOBITS` and PE zero-filled virtual tails).
- For PE scanning, inspect readable non-executable sections (`.rdata` first) with full 8-byte prefix validation plus header bounds and increasing table offsets.
- For ELF PIE (`ET_DYN`), resolve `.go.module` `moduledata` fields (`offset 0` = `pcHeader` VA, `offset 8` = `funcnametab` VA, `offset 160` = `minpc`, `offset 176` = `text`) through `.rela.dyn` `R_X86_64_RELATIVE` (type 8) before converting `entryOff`.

## 3. Verified Machine-Code Copy Patterns

In every inspected binary, all six `WithEncryptionKey` construction sites plus one direct `loadTrajectoryFromPath` AES-GCM site reference the same 32-byte key in read-only data (`__TEXT,__rodata`, `.rdata`, or `.rodata`).

### ARM64 (Verified on macOS `1.5.20` and `1.5.23`)

Inside `language_server.setUpTrajectorySaver` (`1,168` bytes):

1. Allocate `[32]uint8` (`runtime.mallocgcSmallNoScanSC4`).
2. Load key address with `ADRP + ADD` (signed 21-bit page displacement plus 12-bit addend).
3. Copy 32 bytes with `LDP q0, q1, [reg]` followed by `STP q0, q1, [dst]`.
4. Load the `proto_saver.WithEncryptionKey[go.shape.*uint8].func1` closure address with `ADRP + ADD`.

### AMD64 (Verified on Windows `1.5.14`/`1.5.18` and Linux ELF)

Inside `language_server.setUpTrajectorySaver` (`1,792` bytes):

1. Allocate `[32]uint8` (`runtime.mallocgcSmallNoScanSC4`).
2. Load key address with RIP-relative `LEA RDX, [RIP + disp32]` (`48 8d 15 <disp32>`, target = `lea_va + 7 + i32(disp32)`).
3. Copy 32 bytes with four `MOVUPS` instructions:
   - `44 0f 10 32` (`MOVUPS XMM14, [RDX]`)
   - `44 0f 11 30` (`MOVUPS [RAX], XMM14`)
   - `44 0f 10 72 10` (`MOVUPS XMM14, [RDX+16]`)
   - `44 0f 11 70 10` (`MOVUPS [RAX+16], XMM14`)
4. Load the `WithEncryptionKey` closure address immediately after with `48 8d 15 <disp32>` (target equals the resolved closure VA from `pclntab`).

Both decoders must validate that the closure address matches the resolved `WithEncryptionKey` closure VA and that the key address maps to 32 file-backed read-only bytes.

## 4. Measured Discovery Timings and Default Binary Paths

Python seek-prototype timings (10 warm runs each, excluding Python startup):

| Platform | Full discovery median (ms) | Bytes read | Known-position median (ms) | Notes |
| --- | ---: | ---: | ---: | --- |
| macOS ARM64 (`1.5.23`) | 18.68 | 41,985,184 | 0.066 | Warm OS page cache |
| Windows AMD64 (`1.5.18`) | 109.38 | 67,731,372 | 0.520 | Native disk, warm cache |
| Linux AMD64 (WSL ELF) | 324.62 | 65,565,022 | 0.265 | In-memory BytesIO, Python `.rela.dyn` loop |

Caching the extracted 32-byte key with `(path, size, mtime)` avoids all binary reads on steady-state statusline invocations.

Verified default executable discovery paths:

- Explicit override: optional environment variable (proposed `AGY_BIN`)
- `PATH` lookup: `agy` (Unix) or `agy.exe` (Windows)
- Platform fallback: `~/.local/bin/agy` (macOS and Linux) or `%LOCALAPPDATA%\agy\bin\agy.exe` (Windows)

## 5. Known Limits

- Native Linux filesystem extraction timings and the offline WSL binary's `agy` version string remain unmeasured because WSL stayed stopped.
- No macOS x86-64, Linux ARM64, or Windows ARM64 `agy` binary existed on either host.
- Real conversation `.pb` decryption and live mid-turn `.pb` flush timing remain untested on actual user files.
