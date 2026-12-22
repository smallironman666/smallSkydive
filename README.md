# smallSkydive

[English](README.md) | [简体中文](README.zh-CN.md)

**A small, local-first, MCP-native computer-use sidecar for coding agents, with a layered decision router.**

`smalldive` is the **Computer Use layer** of a router-first workflow (structured API → CLI → GUI). It gives Claude Code, Codex or Cursor eyes and hands on macOS — and **browsers are a first-class target**. No account, no telemetry, local Ollama, a single Rust binary.

> Status: **v0.1.0 alpha**. M0 is implemented and checked on macOS 26 / Apple Silicon; M1 (background executor, `run_task`, browser polish) is in progress. See [Roadmap](#roadmap).

## Why smallSkydive?

- **Router-first** — with an API, use the API; with a CLI, use the CLI (`playwright-cli` for web flows); smallSkydive handles the GUI last mile.
- **Browser-first-class** — Chrome, Safari, Firefox, Edge, Brave, Arc, Opera, Vivaldi and Chromium are allowed by default. Password managers and terminals stay denied.
- **One MCP call per intent** — `observe` / `act` / `locate` / `run_task` / `stop` / `status` instead of one model turn per click.
- **Layered decision router** — deterministic rules (ms) → accessibility/OCR labels → local vision (Ollama `qwen3-vl:4b`) → local loop → the caller.
- **Local-first** — keys stay in env, screenshots go only to the local model endpoint, traces stay on disk.
- **Safety gate** — hard deny for dangerous text and denied apps, risky-word floor, confirmation for high-risk steps, dry-run by default.

## Architecture

```
你的自然语言 / coding agent (Claude Code, Codex, Cursor)
                     │  MCP (stdio JSON-RPC)
                     ▼
            smallSkydive (Rust, single binary)
   ┌──────────────┬──────────────┬──────────────┐
   │   mcp/       │   router/    │  safety/     │
   │ observe/act  │ L0 → L1 → L2 │ deny/confirm │
   └──────┬───────┴──────┬───────┴──────┬───────┘
          ▼              ▼              ▼
   perception         decider        executor
   AX tree            Ollama         AXPress
   screencapture      qwen3-vl:4b    CGEventPostToPid (background)
   change gate        logprob gate   CGEventPost HID (browser active mode)
          └──────────────┴──────────────┘
                         ▼
                 macOS Accessibility · CoreGraphics · ScreenCaptureKit / screencapture
```

Layered decision router:

```
用户指令
  ↓
大模型任务规划（Claude Code）
  ↓
L0 确定性规则         < 5 ms     open app/url, key, type, scroll, exact AX label
L1 本地感知定位       10-100 ms  AX tree + Apple Vision OCR labels
L2 本地视觉定位       0.1-1 s    Ollama qwen3-vl:4b, confidence gate
L3 本地多模态         亚秒-秒级   change-gated frames + local VLM
L4 复杂大模型推理     秒级以上  → returns needs_planner to the caller
  ↓
本地执行器（AX action + window-targeted CGEvent; per-app lanes）
```

## Install

Requirements: macOS 14+, Apple Silicon, Rust 1.76+ (tested with 1.99), Screen Recording + Accessibility permissions.

```bash
cargo build --release
install -m 755 target/release/smalldive ~/.local/bin/smalldive
smalldive doctor
```

For L2 visual grounding, run [Ollama](https://ollama.com) locally:

```bash
ollama pull qwen3-vl:4b     # 3.3 GB; about 5–6 GB RAM at short context
```

## Wire into Claude Code

```bash
claude mcp add smallskydive -- smalldive mcp
```

Then ask Claude to use `observe` / `act` on an app. Example flows:

```jsonc
// observe: returns an indexed AX tree + labels (+ optional screenshot)
{"app": "com.google.Chrome", "screenshot": false}

// act: one call carries the whole intent; dry_run defaults to true
{"app": "com.google.Chrome",
 "steps": [{"click": {"target": "Sign in"}}, {"wait": {"ms": 400}},
           {"type": "hello@example.com"}, {"key": "Tab"}],
 "dry_run": false}
```

### Tools

| Tool | Purpose |
|---|---|
| `observe {app, screenshot?, ocr?, include_ax?}` | Labels (with element indices); optional base64 PNG; `include_ax=true` adds the plain-text AX tree |
| `act {app, steps, dry_run=true, confirm=false}` | click (index / `[x,y]` / `{"target": "..."}`), double_click, right_click, type, key, scroll, wait (`ms` or `until: {ax_contains|ax_absent|screen_changed}`). Target steps work without a prior `observe` — the tree is read automatically |
| `locate {app, target}` | L1 label match, then L2 local-vision grounding |
| `run_task {app, goal, max_steps?, budget_ms?}` | One intent: L0 rules → L1 labels → L3 local multimodal loop (screenshot + labels → `qwen3-vl:4b` picks one action per step) |
| `watch {duration_ms?, interval_ms?}` | Change-gated screen frame stream: samples, change count, change timestamps |
| `stop {}` | Stop current work |
| `status {}` | Permissions, model config, cached observations |

Error codes: `permission`, `not_found`, `stale_observation`, `app_not_running`, `needs_confirmation`, `needs_planner`, `timeout`, `invalid_args`.

`run_task` writes a local JSONL trace per call (default `~/Library/Application Support/smallskydive/traces/trace-<ms>.jsonl`) and returns its path as `trace`. The trace records the goal and route, each observation, the screenshot file name, the prompt sent to the model and its reply, the parsed action, the policy verdict and the execution result. Replay it with:

```bash
smalldive replay "$HOME/Library/Application Support/smallskydive/traces/trace-1234.jsonl"          # re-parse replies + re-check policy
smalldive replay "$HOME/Library/Application Support/smallskydive/traces/trace-1234.jsonl" --live   # also re-execute the recorded steps
```

## Configuration

`~/.config/smallskydive/config.toml` (all fields optional):

```toml
[model]
base_url = "http://127.0.0.1:11434/v1"   # OpenAI-compatible, loopback by default
vision_model = "qwen3-vl:4b"
timeout_ms = 20000
# api_key_env = "OPENAI_API_KEY"          # optional: a cloud OpenAI-compatible endpoint

[router]
label_min_score = 0.8
vision_min_confidence = 0.7
max_steps = 10
dual_check = true                        # L3: a second model call reviews each action; it can only veto

[policy]
browser_input_mode = "active"            # browsers: real HID events after focusing the window
# deny_apps = ["com.apple.keychainaccess", "com.apple.Terminal", ...]
# allow_apps = []                         # optional allow-list; empty = all non-denied apps

[traces]
enabled = true                           # one local JSONL trace per run_task
# dir = "/path/to/traces"                # default: $HOME/Library/Application Support/smallskydive/traces
```

## Permissions

1. **System Settings → Privacy & Security → Screen Recording** — the app that launches `smalldive` (Terminal/iTerm), or the `smallSkydive.app` bundle.
2. **System Settings → Privacy & Security → Accessibility** — same app; needed for the AX tree and control.
3. Input Monitoring is only needed for the global Esc×2 kill switch (planned).

Run `smalldive doctor` to check. After granting a permission, quit and reopen Terminal and run it again.

## Safety & privacy

- **Default dry-run** (`act` defaults to `dry_run: true`); pass `dry_run: false` to actually execute.
- **Denied apps** by default: password managers, terminals, System Settings, login window. Browsers are allowed.
- **Deny list for text** that looks like destructive shell commands; **risky words** on a click target or typed text (`send`, `delete`, `pay`, `发送`, `删除`, …) require `confirm: true` after the user approves.
- **Screen content is untrusted data** — it can never change the policy or widen the target.
- **No telemetry**; traces are written locally only. No cloud model by default.
- Read [docs/SECURITY.md](docs/SECURITY.md) before running on a shared machine.

## Roadmap

| Milestone | Contents | Status |
|---|---|---|
| **M0** | `doctor`; MCP stdio `observe` / `act` (click/type/key/scroll/wait); AX tree; safety gate; dry-run default | ✅ v0.1.0 |
| **M1** | Background executor (AXPress + window-targeted CGEvent), per-app lanes, exact-label fast path, OCR fallback, `locate` (L1+L2), `run_task` | 🚧 in progress |
| **M2** | Change-gated frames ✅, trace/replay ✅, L3 local multimodal loop ✅, dual-check ✅; browser polish (Chromium AX enable, tabs/windows) | 🚧 in progress |
| **M3** | Optional voice/hotkeys, Windows, signed releases, Homebrew tap | ⏳ |

## Testing & benchmarks

- `cargo test` covers router, policy, MCP, config, trace/replay and the vision-response parser.
- `docs/TESTING.md` lays out the layered benchmark plan: **pytest + a self-built GUI benchmark harness** (L0 micro, L1 GUI atoms, L2 grounding, L3 workflows, L4 OSWorld), fixed seeds and regression gates.

## 中文速览

完整中文说明见 [README.zh-CN.md](README.zh-CN.md)。

## Design inspiration

Clean-room reimplementation. We studied the architecture and trade-offs of these open-source projects and wrote this code from scratch; no source code was copied.

- Anil-matcha/open-skydive (MIT) — change-gated capture, line-by-line commands, safety gate
- Valen-Team/open-skydive (Apache-2.0) — dual-brain verification, full-duplex interaction
- Mars-CRM-Agent/OpenSkydive (MIT) — observe/act MCP shape, background AX executor, per-app lanes
- Rikinshah787/open-skydive (MIT/Apache-2.0) — layered engines, checked clicks
- nafisfaysal/OpenSkydive (MIT) — exact-label fast path
- EschatiaLabs/localdive (Apache-2.0) — local decision-model ideas
- walidboulanouar/freefall — streaming command execution ideas

## License

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
