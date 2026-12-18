# benchmarks (scaffold)

This directory is the seed of the layered benchmark harness described in
`docs/TESTING.md`. The first runnable artefacts are:

- `gui/fixture.html` — a self-contained L1 page: fixed-seed random targets,
  buttons, a text field, a list to scroll, and a click log in `window.__log`.
- `smalldive_mcp_smoke.py` — a stdlib-only smoke script that speaks the
  stdio MCP protocol to `smalldive mcp` and exercises `initialize` /
  `tools/list` / `status` (safe in CI, no TCC permissions needed).

Next steps (M2): pytest runner, L1 RNG suite, ScreenSpot-Pro adapter,
OpenTelemetry JSONL spans, SQLite baseline store.
