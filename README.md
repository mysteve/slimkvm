<p align="center">
  <img src="apps/desktop/src/assets/icons/app.png" width="76" height="76" alt="SlimKVM Logo" />
</p>

<h1 align="center">SlimKVM</h1>

<p align="center">
  <strong>用一套键鼠无缝控制多台 Windows 电脑</strong><br />
  局域网点对点加密 · 60 FPS 远程桌面 · 文件流式直传 · 跨机剪贴板同步 · 关窗即释内存
</p>

<p align="center">
  <a href="https://github.com/mysteve/slimkvm/releases/latest">
    <img src="https://img.shields.io/github/v/release/mysteve/slimkvm?style=flat-square&color=10b981&label=Release" alt="Latest Release" />
  </a>
  <a href="https://github.com/mysteve/slimkvm/actions/workflows/ci.yml">
    <img src="https://img.shields.io/github/actions/workflow/status/mysteve/slimkvm/ci.yml?style=flat-square&label=CI" alt="CI Status" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0ea5e9?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Stack-Rust%20%2B%20Tauri%20v2%20%2B%20React%2019-18181b?style=flat-square" alt="Tech Stack" />
</p>

<p align="center">
  <img src="docs/assets/hero-banner.webp" width="100%" alt="SlimKVM 多机跨屏协同与加密传输展示图" />
</p>

---

## SlimKVM 是什么？

如果你桌面上同时放着台式机、笔记本或测试机，每次切换都要换鼠标、拿 U 盘拷文件、用微信传一段代码，**SlimKVM** 就是为了解决这些麻烦而生的：

- **完全跑在局域网里**：电脑之间直接点对点通信，不经过任何云端服务器，延迟通常只有 1–3 毫秒。
- **开箱即安全**：首次配对只需核对 6 位数字验证码，后续全部键鼠、画面、文件和剪贴板数据均自动走端到端加密（X25519 + Noise-XX + AES-256-GCM）。
- **后台几乎不占内存**：桌面端采用 **Tauri v2** 架构，**关闭控制面板窗口时会彻底销毁 WebView2 渲染进程**，只保留轻量的 Rust 核心常驻系统托盘；需要操作时双击托盘即可秒开。

---

## 核心功能一览

| 功能模块 | 你能用它做什么 |
| --- | --- |
| **无缝跨屏键鼠（KVM）** | 支持 2–8 台 Windows 电脑组成 4×2 屏幕网格，鼠标滑过屏幕边缘自动切到相邻电脑；底层独立 Hook 线程防卡键。 |
| **60 FPS 加密远程桌面** | GPU 硬件采集与 H.264 编码（DXGI + Media Foundation，自动兼容软编/JPEG），支持全屏操控、动态切换分辨率/码率/帧率与悬浮控制条。 |
| **文件直传 & 虚拟粘贴** | 把文件直接拖进远程画面或传输页即可加密流式发送（不爆内存、带 SHA-256 校验）；也支持在 A 电脑 `Ctrl+C` 文件、B 电脑资源管理器直接 `Ctrl+V` 粘贴。 |
| **剪贴板实时同步与推送** | 自动同步纯文本、截图与文件，同时内置基于 `@assistant-ui/react` 的剪贴板快捷推送流，可一键发文本到单台或全部在线设备。 |
| **性能监控面板** | 实时查看本机与远端的 CPU、内存占用、加密收发吞吐、远程帧率与各设备延迟（RTT）。 |
| **现代一体化桌面端** | 无原生顶栏的一体化无边框窗口，支持浅色 / 深色主题、中英文切换与可折叠侧边栏。 |

---

## 两种构建形态

本项目提供同一套 Rust 核心引擎驱动的两种运行形态，按需选择：

| 形态 | 所在目录 | 技术栈 | 体积 | 适合场景 |
| --- | --- | --- | --- | --- |
| **桌面控制端（推荐）** | `apps/desktop` | Tauri v2 + React 19 + Tailwind CSS v4 + `@assistant-ui/react` | ~5.4 MB 单文件 | 日常主力使用，体验完整现代界面与无边框一体化窗口 |
| **极简独立版** | `crates/slimkvm-core` | 纯 Rust `#![no_std]` + Win32 系统 DLL（零 CRT 依赖） | ~350 KB 单文件 | 极致精简环境或仅需后台核心 + 内置单文件网页控制面板 |

---

## 项目目录结构

```text
slimkvm/
├── .github/
│   └── workflows/
│       ├── ci.yml                 # GitHub Actions：自动跑 Rust 核心测试、体积门禁与前端构建检查
│       └── release.yml            # GitHub Actions：打 tag 自动编译 Windows 安装版/绿色版/极简版并发布 Release
├── apps/
│   └── desktop/                   # 【主程序】Tauri v2 桌面控制端
│       ├── public/                # 静态图标（favicon）
│       ├── src/                   # React 19 + Tailwind v4 + @assistant-ui/react 前端源码
│       │   ├── assets/icons/      # 自定义应用与功能图标
│       │   ├── components/        # 应用外壳、无边框顶栏、剪贴板推送流与通用 UI 组件
│       │   ├── lib/               # API/Tauri 桥接、双语文案、键盘扫描码与类型定义
│       │   ├── pages/             # 7 大功能页面（远程桌面、传输、监控、拓扑、设备、选项、快捷键）
│       │   └── styles/            # 浅色/深色 OKLCH 主题样式
│       └── src-tauri/             # Tauri v2 Rust 桌面壳（直接链接 crates/slimkvm-core）
├── crates/
│   └── slimkvm-core/              # 【核心引擎】零 CRT Rust #![no_std] 底层实现
│       ├── res/                   # Windows 资源文件（清单、对话框与托盘状态图标）
│       ├── src/                   # 键鼠 Hook、加密网络、DXGI/H.264 远控、文件直传、剪贴板、本地 WebUI
│       ├── tests/                 # 加密、协议、WIC、COM 虚拟文件等 16 项集成测试
│       └── webui/                 # 极简独立版使用的内嵌单文件 WebUI
├── docs/
│   └── assets/
│       └── hero-banner.webp       # README 顶部 16:9 视觉宣传图
├── scripts/
│   └── check_size.ps1             # 极简独立版体积与零 CRT 依赖检查脚本
├── .gitignore
├── AGENTS.md                      # AI Agent 与协作者工程开发与发布规范
└── README.md
```

---

## 常用快捷键

| 快捷键 | 作用 |
| --- | --- |
| `Ctrl + Alt + Home` | 立即把键鼠控制权拉回本机 |
| `Ctrl + Alt + ← / →` | 切换到左侧 / 右侧相邻电脑 |
| `Ctrl + Alt + 1 … 8` | 直接切换到指定编号的电脑 |
| `Ctrl + Alt + V` | 下载远端剪贴板文件到本地 `recv` 目录并复制到剪贴板 |
| `Ctrl + Alt + S` | 框选区域截图并直接推送到目标电脑剪贴板 |
| `Ctrl + Alt + End` | 向当前受控远端发送 `Ctrl+Alt+Del`（SAS） |
| `Ctrl + Alt + ScrollLock` | 锁定 / 解锁键鼠在本机（防止误触跨屏） |
| `[` | 在控制面板中折叠 / 展开左侧导航栏 |

---

## 快速上手与下载

### 直接下载成品（推荐）

前往右侧 **[Releases 页面](https://github.com/mysteve/slimkvm/releases)** 即可直接下载 Windows 64 位预编译成品，无需安装开发环境：

- `SlimKVM-vX.Y.Z-win64-setup.exe`：桌面端标准安装程序（带开始菜单与卸载项，推荐）
- `SlimKVM-vX.Y.Z-win64-portable.exe`：桌面端绿色单文件（双击即用）
- `SlimKVM-Lite-vX.Y.Z-win64.exe`：极简独立版（~350 KB 零 CRT 依赖）

---

## 本地构建指南

### 环境要求

- **操作系统**：Windows 10 / 11（64 位，系统已内置 Edge WebView2）
- **Rust 工具链**：Rust stable（MSVC 目标，需安装 Visual Studio C++ 生成工具）
- **Node.js**：`22+`（构建桌面端前端时使用）

### 1. 构建 Tauri v2 桌面控制端（推荐）

```powershell
# 进入桌面端目录并安装前端依赖
cd apps/desktop
npm install

# 编译 React 前端产物
npm run build

# 编译 Tauri v2 发布版单文件可执行程序
cd src-tauri
cargo build --release
```

编译完成后，可执行文件位于：

```text
apps/desktop/src-tauri/target/release/slimkvm-desktop.exe
```

> **提示**：如果你的本地克隆路径包含中文目录，Windows 下部分依赖的构建脚本可能会遇到路径兼容问题。编译前临时指定一个纯英文缓存目录即可：
> ```powershell
> $env:CARGO_TARGET_DIR = "C:\temp\slimkvm-target"
> cargo build --release
> ```

### 2. 开发模式预览（热更新）

如果想边改界面边实时看效果：

```powershell
cd apps/desktop
npm run dev
```

浏览器打开 `http://127.0.0.1:1420/?demo=1` 即可在无需配对多台真机的情况下预览全部 7 个页面与交互效果。

### 3. 运行核心测试 / 编译极简独立版

```powershell
# 运行 Rust 核心单元测试与集成测试
cd crates/slimkvm-core
cargo test

# 回到仓库根目录，编译极简独立版 slimkvm.exe 并检查体积与零 CRT 依赖
cd ../..
pwsh -File scripts/check_size.ps1
```

---

## 便携模式（绿色免安装）

在 `slimkvm-desktop.exe`（或 `slimkvm.exe`）同目录下新建一个空文件 `portable.ini`，程序就会将配置（`config.ini`）、DPAPI 加密密钥（`key.bin`）、日志和接收缓存（`recv/`）全部保存在程序旁边，而不是 `%APPDATA%\SlimKVM`，方便拷进 U 盘随身带走。

---

## 安全与隐私说明

- **本地控制接口鉴权**：内置本地服务仅监听 `127.0.0.1`，每次启动随机生成 128-bit 会话令牌，并校验 `Host` / `Origin` 白名单。
- **端到端加密**：使用 Windows 系统原生加密库（CNG `bcrypt.dll`）实现 X25519 密钥交换、Noise-XX 握手与 AES-256-GCM 帧加密。
- **本机密钥保护**：长期私钥由 Windows DPAPI 绑定当前用户加密保存，不以明文落盘。
