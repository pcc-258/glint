# Glint

**给 AI 智能体用的 macOS computer use —— 但不是劫持你的 Mac。**

Glint 让智能体在后台操作任意应用的窗口。它有自己的光标，只针对指定窗口，
从不移动你的鼠标、不抢你的焦点。

```
你的真实鼠标  ──►  始终不受影响
Glint 的光标  ──►  点击穿透的覆盖层，主题可换
输入投递      ──►  CGEventPostToPid，直接进目标进程
被操作窗口    ──►  左上角出现「Glint 正在操作」
```

以 DSH 插件形式发布，但原生 helper 是独立进程，走
[JSON-over-socket 协议](native/README.md)，任何宿主都能驱动。

English: [README.md](README.md)

## 为什么不直接操作屏幕

多数 computer use 方案会移动系统光标、抢占键盘焦点。结果是智能体干活时你没法用电脑，
而且一个坐标错误就点到别处去了。

Glint 走另一条路：

| | 常规做法 | Glint |
| --- | --- | --- |
| 指针 | 移动真实光标 | 自绘，不碰你的 |
| 焦点 | 抢占 | 不干扰你的前景应用 |

**你和智能体可以同时操作。** 协同是底线：你动鼠标键盘不会让 Glint 拒绝或阻塞动作。
结果里带一个提示性的 `user_active` 字段，让模型知道该在下一步前重新读一下你也在用的窗口。
| 目标 | 「光标在哪就点哪」 | 显式 `window_id` |
| 被遮挡窗口 | 看不见 | 正常截图 |
| 授权 | 一次性全放 | 按应用弹窗确认 |
| 限制 | 提示词层面 | 原生代码强制 |

## 三条边界

**1. 每个应用单独授权。** 第一次碰某个应用时，弹窗会写明它是什么、能做什么。
你点「不允许」会被记住，之后再试返回 `APP_NOT_AUTHORIZED` 而不是反复问你。

**2. 窗口上有可见标记。** 被操作的窗口左上角有呼吸圆点的「Glint 正在操作」胶囊，
跟着窗口移动，智能体停手 8 秒后淡出、窗口关闭立即消失。没有静默操作。

**3. 作用域是硬边界。** `glint_scope` 把范围锁到一个窗口或一个应用，越界操作在原生层
被拒绝（`OUT_OF_SCOPE`），不是提示词建议。收窄范围也减少模型要读的内容，省 token 且更不易跑偏。

## 安装

一行命令。它会拉取插件、下载已签名的 helper、注册进你的 DSH profile、并打开权限面板：

```bash
curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash
```

需要 macOS 14+、Node 20+、以及已安装的 DeepSeek Harness。**不需要 Xcode，不需要编译器**
—— 安装脚本直接从 release 下载现成的 helper。

<details>
<summary>其他安装方式</summary>

从源码目录：

```bash
git clone https://github.com/pcc-258/glint.git
cd glint
npm run setup        # helper + profile + 权限，一步到位
```

用 DSH 自己的插件命令：

```bash
dsh plugin --profile desktop add git+https://github.com/pcc-258/glint.git
```

这只装包，原生 helper 仍需存在，接着跑：

```bash
node ~/.dsh/local-plugins/glint/scripts/install-helper.mjs
```

卸载：

```bash
curl -fsSL https://raw.githubusercontent.com/pcc-258/glint/main/install.sh | bash -s -- --uninstall
```
</details>

在「系统设置 › 隐私与安全性」里给 **Glint** 打开：

- **辅助功能** — 读无障碍树、投递输入
- **屏幕与系统音频录制** — 窗口截图

然后：

```bash
npm run permissions -- --restart   # 让 helper 重新读取授权
npm run smoke                      # 验证
```

重启 DeepSeek Harness 让插件挂载。

> 录屏权限必须你亲手勾选。Glint 不会也不能替你动 TCC 开关。

## 使用

```
glint_scope      action=window window_id=123      # 锁定到单个窗口
glint_snapshot   window_id=123                    # 读无障碍树
glint_click      window_id=123 element_token=s000003:42
glint_type_text  window_id=123 text="你好" element_token=s000003:44
glint_screenshot window_id=123
```

多步操作优先用 `glint_script`——一次工具调用跑完一串步骤：

```
glint_script code="snap 123 settle=400; click @12; type @4 \"hello\"; key cmd+s"
```

`glint_list_windows` 会给出每个窗口自己的像素 `scale` 以及 `displays` 列表（id、bounds、主屏标记、scale）；
`glint_screenshot display_id=<id>` 可以整屏截某个显示器。窗口的像素坐标始终按该窗口所在屏幕的比例换算，
混合缩放的多屏不再受"上一次截了哪个窗口"影响。

优先用**元素 token**：与分辨率无关、后台可用、不怕窗口被遮挡。
无障碍树为空或不准时（Electron、canvas、游戏）才用截图像素——那是你截图那个窗口的像素，原点左上。

### 换光标

光标是设置项。五个内置主题加自定义 PNG，改完立即生效：

```bash
glint_cursor_theme theme=arrow        # 实心深色箭头 + 白描边（默认）
glint_cursor_theme theme=outline      # 白色箭头 + 细深边
glint_cursor_theme theme=dot          # 圆点 + 光晕
glint_cursor_theme theme=ring         # 空心环
glint_cursor_theme theme=crosshair    # 十字准星

glint_cursor_theme theme=image image_path=/Users/you/cursor.png scale=1.5
glint_cursor_theme open_picker=true   # 弹文件选择器
```

存于 `~/Library/Application Support/DSH Computer Use/cursor.json`。每个主题自带 hotspot
（箭头在尖端、圆点在圆心），换外观点击落点不会偏。

## 工作原理

```
┌──────────────────────────────┐
│ DSH (node)                   │
│  index.js       26 个工具     │
│  lib/helper-client.js        │
└───────────┬──────────────────┘
            │ unix socket, JSON lines, 0600
┌───────────▼──────────────────┐
│ /Applications/Glint.app      │
│  dispatch.rs      请求分发     │
│  cursor.rs        光标覆盖层   │
│  overlay          左上角标记   │
│  access.rs        三级授权     │
│  scope.rs         范围硬边界   │
│  macos / windows  平台实现     │
└──────────────────────────────┘
```

**为什么用 socket 而不是管道。** TCC 把权限归属到*责任进程*。node 直接 spawn 二进制，
权限会算到终端或 DSH 头上，系统设置里根本看不到 Glint。用 LaunchServices 启动让它
成为自己的责任进程。副作用是 helper 跨插件重载存活，光标不会在回合之间闪断。

**为什么授权不会因重编译失效。** macOS 把授权绑定到 designated requirement。
adhoc 签名默认用 cdhash，每次编译都变，授权就丢。显式指定只含 bundle id 的
requirement 后，既不需要证书也不需要密码：

```
designated => identifier "com.local.dsh.computer-use"
```

## 环境要求

- macOS 14+（用了 `SCScreenshotManager`）
- Xcode 命令行工具
- Node 20+

## 已知边界

- 部分应用即使收到投递事件也忽略后台点击。先试 `glint_perform_action`，最后才是 `glint_activate`。
- Electron / Catalyst 的无障碍树可能为空或不准，用截图交叉验证。
- 混合缩放的多显示器按窗口主要所在屏换算。
- Intel Mac 需把 `scripts/build-native.sh` 里的 `TARGET` 改为 `x86_64`。
- 尚未 1.0，协议可用但可能变。

## 开发

```bash
npm run build:native                  # 编译 + 安装
npm run build:native -- --no-install  # 只编译
npm run check                         # 插件加载 + 26 个工具
npm run check:tools                   # 真实 execute 链路
npm run smoke                         # 原生层
npm run demo                          # 端到端：后台输入、验证、关闭
```

改代码前请看 [CONTRIBUTING.md](CONTRIBUTING.md)，安全模型见 [SECURITY.md](SECURITY.md)。

## 许可

MIT
