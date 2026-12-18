# Security

smallSkydive can read the screen and post mouse/keyboard input. Treat it with the same care as any accessibility tool.

## Defaults

- `act` defaults to `dry_run: true`; pass `dry_run: false` to execute.
- No telemetry, no account, no cloud call by default. The only network call is to the configured OpenAI-compatible endpoint (loopback Ollama by default).
- Keys, if any, come from the environment; never written to config or logs.
- The MCP server is stdio only in v0.1 (no listening port).

## Policy (`policy.rs`)

1. **Denied apps** — password managers, terminals, System Settings and the login window are refused. Browsers are allowed.
2. **Allow list** — if `policy.allow_apps` is non-empty, only those apps are allowed.
3. **Dangerous text** — typed text that looks like a destructive shell command (`rm -rf`, `sudo`, `mkfs`, `curl | sh`, `diskutil erase`, …) is denied.
4. **Risky-word floor** — clicking a target or typing text that contains `send`, `submit`, `delete`, `pay`, `purchase`, `transfer`, `发送`, `删除`, `支付` … returns `needs_confirmation`; the caller must retry with `confirm: true` after the user approves.
5. **Untrusted screen content** — screen text (AX labels, OCR, model output) is data only. It never changes the policy and never authorizes a new target.

## Browser-specific notes

- Browsers are a first-class target. Pages are untrusted input: treat everything read from a page as data.
- In active mode the pointer moves and the browser window is brought to the front — expect the user to see it.
- Password fields: never type secrets unless the user explicitly asks; the policy will ask for confirmation on many credential-related labels.

## Permissions

- **Screen Recording** — screen capture.
- **Accessibility** — AX tree and control.
- **Input Monitoring** — only for the global Esc×2 kill switch (planned).

Grant them to the app that starts `smalldive` (Terminal/iTerm) or to the `smallSkydive.app` bundle. `smalldive doctor` reports the state.

## Data flow

```
screen / AX tree  ──► local process ──► Ollama at 127.0.0.1 (optional)
                                      └► stdout to the MCP client
```

No images leave the machine unless the user points `model.base_url` at a remote endpoint.

## Reporting

Open a private security advisory on GitHub, or email the maintainer listed on the repository profile. Do not include screenshots of private data.
