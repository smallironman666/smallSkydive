# MCP Protocol

Transport: newline-delimited JSON-RPC 2.0 over stdio (`smalldive mcp`).
Methods: `initialize`, `tools/list`, `tools/call`, `ping`. Notifications (no `id`) get no reply.

## Tools

### `observe`

```json
{"app": "com.google.Chrome", "screenshot": false, "ocr": false, "include_ax": false}
```

`include_ax` defaults to `false`: the `ax` field (a plain-text copy of the tree) is omitted unless requested; `labels` always carries the element indices and bounds.

Returns:

```json
{
  "app": "com.google.Chrome",
  "pid": 1234,
  "window": {"title": "Example", "x": 0, "y": 0, "w": 1200, "h": 800},
  "ax": "0 AXWindow \"Example\" …\n1 AXButton \"Sign in\" …",   // only when include_ax=true
  "labels": [{"i": 1, "role": "AXButton", "title": "Sign in", "x": 100, "y": 200, "w": 80, "h": 28, "enabled": true}],
  "screenshot_png_base64": "…optional…"
}
```

Element indices (`i`) are valid until the next `observe` of the same app.

### `act`

```json
{"app": "app", "steps": [...], "dry_run": true, "confirm": false}
```

`dry_run` defaults to **true**. Steps:

| Step | Example |
|---|---|
| click by index | `{"click": 3}` |
| click by coordinates | `{"click": [520, 340]}` |
| click by label | `{"click": {"target": "Sign in"}}` |
| double / right click | `{"double_click": 3}`, `{"right_click": {"target": "Link"}}` |
| type text | `{"type": "hello"}` |
| key / shortcut | `{"key": "Return"}`, `{"key": "cmd+l"}` |
| scroll | `{"scroll": {"direction": "down", "pages": 2}}` |
| wait | `{"wait": {"ms": 400}}` |
| wait condition | `{"wait": {"until": {"ax_contains": "Saved"}, "timeout_ms": 8000}}` |
| wait condition | `{"wait": {"until": {"ax_absent": "Loading"}}}` |
| wait condition | `{"wait": {"until": {"screen_changed": true}}}` |

Result: `{"ok": true, "results": [{"step": 0, "ok": true, "ms": 12}, ...]}`;
on refusal `{"ok": false, "results": [{"step": i, "ok": false, "error": "needs_confirmation: …"}]}`.

### `locate`

```json
{"app": "app", "target": "the Save button"}
→ {"found": true, "x": 520, "y": 340, "via": "ax", "confidence": 1.0, "index": 3}
```

### `run_task`

```json
{"app": "app", "goal": "click \"Save\"", "max_steps": 10}
→ {"outcome": "done" | "blocked" | "needs_planner", ...}
```

### `watch`

```json
{"duration_ms": 2000, "interval_ms": 300}
→ {"duration_ms": 2000, "interval_ms": 300, "samples": 5, "changes": 2, "seq": 3, "events": [{"seq": 2, "at_ms": 600}]}
```

Change-gated screen frame stream: a background thread samples the screen, keeps only frames whose hash changed, and reports sample/change counts.

### `stop` / `status`

`stop` returns `{"ok": true, "stopped": true}`; `status` returns permissions, model config and cached apps.

## Error codes

`permission`, `not_found`, `stale_observation`, `app_not_running`, `needs_confirmation`, `needs_planner`, `timeout`, `invalid_args`.
