# Research: Official Gemini & Claude API Token Pricing (2026-12-02)

Date: 2026-12-02
Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## Primary Sources
- Google Gemini Developer API Pricing (fetched directly): `https://ai.google.dev/gemini-api/docs/pricing`
- Anthropic Claude API Pricing: `https://claude.com/platform/api`, `https://docs.claude.com/en/docs/about-claude/pricing`
- Host evidence: `agy 1.5.20` omits `cost.total_usd` in `50/50` inspected Gemini subscription sessions (`STATIC_CREDIT` pricing type); `@owloops/claude-powerline v1.34.0` `dist/index.mjs` bypasses `pricing.json` completely in both `session` and `today` whenever JSONL entries carry numeric `costUSD`.

## Official Standard Paid-Tier Rates (USD per 1M tokens)

| Model Match Pattern (ASCII lowercase) | Input | Output | Cache Read | Cache Write (5m) | Long-Context Split |
|---|---:|---:|---:|---:|---|
| `gemini-4-carbon` / `gemini 4 carbon` | `$4.00` | `$20.00` | `$0.20` | `$0.00` (implicit) | — (effective 2026-12-01) |
| `gemini-4-argon` / `gemini 4 argon` | `$4.00` | `$20.00` | `$0.20` | `$0.00` (implicit) | — (effective 2026-12-01) |
| `gemini-4-neon` / `gemini 4 neon` | `$3.00` | `$15.00` | `$0.15` | `$0.00` (implicit) | — |
| `gemini-4-hydrogen` / `gemini 4 hydrogen` | `$1.50` | `$7.50` | `$0.075` | `$0.00` (implicit) | — |
| `gemini-3.8-flash` / `gemini 3.8 flash` / `gemini-3.6-flash` / `gemini 3.6 flash` | `$0.75` | `$3.75` | `$0.075` | `$0.00` | — (through 2026-12-31) |
| `gemini-3.5-flash-lite` / `gemini 3.5 flash-lite` / `gemini 3.5 flash lite` | `$0.30` | `$2.50` | `$0.03` | `$0.00` | — |
| `gemini-3.1-pro` / `gemini 3.1 pro` | `$2.00` | `$12.00` | `$0.20` | `$0.00` | `>200k` prompt: `$4.00 / $18.00 / $0.40` |
| `gemini-3-flash` / `gemini 3 flash` | `$0.50` | `$3.00` | `$0.05` | `$0.00` | — |
| `gemini-2.5-pro` / `gemini 2.5 pro` | `$1.25` | `$10.00` | `$0.125` | `$0.00` | `>200k` prompt: `$2.50 / $15.00 / $0.25` |
| `gemini-2.5-flash` / `gemini 2.5 flash` | `$0.30` | `$2.50` | `$0.03` | `$0.00` | — |
| `claude-opus-5-5` / `claude opus 5.5` / `claude-opus-5.5` | `$4.00` | `$20.00` | `$0.20` | `$5.00` | — |
| `claude-sonnet-5-5` / `claude sonnet 5.5` / `claude-sonnet-5.5` | `$2.00` | `$10.00` | `$0.10` | `$2.50` | — |
| `claude-haiku-5-5` / `claude haiku 5.5` / `claude-haiku-5.5` | `$0.10` | `$0.50` | `$0.01` | `$0.125` | `>100k` prompt: `$0.50 / $2.50 / $0.05 / $0.625` |
| Legacy Claude fallback (`claude-opus-4` / `claude opus 4`) | `$15.00` | `$75.00` | `$1.50` | `$18.75` | — |
| Legacy Claude fallback (`claude-sonnet-4` / `claude sonnet 4`) | `$3.00` | `$15.00` | `$0.30` | `$3.75` | — |
| Legacy Claude fallback (`claude-haiku-4` / `claude haiku 4`) | `$1.00` | `$5.00` | `$0.10` | `$1.25` | — |

## Cost Attribution Rules
1. When upstream provides valid finite `cost.total_cost_usd` (or `cost.total_usd`): preserve it untouched on stdin JSON; emit `costUSD: 0.0` on Line 1 (if present) and `costUSD: upstream_total` on Line 2 so downstream tools never double-price Line 1.
2. When upstream omits `cost.total_cost_usd` / `cost.total_usd`:
   - Match normalized model label (`model.id` then `model.display_name`, stripping punctuation/separators to lowercase words/tokens) against the official table above.
   - If matched and token counts are nonzero: compute `prior_cost_usd` for Line 1 (from prior turn counts) and `latest_cost_usd` for Line 2 (from latest turn counts, applying long-context split based on `latest_prompt = latest_input + latest_cached + latest_cache_write`), emit exact `costUSD` on each line, and backfill `cost.total_cost_usd = prior_cost_usd + latest_cost_usd` on stdin JSON.
   - If model is unrecognized: emit neither `cost.total_cost_usd` nor `costUSD` (do not fabricate unknown model prices).
3. Known boundary: DB steps do not carry per-step model strings in `src/db.rs`, so session cost uses the active stdin model's official rate; multi-day sessions place Line 1 on `first_step_ms` and Line 2 on `last_step_ms`.
