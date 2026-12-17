"""Writes the demo's screens, pictures and conversation. Test data only:
nothing here comes from a real conversation, and the one address in it is
a documentation address (192.0.2.0/24), masked by the demo's own guard."""

import json
import math
import os
import re
import struct
import sys
import zlib

D, TOKEN = sys.argv[1], sys.argv[2]
PROJECT = os.path.join(D, "project")
RULE = "─" * 60


def png(path, w, h, pixel):
    rows = bytearray()
    for y in range(h):
        rows.append(0)
        for x in range(w):
            rows.extend(pixel(x, y))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(data)
    return data


# A bar chart, so a sharp picture and a blurry one are told apart at once.
bars = [0.35, 0.62, 0.48, 0.81, 0.57, 0.93, 0.70]
colours = [(217, 119, 87), (71, 150, 227), (122, 168, 122), (226, 176, 90), (167, 155, 214), (230, 110, 110), (90, 180, 190)]


def chart(x, y):
    w, h = 560, 320
    if y in (40, 120, 200) and 40 <= x < w - 20:
        return (200, 200, 200, 255)
    if x == 40 or y == h - 40:
        return (120, 120, 120, 255)
    i = (x - 60) // 70
    if 0 <= i < len(bars) and (x - 60) % 70 < 48:
        top = (h - 40) - int(bars[i] * 240)
        if top <= y < h - 40:
            r, g, b = colours[i]
            return (r, g, b, 255)
    return (250, 250, 250, 255)


png(os.path.join(PROJECT, "chart.png"), 560, 320, chart)


def disc(x, y):
    w = 96
    d = math.hypot(x - w / 2, y - w / 2)
    if d > w / 2 - 2:
        return (0, 0, 0, 0)
    a = (math.degrees(math.atan2(y - w / 2, x - w / 2)) + 360) % 360
    r, g, b = colours[int(a // (360 / len(colours)))]
    return (r, g, b, 255)


import base64

small = png(os.path.join(D, "disc.png"), 96, 96, disc)
data_uri = "data:image/png;base64," + base64.b64encode(small).decode()

screens = {
    "idle": f"● Done.\n\n{RULE}\n❯ \n{RULE}\n  ? for shortcuts\n",
    "working": f"● Reading files\n\n✻ Pondering… (12s · ↓ 512 tokens · esc to interrupt)\n\n{RULE}\n❯ \n{RULE}\n  esc to interrupt\n",
    "menu": f"{RULE}\n Bash command\n\n   rm -rf build/\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for rm commands in this project\n   3. No, and tell Claude what to do differently\n\n Esc to cancel · Tab to amend\n",
    "panel": f"\n\n\n\n\n\n\n\n Settings  Status  Config  Usage\n\n Current session  3% used\n Current week     41% used\n\n Esc to exit\n",
    "ask": f"{RULE}\n ☐ 部署\n\n│ 构建通过了，接下来怎么做？\n\n@1 1. 部署到测试环境 (Recommended)\n     先在测试环境跑一遍。\n@2 2. 直接部署到线上\n     跳过测试环境。\n@3 3. 先不部署\n@4 4. Type something.\n{RULE}\n@5 5. Chat about this\n\nEnter to select · ↑/↓ to navigate · Esc to cancel\n",
}
for name, text in screens.items():
    with open(os.path.join(D, "screens", name + ".txt"), "w") as f:
        f.write(text)

recs = []
n = [0]


def user(content):
    n[0] += 1
    recs.append({"type": "user", "uuid": f"u{n[0]}", "message": {"role": "user", "content": content}})


def agent(blocks):
    n[0] += 1
    recs.append({"type": "assistant", "uuid": f"a{n[0]}", "message": {"role": "assistant", "content": blocks}})


def tool(name, inp, result, error=False):
    n[0] += 1
    tid = f"t{n[0]}"
    agent([{"type": "tool_use", "id": tid, "name": name, "input": inp}])
    user([{"type": "tool_result", "tool_use_id": tid, "content": result, "is_error": error}])


user("这是 attache 聊天页的演示。请把能显示的东西都展示一遍。")
agent([{"type": "text", "text": "好的。下面先跑几个工具，它们会折成一行，点一下就能展开。"}])
tool("Bash", {"command": "cargo build --release", "description": "Build"},
     "error[E0425]: cannot find value `widht` in this scope\n --> src/main.rs:3:20\n  |\n3 |     println!(\"{}\", widht + 1);\n  |                    ^^^^^ help: a local variable with a similar name exists: `width`", True)
tool("Read", {"file_path": os.path.join(PROJECT, "src/main.rs")}, "fn main() {\n    let width = 3;\n    println!(\"{}\", widht + 1);\n}")
tool("Edit", {"file_path": os.path.join(PROJECT, "src/main.rs"), "old_string": "widht + 1", "new_string": "width + 1"}, "The file has been updated.")
tool("Bash", {"command": "cargo build --release", "description": "Build again"}, "Finished `release` profile [optimized] target(s) in 1.20s")

agent([{"type": "text", "text": f"""## Markdown

构建失败是因为把 `width` 拼成了 `widht`，已经改好了：

```rust
fn main() {{
    let width = 3;
    println!("{{}}", width + 1); // 修好了
}}
```

### 表格

| 文件 | 改了什么 | 行数 |
|---|---|---:|
| `src/main.rs` | 修正变量名拼写 | 1 |
| `README.md` | 补上 **构建步骤** 和部署地址 | 12 |

### 列表、引用、链接

1. 先跑 `cargo build --release`
2. 再部署到 {TOKEN} 那台机器（这是隐私守卫换回来的真实值，底色是琥珀色；鼠标停在上面能看到模型看到的占位符，点一下复制）
   - 嵌套的列表
   - 详见 [部署文档](https://example.com/deploy)

> 这是一段引用。

- [x] 已完成的任务
- [ ] 没完成的任务

English text wraps at word boundaries, with *emphasis*, **bold** and ~~struck~~ words."""}])

user("怎么测试下面那些面板？")
agent([{"type": "text", "text": """在另一个终端标签页里运行下面的命令，让这个假的 Claude 换状态：

```sh
tui/demo/demo.sh state working   # 正在工作：下面出现 ✻ 一行，按 Esc 停止
tui/demo/demo.sh state menu      # 权限确认：按 1/2/3，第 2 项要按两次
tui/demo/demo.sh state ask       # 提问：按数字选择
tui/demo/demo.sh state panel     # 面板：方向键、Tab、Esc
tui/demo/demo.sh state idle      # 回到空闲
```

在下面的输入框里打字按 Enter，消息会经 `attache-host input` 送到这个假 Claude，它两秒后回复。Shift+Enter 换行。`Ctrl-] t` 切到终端再切回来。"""}])

user("再给我看看图片和流程图")
agent([{"type": "text", "text": f"""## 图片

一张本机文件里的图（相对路径，从 agent 所在的文件夹算起），点一下用系统看图程序打开：

![柱状图](chart.png)

一张 `data:` 图片：

![圆盘]({data_uri})

## Mermaid

```mermaid
graph LR
  A[写代码] --> B{{构建}}
  B -->|通过| C[部署到测试环境]
  B -->|失败| D[修复]
  D --> B
  C --> E[上线]
```

在 Ghostty、kitty、WezTerm、iTerm2 里，上面两张图和流程图应该是清晰的图片；在 Terminal.app 里图片是半格字符拼的粗图，流程图显示成代码。"""}])

folder = re.sub(r"[^A-Za-z0-9]", "-", PROJECT)
tdir = os.path.join(D, "home", ".claude", "projects", folder)
os.makedirs(tdir, exist_ok=True)
os.makedirs(os.path.join(PROJECT, "src"), exist_ok=True)
with open(os.path.join(PROJECT, "src", "main.rs"), "w") as f:
    f.write("fn main() {\n    let width = 3;\n    println!(\"{}\", width + 1);\n}\n")
with open(os.path.join(tdir, "demo.jsonl"), "w") as f:
    for r in recs:
        f.write(json.dumps(r, ensure_ascii=False) + "\n")
