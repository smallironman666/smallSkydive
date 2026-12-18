# Architecture

## Scope

smallSkydive is the **Computer Use layer** of a router-first agent workflow:

```
API / MCP (business systems)  >  CLI (files, playwright-cli)  >  Computer Use (smallSkydive)
```

It is a **single Rust binary** (`smalldive`) that speaks MCP over stdio and drives macOS apps through Accessibility, screen capture and CGEvent. Browsers are a first-class target.

## Modules

| Module | Responsibility |
|---|---|
| `src/config.rs` | TOML config (`~/.config/smallskydive/config.toml`), defaults, browser list, deny list |
| `src/protocol.rs` | `Label`, `WindowInfo`, `Observation` wire types |
| `src/router.rs` | L0 deterministic command grammar; L1 label matching (exact / containment / word subset) with unique-best rule |
| `src/policy.rs` | Safety gate: denied apps, dangerous text, risky-word floor, allow-list |
| `src/macos.rs` | FFI backend: AX tree, `screencapture`, `CGEventPostToPid` / HID `CGEventPost`, keyboard, scroll, permissions, app → PID via `lsappinfo` |
| `src/decider.rs` | L2 grounding: OpenAI-compatible call to Ollama (`qwen3-vl:4b`) via curl + temp JSON file; strict JSON parsing |
| `src/backend.rs` | Observation cache (keyed by app, retains AX elements), `observe` / `act` / `locate` / `run_task` / `status` |
| `src/mcp.rs` | Minimal MCP JSON-RPC loop (line-delimited stdio): `initialize`, `tools/list`, `tools/call`, `ping` |
| `src/main.rs` | CLI: `doctor`, `mcp`, `status` |

## Observation model

`observe(app)` resolves the app PID with `lsappinfo` and walks the app's first window through the Accessibility API. Each element becomes an indexed `Label`:

```
0 AXWindow "MyProjects" (557,162,940,652)
1 AXSplitGroup "" (557,162,940,652)
...
```

Limits: `MAX_NODES = 1200`, `MAX_DEPTH = 24`, `MAX_CHILDREN = 80`. Every retained `AXUIElementRef` is `CFRetain`-ed and released when the next `observe` replaces the cache. Element indices are therefore valid **only until the next `observe` of the same app**.

The AX tree is requested with `AXEnhancedUserInterface` / `AXManualAccessibility` set to true (best effort), which is what Chromium/Electron apps need before their web content appears.

## Layered decision router

| Layer | Latency | Mechanism |
|---|---|---|
| L0 deterministic | < 5 ms | `router::parse_command`: `open`, `click "label"`, `key`, `type`, `scroll`, `wait` |
| L1 labels | 10–100 ms | `router::match_label` over AX labels (exact 1.0, containment 0.8, word-subset 0.76; ties → None) |
| L2 vision | 0.1–1 s | `decider::vision_locate` → Ollama `qwen3-vl:4b`, normalized 0–1000 point + confidence gate |
| L3 local loop | sub-second | `run_task` local multi-step loop (M2) |
| L4 planner | seconds+ | returns `needs_planner` to the MCP caller (Claude Code) |

## Executor

- **AX first**: `AXPress` on the indexed element.
- **Fallback**: click at the element centre with CGEvent (`CGEventPostToPid` background / `CGEventPost(kCGHIDEventTap)` active mode).
- **Browsers**: default `browser_input_mode = "active"`. Chromium often ignores synthetic background events, so the executor focuses the target window (`System Events` `frontmost`) and posts real HID events; the pointer moves. Native apps stay background-first.
- **Typing**: `CGEventKeyboardSetUnicodeString` (UTF-16, full Unicode) with key down/up.
- **Keys**: US keycode table + flags (`cmd`, `shift`, `alt`, `ctrl`).
- **Scroll**: `CGEventCreateScrollWheelEvent` line units (positive = up).
- **Waits**: `ms`, `ax_contains`, `ax_absent`, `screen_changed` (PNG byte compare) — polled every 100–150 ms.

## Coordinate spaces

- AX `AXPosition` / `AXSize` are global **points** (top-left origin).
- `screencapture` PNG is in **pixels** (Retina 2×). L2 returns normalized 0–1000 coordinates; `main_display_points()` converts them with `CGDisplayBounds` to global points.
- Clicks use global points.

## Browser support

- **Allowed by default**: Chrome, Safari, Firefox, Edge, Brave, Arc, Opera, Vivaldi, Chromium.
- **Chromium AX**: enable via `AXEnhancedUserInterface` / `AXManualAccessibility`; trees are large so the node caps matter.
- **Tabs/windows**: `observe` returns the first window; tab switching is done with `key` steps (`cmd+1..9`, `cmd+t`, `cmd+l` for the address bar). Window selection is on the M2 list.
- **Settle**: `wait {until: {screen_changed}}` or a small `ms` pause after navigation.

## Concurrency

The MCP server is a single-threaded stdio loop: requests are processed sequentially, which removes races on the AX cache and the screen. Per-app lanes are planned for M2.

## Configuration

See README. Paths:

- config: `~/.config/smallskydive/config.toml`
- state: `~/Library/Application Support/smallskydive`

## Error codes

`permission`, `not_found`, `stale_observation`, `app_not_running`, `needs_confirmation`, `needs_planner`, `timeout`, `invalid_args`.
