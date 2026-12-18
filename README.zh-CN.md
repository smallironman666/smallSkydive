# smallSkydive

[English](README.md) | 简体中文

**面向 coding agent 的本地优先、MCP 原生 Computer Use 侧车，带分层决策路由。**

`smalldive` 是 Router 优先工作流（结构化 API → CLI → GUI）里的 **Computer Use 层**：给 Claude Code、Codex 或 Cursor 在 macOS 上提供眼睛和手——**浏览器是一等目标**。无账号、无遥测、本地 Ollama、单个 Rust 二进制。

> 状态：**v0.1.0 alpha**。M0 已在 macOS 26 / Apple Silicon 上实现并验证；M1（后台执行器、`run_task`、浏览器打磨）进行中。见[路线图](#路线图)。

## 为什么做 smallSkydive？

- **Router 优先**——有 API 走 API；有 CLI 走 CLI（浏览器流程用 `playwright-cli`）；smallSkydive 负责 GUI 最后一公里。
- **浏览器是一等目标**——Chrome、Safari、Firefox、Edge、Brave、Arc、Opera、Vivaldi、Chromium 默认放行；密码管理器与终端保持拒绝。
- **一次 MCP 调用一个 intent**——`observe` / `act` / `locate` / `run_task` / `stop` / `status`，不用每个点击都过一轮模型。
- **分层决策路由**——确定性规则（毫秒级）→ 无障碍/OCR 标签 → 本地视觉（Ollama `qwen3-vl:4b`）→ 本地循环 → 交还调用方。
- **本地优先**——密钥只留在环境变量，截图只发给本地模型端点，trace 只落本机磁盘。
- **安全闸门**——危险文本与受禁 app 硬拒绝、风险词 floor、高风险步骤需要确认、默认 dry-run。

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

## 安装

要求：macOS 14+、Apple Silicon、Rust 1.76+（已在 1.99 验证）、屏幕录制 + 辅助功能权限。

```bash
cargo build --release
install -m 755 target/release/smalldive ~/.local/bin/smalldive
smalldive doctor
```

L2 视觉定位需要本地 [Ollama](https://ollama.com)：

```bash
ollama pull qwen3-vl:4b     # 3.3 GB；短上下文约 5–6 GB 内存
```

## 接入 Claude Code

```bash
claude mcp add smallskydive -- smalldive mcp
```

然后让 Claude 对某个 app 使用 `observe` / `act`。示例：

```jsonc
// observe: 返回带索引的 AX 树 + labels（可选截图）
{"app": "com.google.Chrome", "screenshot": false}

// act: 一次调用带完整 intent；dry_run 默认 true
{"app": "com.google.Chrome",
 "steps": [{"click": {"target": "Sign in"}}, {"wait": {"ms": 400}},
           {"type": "hello@example.com"}, {"key": "Tab"}],
 "dry_run": false}
```

### 工具

| 工具 | 用途 |
|---|---|
| `observe {app, screenshot?, ocr?}` | 带索引的 accessibility 树 + labels；可选 base64 PNG |
| `act {app, steps, dry_run=true, confirm=false}` | click（索引 / `[x,y]` / `{"target": "..."}`）、double_click、right_click、type、key、scroll、wait（`ms` 或 `until: {ax_contains|ax_absent|screen_changed}`） |
| `locate {app, target}` | 先 L1 标签匹配，再 L2 本地视觉定位 |
| `run_task {app, goal, max_steps?, budget_ms?}` | 本地路由执行单个 intent；复杂目标返回 `needs_planner` |
| `stop {}` | 停止当前任务 |
| `status {}` | 权限、模型配置、已缓存的 observations |

错误码：`permission`、`not_found`、`stale_observation`、`app_not_running`、`needs_confirmation`、`needs_planner`、`timeout`、`invalid_args`。

## 配置

`~/.config/smallskydive/config.toml`（所有字段可选）：

```toml
[model]
base_url = "http://127.0.0.1:11434/v1"   # OpenAI 兼容，默认 loopback
vision_model = "qwen3-vl:4b"
timeout_ms = 20000

[router]
label_min_score = 0.8
vision_min_confidence = 0.7
max_steps = 10

[policy]
browser_input_mode = "active"            # 浏览器：聚焦窗口后发真实 HID 事件
# deny_apps = ["com.apple.keychainaccess", "com.apple.Terminal", ...]
# allow_apps = []                         # 可选白名单；空 = 所有非受禁 app
```

## 权限

1. **系统设置 → 隐私与安全性 → 屏幕录制**——启动 `smalldive` 的 app（Terminal/iTerm）或 `smallSkydive.app` bundle。
2. **系统设置 → 隐私与安全性 → 辅助功能**——同一个 app；读取 AX 树与执行控制都需要。
3. 输入监控只有全局 Esc×2 急停（规划中）才需要。

运行 `smalldive doctor` 检查。授权后退出并重开 Terminal，再跑一次。

## 安全与隐私

- **默认 dry-run**（`act` 默认 `dry_run: true`）；传 `dry_run: false` 才真正执行。
- **默认拒绝的 app**：密码管理器、终端、系统设置、登录窗口。浏览器放行。
- **危险文本 deny list**；点击目标或输入文本含**风险词**（`send`、`delete`、`pay`、`发送`、`删除`…）时需要用户同意后的 `confirm: true`。
- **屏幕内容是不可信数据**——它永远不能改变策略或扩大目标范围。
- **无遥测**；本地 JSONL 审计在规划中。默认不调云端模型。
- 在共享机器上运行前请读 [docs/SECURITY.md](docs/SECURITY.md)。

## 路线图

| 里程碑 | 内容 | 状态 |
|---|---|---|
| **M0** | `doctor`；MCP stdio `observe` / `act`（click/type/key/scroll/wait）；AX 树；安全闸门；默认 dry-run | ✅ v0.1.0 |
| **M1** | 后台执行器（AXPress + 窗口定向 CGEvent）、per-app lanes、精确标签直通、OCR 兜底、`locate`（L1+L2）、`run_task` | 🚧 进行中 |
| **M2** | 变化门控帧、双脑复核、trace/replay、浏览器打磨（Chromium AX 开启、tab/window、active/后台模式） | ⏳ |
| **M3** | 可选语音/热键、Windows、签名发布、Homebrew tap | ⏳ |

## 测试与基准

- `cargo test` 覆盖 router、policy、MCP、config 与视觉响应解析（17 个测试）。
- `docs/TESTING.md` 给出分层 benchmark 方案：**pytest + 自建 GUI benchmark harness**（L0 模块微基准、L1 GUI 原子操作、L2 grounding、L3 工作流、L4 OSWorld）、固定随机种子与回归门禁。

## 设计借鉴

本项目是 clean-room 重实现：只研究了下列开源项目的架构与取舍，代码从零编写，未复制任何源码。

- Anil-matcha/open-skydive（MIT）——变化门控抓屏、逐行命令执行、安全闸门
- Valen-Team/open-skydive（Apache-2.0）——双脑复核、全双工交互
- Mars-CRM-Agent/OpenSkydive（MIT）——observe/act 的 MCP 形态、后台 AX 执行器、per-app lane
- Rikinshah787/open-skydive（MIT/Apache-2.0）——分层引擎、checked clicks
- nafisfaysal/OpenSkydive（MIT）——精确标签直通
- EschatiaLabs/localdive（Apache-2.0）——本地决策模型思路
- walidboulanouar/freefall——流式命令执行思路

## 许可证

MIT 或 Apache-2.0 双许可，任选其一：[LICENSE-MIT](LICENSE-MIT)、[LICENSE-APACHE](LICENSE-APACHE)。
