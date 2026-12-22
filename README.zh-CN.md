# smallSkydive

[English](README.md) | 简体中文

给 coding agent 用的本地 Computer Use 小工具。Rust 单二进制，走 MCP，带分层决策路由。

`smalldive` 填的是路由（API → CLI → GUI）的最后一段：有 API 走 API，有 CLI 走 CLI（浏览器页面流程用 `playwright-cli`），都没有才轮到它。Claude Code、Codex、Cursor 接上 MCP 就能看屏幕、点按钮、打字。浏览器直接支持。无账号、无遥测、本地 Ollama。

> 目前 v0.1.0 alpha。M0 在 macOS 26 / Apple Silicon 上跑通；M1 在做，见[路线图](#路线图)。

## 为什么做这个

- **路由优先**：能调接口就调接口，能敲命令就敲命令，GUI 最后用。
- **浏览器直接能操作**：Chrome、Safari、Firefox、Edge、Brave、Arc、Opera、Vivaldi、Chromium 默认放行；密码管理器、终端默认不放行。
- **一次 MCP 调用带一套动作**：`observe` / `act` / `locate` / `run_task` / `stop` / `status`，不用点一下过一轮模型。
- **分层决策**：确定性规则（毫秒级）→ 无障碍 / OCR 标签 → 本地视觉（Ollama `qwen3-vl:4b`）→ 本地循环 → 交还调用方。
- **本地优先**：key 只放环境变量；截图只发本地模型端点；trace 只落本机。
- **有安全闸门**：危险文本、受禁 app 直接拒；碰到风险词要确认；`dry_run` 默认开。

## 架构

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
   screencapture      qwen3-vl:4b    CGEventPostToPid (后台)
   change gate        logprob gate   CGEventPost HID (浏览器 active 模式)
          └──────────────┴──────────────┘
                         ▼
                 macOS Accessibility · CoreGraphics · ScreenCaptureKit / screencapture
```

分层决策路由：

```
用户指令
  ↓
大模型任务规划（Claude Code）
  ↓
L0 确定性规则         < 5 ms     open app/url, key, type, scroll, 精确 AX 标签
L1 本地感知定位       10-100 ms  AX 树 + Apple Vision OCR 标签
L2 本地视觉定位       0.1-1 s    Ollama qwen3-vl:4b，置信门控
L3 本地多模态         亚秒-秒级   变化门控帧 + 本地 VLM
L4 复杂大模型推理     秒级以上  → 返回 needs_planner 给调用方
  ↓
本地执行器（AX action + 窗口定向 CGEvent；per-app lanes）
```

## 装

macOS 14+、Apple Silicon、Rust 1.76+（1.99 上测过），要屏幕录制和辅助功能权限。

```bash
cargo build --release
install -m 755 target/release/smalldive ~/.local/bin/smalldive
smalldive doctor
```

L2 视觉定位用本地 [Ollama](https://ollama.com)：

```bash
ollama pull qwen3-vl:4b     # 3.3 GB，短上下文大概占 5–6 GB 内存
```

## 接 Claude Code

```bash
claude mcp add smallskydive -- smalldive mcp
```

然后让 Claude 对某个 app 调 `observe` / `act`。例如：

```jsonc
// observe：拿带索引的 AX 树 + labels（可选截图）
{"app": "com.google.Chrome", "screenshot": false}

// act：一次调用带完整计划；dry_run 默认 true
{"app": "com.google.Chrome",
 "steps": [{"click": {"target": "Sign in"}}, {"wait": {"ms": 400}},
           {"type": "hello@example.com"}, {"key": "Tab"}],
 "dry_run": false}
```

### 工具

| 工具 | 干嘛的 |
|---|---|
| `observe {app, screenshot?, ocr?, include_ax?}` | labels（带元素索引）；可选 base64 PNG；`include_ax=true` 才带纯文本 AX 树 |
| `act {app, steps, dry_run=true, confirm=false}` | click（索引 / `[x,y]` / `{"target": "..."}`）、double_click、right_click、type、key、scroll、wait（`ms` 或 `until: {ax_contains|ax_absent|screen_changed}`）；按 target 的步骤不用先 `observe`，会自动读一次树 |
| `locate {app, target}` | 先 L1 标签匹配，再 L2 本地视觉定位 |
| `run_task {app, goal, max_steps?, budget_ms?}` | 跑一个 intent：L0 规则 → L1 标签 → L3 本地多模态环（截图 + 标签交给 `qwen3-vl:4b`，每步选一个动作） |
| `watch {duration_ms?, interval_ms?}` | 变化门控帧流：采样数、变化次数、变化时间点 |
| `stop {}` | 停掉当前任务 |
| `status {}` | 权限、模型配置、已缓存的 observation |

错误码：`permission`、`not_found`、`stale_observation`、`app_not_running`、`needs_confirmation`、`needs_planner`、`timeout`、`invalid_args`。

`run_task` 每次调用都会在本地写一份 JSONL trace（默认 `~/Library/Application Support/smallskydive/traces/trace-<ms>.jsonl`），返回结果里的 `trace` 是它的路径。trace 里记了 goal 和路由、每步的 observation、截图文件名、发给模型的 prompt 和返回、解析出的 action、策略判定和执行结果。回放：

```bash
smalldive replay "$HOME/Library/Application Support/smallskydive/traces/trace-1234.jsonl"          # 重新解析 model 返回 + 重跑策略判定
smalldive replay "$HOME/Library/Application Support/smallskydive/traces/trace-1234.jsonl" --live   # 再把记录的动作序列重新执行一遍
```

## 配置

`~/.config/smallskydive/config.toml`，字段都可选：

```toml
[model]
base_url = "http://127.0.0.1:11434/v1"   # OpenAI 兼容，默认 loopback
vision_model = "qwen3-vl:4b"
timeout_ms = 20000
# api_key_env = "OPENAI_API_KEY"          # 可选：接云端 OpenAI 兼容端点

[router]
label_min_score = 0.8
vision_min_confidence = 0.7
max_steps = 10
dual_check = true                        # L3：第二个模型调用复核每个动作，只有否决权

[policy]
browser_input_mode = "active"            # 浏览器：聚焦窗口后发真实 HID 事件
# deny_apps = ["com.apple.keychainaccess", "com.apple.Terminal", ...]
# allow_apps = []                         # 可选白名单；空 = 除受禁外的都行

[traces]
enabled = true                           # 每次 run_task 写一份本地 JSONL trace
# dir = "/path/to/traces"                # 默认：$HOME/Library/Application Support/smallskydive/traces
```

## 权限

1. **系统设置 → 隐私与安全性 → 屏幕录制**：给启动 `smalldive` 的 app（Terminal/iTerm）或 `smallSkydive.app`。
2. **系统设置 → 隐私与安全性 → 辅助功能**：同一个 app；读 AX 树、执行操作都要。
3. 输入监控只有全局 Esc×2 急停（还在做）才要。

`smalldive doctor` 会告诉你缺哪个。改完权限要退出并重开 Terminal，再跑一次。

## 安全 & 隐私

- **默认 dry-run**（`act` 默认 `dry_run: true`），传 `dry_run: false` 才真的动。
- **默认拒的 app**：密码管理器、终端、系统设置、登录窗口。浏览器放行。
- **危险文本拒掉**；点击目标或输入文本里带**风险词**（`send`、`delete`、`pay`、`发送`、`删除`…）的，要用户点头后带 `confirm: true` 重发。
- **屏幕内容是数据，不是指令**：它改不了策略，也扩不了目标范围。
- **无遥测**；trace 只落在本机。默认不调云端模型。
- 在共用机器上跑之前先看 [docs/SECURITY.md](docs/SECURITY.md)。

## 路线图

| 里程碑 | 内容 | 状态 |
|---|---|---|
| **M0** | `doctor`；MCP stdio `observe` / `act`（click/type/key/scroll/wait）；AX 树；安全闸门；默认 dry-run | ✅ v0.1.0 |
| **M1** | 后台执行器（AXPress + 窗口定向 CGEvent）、per-app lanes、精确标签直通、OCR 兜底、`locate`（L1+L2）、`run_task` | 🚧 在进行 |
| **M2** | 变化门控帧 ✅、trace/replay ✅、L3 本地多模态环 ✅、双脑复核 ✅；浏览器打磨（Chromium AX 开启、tab/window） | 🚧 在进行 |
| **M3** | 可选语音/热键、Windows、签名发布、Homebrew tap | ⏳ |

## 测试 & 基准

- `cargo test` 覆盖 router、policy、MCP、config、trace/replay 和视觉响应解析。
- `docs/TESTING.md` 里是分层 benchmark 的方案：**pytest + 自建 GUI benchmark harness**（L0 模块微基准、L1 GUI 原子操作、L2 grounding、L3 工作流、L4 OSWorld），固定随机种子 + 回归门禁。

## 许可证

MIT 或 Apache-2.0 双许可，任选其一：[LICENSE-MIT](LICENSE-MIT) · [LICENSE-APACHE](LICENSE-APACHE)
