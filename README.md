# Attaché

A terminal workspace onto a real tmux server, built for running coding agents
(Claude Code, Antigravity, and others) across your local machine and remote SSH
hosts. Attach to the same session from any ordinary terminal and you get the
ordinary tmux — quitting `attache-tui` or losing an SSH connection leaves every
session, window and agent running.

Named for the verb you already type. An attaché is someone assigned to follow
along and carry things for you, which is all this workspace does: tmux owns
every session, window and pane, and Attaché is the thing attached to it.

## What it is

Three columns in your terminal:

```
Left rail    →  hosts, tmux sessions, windows (icons, agent state, tags) and usage
Center       →  live agent chat page, or the real tmux attach panes (Ctrl-] t)
Right panel  →  Git (lazygit) and GitHub PRs / Issues on demand
```

**The interface holds no state of its own.** Clicking, reordering, renaming and
splitting all turn into tmux commands, and only take visible effect once tmux
reports back — so `prefix + c` typed in another terminal adds a row here by
exactly the same path a menu click does.

## How it works

- **Real `tmux attach` panes.** The terminal side runs a plain `tmux attach` on
  a pseudo-terminal (`alacritty_terminal`), so pane splits, copy mode and
  `display-popup` work natively inside Ghostty, kitty, WezTerm, iTerm2 or
  Terminal.app.
- **One `tmux -C` control-mode connection** (`no-output,ignore-size`) drives the
  rail through tmux subscriptions — no polling timers, and no extra client
  affecting your window sizes.
- **`attache-host`** runs on each host (locally or over SSH) to stream agent
  transcripts and screens, send guarded input (`attache-host input`), manage
  projects, window tags and icons, query GitHub PRs and issues, draw Mermaid
  diagrams, and run the optional privacy guard.

## What you can do

- **Agent chat page.** Windows running Claude Code or Antigravity open on a
  structured chat view (toggle to raw tmux panes and back with `Ctrl-] t`). It
  renders Markdown, syntax-highlighted code blocks, box-drawn tables, inline
  images and Mermaid diagrams (via kitty graphics, iTerm2 inline images, or
  half-block fallback), folded thinking and tool diffs, interactive
  permission/question/panel docks, prompt suggestions (`Tab` or `→`), and
  per-turn metrics (duration, cache hit share, `tok/s`, list-price cost). When
  multiple panes in one window run agents, each gets a tab.
- **Many windows at once.** `Ctrl-] w`, or the ▦ on a tag's chip, shows up to
  nine windows as cards on one screen, each with your last question and its
  answer. Click one to type to it, double-click to see it large. Nothing moves
  in tmux.
- **Model and effort.** `Ctrl-] e` switches the agent's model or reasoning
  effort from the chat page, for that session alone where the agent allows it.
- **Split panes.** Split, zoom and close panes from a window's menu or with
  `Ctrl-] %`, `"`, `z` and `X`; agents side by side each keep their chat page.
- **Agents open panes themselves.** Ask an agent for several things at once and
  it can split panes beside its own, start another agent or a command in each,
  wait for them and report back (`attache-host pane`; the skill that teaches it
  is installed for Claude Code, Antigravity and Codex). You see every pane work,
  and your keyboard stays where it is.
- **Ask from any app.** `attache-host ask` opens a window with an agent and asks
  it about something you selected or copied elsewhere, from a launcher, a global
  shortcut or the [QDuo plugin](integrations/qduo/dev.xueshi.attache). See
  [docs/ask-from-outside.md](docs/ask-from-outside.md).
- **Guarded input.** Every keystroke and message sent from the chat page goes
  through `attache-host input`, which targets the expected screen state and
  re-reads the pane before pressing anything — so an idle prompt never receives
  a stray `Esc` or `Tab`.
- **Multi-host over SSH.** Add `[[host]]` entries in
  `~/.config/attache/config.toml` (or use **Add Host…** from the rail menu). Every
  host shares the same rail over a single SSH master connection, and a remote
  Mac gets `attache-host` by itself. Linux hosts are not supported yet.
- **Right-hand tools.** Open **Git** (`lazygit` by default, configurable via
  `git_tool_command`) on the current window's repository, or **PRs** and
  **Issues** via `gh` (queried only when opened, filtered or refreshed — never
  on a timer).
- **Rail & workflow.** Drag rows to reorder or move windows across sessions,
  double-click to rename, hide rows without killing (`N hidden · show`), save
  reusable projects, attach coloured window tags, assign custom project icons
  (`[[icon]]` in `~/.config/attache/config.toml`), and monitor AI subscription usage directly
  in the rail with no separate desktop app required.
- **Keyboard shortcuts.** Press `Ctrl-]` followed by `n`/`p` (next/prev
  window), `1`–`9` (window in session), `s`/`S` (next/prev session), `c` (new
  window), `r`/`h`/`x` (rename/hide/kill), `t` (chat/terminal), `g` (Git),
  `P`/`i` (PRs/Issues), `w` (many windows), `e` (model), `Tab` (switch focus), `b` (toggle rail), or `q` (quit
  `attache-tui`). See [tui/README.md](tui/README.md) for the full list.
- **Browser access.** [attache-web](web/README.md) serves the exact same
  `attache-tui` to a browser tab over a localhost-only authenticated WebSocket,
  ideal over `ssh -L`.
- **Plain-text configuration.** One file per machine,
  `~/.config/attache/config.toml`: the TUI's settings and hosts, and that
  machine's projects, tags, icons and guard rules. Everything the programs
  make for themselves is under `~/.local/state/attache/`.

## Privacy

`attache-tui`, `attache-host` and `attache-web` collect no analytics or telemetry.

An optional host-side Privacy Guard (`attache-host guard`) can mask configured
secrets, IP addresses, emails and custom terms with placeholders before a model
sees them, restoring real values only on your own screen and when commands run.

## Quick start

On a Mac, with a terminal emulator that shows pictures and tells `Shift+Enter`
apart (Ghostty, kitty, WezTerm or iTerm2 recommended):

```sh
brew install XueshiQiao/tap/attache
attache-tui        # outside tmux
```

That brings `tmux` too, and builds nothing. Optional tools: `lazygit` and `gh`.

### From source

Only to work on Attaché itself; it needs Rust (`cargo`).

```sh
git clone https://github.com/XueshiQiao/Attache.git
cd Attache

# Build and install attache-host locally
(cd host && cargo build --release && mkdir -p ~/.local/bin && cp target/release/attache-host ~/.local/bin/attache-host)
~/.local/bin/attache-host setup

# Build and run attache-tui (run outside the target tmux server)
(cd tui && cargo build --release)
tui/target/release/attache-tui
```

To let `attache-tui` automatically install and update `attache-host` on remote
SSH hosts, build `host/dist/` with `(cd host && ./build-all.sh)`. See
[BUILDING.md](BUILDING.md) for details and testing instructions.

## Components & docs

- [tui/README.md](tui/README.md) — `attache-tui` shortcuts, settings, multi-host SSH, chat page and internals
- [host/README.md](host/README.md) — `attache-host` commands, JSON protocol, projects, tags, icons and Privacy Guard
- [web/README.md](web/README.md) — `attache-web` browser frontend for `attache-tui` (not released)
- [BUILDING.md](BUILDING.md) — building, testing and cross-compiling `attache-host`
- [AGENTS.md](AGENTS.md) — architecture invariants and development notes
- [GitHub issues](https://github.com/XueshiQiao/Attache/issues) — open work

The earlier native macOS app was removed on 2026-12-09 (issue #52); it is in
the git history before that date.

## Known limits

- Attaching files from the TUI chat composer is not yet supported.
- Terminals without the kitty keyboard protocol, inline image protocols or
  OSC 52 (such as macOS Terminal.app) fall back to half-block image rendering,
  plain `Enter` for `Shift+Enter`, and local `pbcopy`.

## License

MIT — see [LICENSE](LICENSE).

---

# Attaché（中文）

开在真实 tmux 服务器上的终端工作台，专为在本地与远程 SSH 主机上运行编码 Agent（Claude Code、Antigravity 等）而设计。你可以随时从任意普通终端 attach 到同一个会话，得到的就是原本的 tmux —— 退出 `attache-tui` 或 SSH 断线，所有会话、窗口和 Agent 都会继续运行。

名字取自你每天都要敲的那个动词。attaché 是"被派来跟着你、替你拿东西的随员"，而这个工作台做的就是这件事：会话、窗口、面板全部归 tmux 所有，Attaché 只是贴着 tmux 的那个东西。

## 它是什么

终端里的三栏布局：

```
左栏    →  主机、tmux 会话、窗口（项目图标、Agent 状态、标签）与用量统计
中间    →  实时 Agent 对话页，或真实的 tmux attach 分屏（Ctrl-] t 随时切换）
右栏    →  按需打开的 Git（lazygit）与 GitHub PRs / Issues 面板
```

**界面自己不持有任何状态。** 点击、拖动排序、重命名、分屏，全部会变成 tmux 命令，并且只有在 tmux 回报之后才会真正生效 —— 所以你在另一个终端里敲 `prefix + c`，这里多出一行的路径，和在界面里点击新建是完全同一条。

## 怎么做到的

- **真实的 `tmux attach` 面板。** 终端区域在伪终端（`alacritty_terminal`）里运行原汁原味的 `tmux attach`，因此分屏、复制模式和 `display-popup` 在 Ghostty、kitty、WezTerm、iTerm2 或 Terminal.app 中都能直接工作。
- **一条 `tmux -C` 控制模式连接**（带 `no-output,ignore-size` 参数）通过 tmux 订阅机制驱动左栏 —— 没有定时轮询，也不会影响你原有终端的窗口尺寸。
- **`attache-host`** 跑在每台主机上（本机或通过 SSH 远端），负责读取 Agent 对话流与屏幕状态、发送防误触输入（`attache-host input`）、管理项目/标签/图标、查询 GitHub PR 与 Issue、渲染 Mermaid 图表以及运行可选的隐私保护（Privacy Guard）。

## 你能做什么

- **Agent 对话页。** 运行 Claude Code 或 Antigravity 的窗口默认展示结构化对话页（按 `Ctrl-] t` 可随时切回原始 tmux 面板）。支持 Markdown、代码高亮、方框表格、内联图片与 Mermaid 图表（自动适配 kitty 图形协议、iTerm2 内联图或半块字符回退）、可折叠的思考与工具 diff、交互式审批/提问/面板 Dock、提示词建议补全（`Tab` 或 `→`），以及每轮耗时、缓存命中率、`tok/s` 与按公开价计算的费用。单窗口内多个分屏跑着不同 Agent 时，顶部会自动列出各自标签页。
- **一屏看多个窗口。** 按 `Ctrl-] w`，或点标签旁的 ▦，最多九个窗口以卡片形式排在同一屏，每张显示你最后的提问和它的回答。单击即可在那张卡片里输入，双击放大。tmux 里的窗口位置不会变。
- **切换模型与 effort。** 在对话页按 `Ctrl-] e` 切换当前 Agent 的模型或推理强度；Agent 支持时只影响这一个会话。
- **分屏。** 从窗口菜单或用 `Ctrl-] %`、`"`、`z`、`X` 分屏、放大和关闭面板；并排的多个 Agent 各有自己的对话页。
- **Agent 自己开窗格。** 让 Agent 同时做几件事时，它可以在自己旁边分出窗格，在每个窗格里启动另一个 Agent 或一条命令，等它们做完再向你汇报（`attache-host pane`；教它用法的技能会自动装给 Claude Code、Antigravity 和 Codex）。每个窗格的过程你都看得到，键盘焦点不会被抢走。
- **在别的 app 里直接提问。** `attache-host ask` 会新开一个窗口，让 Agent 处理你在别处选中或复制的内容；可以从启动器、全局快捷键或 [QDuo 插件](integrations/qduo/dev.xueshi.attache)调用。见 [docs/ask-from-outside.md](docs/ask-from-outside.md)。
- **防误触输入。** 对话页发送的每一条消息和按键都走 `attache-host input`，按键前会重新校验当前屏幕状态 —— 确保空闲输入框绝不会收到误发的 `Esc` 或 `Tab`。
- **多主机 SSH 管理。** 在 `~/.config/attache/config.toml` 中添加 `[[host]]` 配置（或通过左栏右键 **Add Host…** 添加）。所有主机汇集在同一侧栏中，复用单条 SSH Master 连接；远端 Mac 会自动装上 `attache-host`。暂不支持 Linux 主机。
- **右侧工具栏。** 在当前窗口所在仓库打开 **Git**（默认 `lazygit`，可通过 `git_tool_command` 替换），或通过 `gh` 查看 **PRs** 与 **Issues**（仅在打开、切换筛选或手动刷新时请求，绝不定时轮询）。
- **左栏与工作流。** 拖拽排序或跨会话移动窗口、双击改名、隐藏窗口但不杀进程（从 `N hidden · show` 恢复）、保存常用项目、给窗口打彩色标签、设置项目图标（`~/.config/attache/config.toml` 里的 `[[icon]]`），并内置 AI 订阅用量监控，无需再依赖单独的桌面 App。
- **快捷键。** 按 `Ctrl-]` 后接 `n`/`p`（上/下个窗口）、`1`–`9`（当前会话窗口）、`s`/`S`（上/下个会话）、`c`（新窗口）、`r`/`h`/`x`（改名/隐藏/杀掉）、`t`（切换对话/终端）、`g`（Git）、`P`/`i`（PRs/Issues）、`w`（多窗口）、`e`（模型）、`Tab`（切换焦点）、`b`（收起/展开左栏）、`q`（退出 `attache-tui`）。完整快捷键见 [tui/README.md](tui/README.md)。
- **浏览器访问。** [attache-web](web/README.md) 可通过仅监听本机回环地址且带令牌校验的 WebSocket，把同一个 `attache-tui` 直接放进浏览器标签页，配合 `ssh -L` 即可远程使用。
- **纯文本配置。** 每台机器只有一个配置文件 `~/.config/attache/config.toml`：TUI 的设置和主机列表，以及这台机器上的项目、标签、图标与隐私规则。程序自己生成的数据都在 `~/.local/state/attache/`。

## 隐私说明

`attache-tui`、`attache-host` 与 `attache-web` 不收集任何遥测或统计数据。

同时提供可选的主机侧隐私保护（Privacy Guard，`attache-host guard`）：在模型看到输入前将配置的密钥、IP、邮箱或自定义敏感词替换为占位符，仅在你自己的屏幕上显示真实值并在执行命令时还原。

## 快速开始

需要一台 Mac，以及支持内联图片与 `Shift+Enter` 的现代终端（推荐 Ghostty、kitty、WezTerm 或 iTerm2）：

```sh
brew install XueshiQiao/tap/attache
attache-tui        # 请在 tmux 之外运行
```

`tmux` 会一并装好，不需要在你的电脑上编译任何东西。可选依赖：`lazygit`、`gh`。

### 从源码构建

只有要修改 Attaché 本身时才需要，另需 Rust 工具链（`cargo`）。

```sh
git clone https://github.com/XueshiQiao/Attache.git
cd Attache

# 编译并在本机安装 attache-host
(cd host && cargo build --release && mkdir -p ~/.local/bin && cp target/release/attache-host ~/.local/bin/attache-host)
~/.local/bin/attache-host setup

# 编译并运行 attache-tui（请在目标 tmux 服务器之外的终端运行）
(cd tui && cargo build --release)
tui/target/release/attache-tui
```

若需要 `attache-tui` 自动向远程 SSH 主机部署与更新 `attache-host`，请先运行 `(cd host && ./build-all.sh)` 构建多平台包。更多构建与测试细节见 [BUILDING.md](BUILDING.md)。

## 组件与文档

- [tui/README.md](tui/README.md) — `attache-tui` 快捷键、配置、多机 SSH、对话页与内部实现
- [host/README.md](host/README.md) — `attache-host` 命令、JSON 协议、项目/标签/图标与 Privacy Guard
- [web/README.md](web/README.md) — `attache-web` 浏览器端入口（不随发布版本提供）
- [BUILDING.md](BUILDING.md) — 构建、测试与交叉编译 `attache-host` 说明
- [AGENTS.md](AGENTS.md) — 架构不变量与开发规范
- [GitHub issues](https://github.com/XueshiQiao/Attache/issues) — 待办事项

早期的原生 macOS 应用已于 2026-12-09 移除（issue #52），需要时可在这之前的 git 历史里找到。

## 已知限制

- TUI 对话框暂不支持直接发送文件附件。
- 不支持 kitty 键盘协议、内联图片协议或 OSC 52 的旧终端（如 macOS 自带的 Terminal.app），会自动回退为半块字符图片渲染、`Shift+Enter` 视作普通 `Enter`，以及本机 `pbcopy` 复制。

## 许可证

MIT，见 [LICENSE](LICENSE)。
