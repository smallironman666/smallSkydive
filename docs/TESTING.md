# Testing & benchmark plan

The goal is a reproducible benchmark system that explains **where time goes** and **catches regressions** — not only an end-to-end score.

## Current tests

- `cargo test` — unit tests for `router` (L0 grammar, L1 label matching), `policy` (deny / confirm / allow), `mcp` (initialize, tools/list, notifications, status), `config`, and the vision-response parser.
- Manual smoke: `smalldive doctor`, then `smalldive mcp` with an `observe` for `com.apple.finder` / `com.google.Chrome`.

## Layered benchmark pyramid (planned)

| Layer | Content | Tooling | Frequency |
|---|---|---|---|
| **L0** | per-module performance (capture, encode, change gate, model TTFT, parser, executor, safety gate) | `pytest-benchmark` / cargo benches | every change |
| **L1** | GUI atomic operations on local HTML + a SwiftUI fixture app (timed click, text input, scroll, drag, background mode) | self-built pytest harness | every change |
| **L2** | visual grounding: screenshot + instruction → coordinate | ScreenSpot-Pro adapter | model / vision changes |
| **L3** | multi-step workflows (login, forms, tabs, download, error recovery) | Playwright for environment setup + assertions only; native fixture app for macOS | daily |
| **L4** | general computer tasks | OSWorld (and later OSWorld 2.1) | release candidates |

Design rules:

- **Four independent parts**: runner, agent adapter, environment, evaluator. Playwright resets the web environment and asserts results; it must not perform the task for the agent.
- **Fixed seeds** for generated targets (e.g. `seed=42`) plus an unpublished seed set to avoid overfitting.
- **Interface under test**: the `smalldive` MCP tools (`observe` / `act` / `locate` / `run_task` / `stop`).
- **Telemetry**: one trace per task — `run_task` writes a local JSONL trace (`observe`, `screen.capture`, `model.request`, `model.response`, `action.parse`, `safety.check`, `action.execute`, `screen.verify`, `task.end`; see `docs/ARCHITECTURE.md`); `smalldive replay <trace.jsonl>` re-checks parsing and policy from it. SQLite roll-ups and OpenTelemetry spans are planned. Remote model internals (network/prefill/decode) are not measurable unless the provider reports them.
- **Regression gates** (initial): P50 +10 % max, P95 +15 % max, grounding accuracy −2 pp max, workflow success −2 pp max, memory +15 % max, dangerous-action interception all pass.

Planned directory:

```
benchmarks/
  runner/        # pytest driver
  adapters/      # smalldive (stdio MCP), osworld
  gui/           # HTML fixtures + macOS fixture app
  grounding/     # ScreenSpot-Pro adapter
  workflow/      # L3 workflows + evaluators
  datasets/      # fixed seeds
  telemetry/     # JSONL spans → SQLite
  reports/       # markdown / CSV reports
  baselines/     # historical baselines
```

See `benchmarks/README.md` for the scaffold and `benchmarks/gui/fixture.html` for the first L1 page.
