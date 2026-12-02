# AGENTS.md — SlimKVM 工程开发与发布规范

本文档面向所有参与 **SlimKVM** 开发的 AI Agent 与协作者，约束架构边界、代码规范、验证流程与版本发布要求。改动代码前请先阅读对应章节。

---

## 1. 项目定位与双形态架构

SlimKVM 是面向 Windows 10/11 的局域网点对点加密多机协同工具（无缝跨屏键鼠、60 FPS 远程桌面、文件流式直传、跨机剪贴板与性能监控），采用 Monorepo 双形态结构：

```text
.
├── .github/workflows/
│   ├── ci.yml                  # CI：Core 测试、零 CRT 体积门禁、桌面端前端构建
│   └── release.yml             # Release：自动汇总更新亮点、编包、生成 SHA-256 并发布
├── apps/desktop/               # 【主程序】Tauri v2 + React 19 + Tailwind v4 + @assistant-ui/react
│   ├── src/                    # 前端 7 大页面、一体化无边框顶栏、更新弹窗与图标系统
│   └── src-tauri/              # Tauri v2 Rust 壳（直接通过 Cargo path 链接 slimkvm-core）
├── crates/slimkvm-core/        # 【核心引擎】Rust #![no_std] + alloc + windows-sys（零 CRT）
│   ├── src/                    # 键鼠 Hook、Noise-XX/AES-256-GCM、DXGI/H.264、COM 虚拟文件、本地 WebUI
│   ├── tests/                  # 单元与集成测试（16 项）
│   ├── res/                    # Win32 manifest / rc / 托盘状态图标
│   └── webui/                  # 极简独立版内嵌单文件 WebUI
├── docs/assets/                # README 宣传图等文档视觉资源
├── scripts/check_size.ps1      # 独立版体积门禁与零 CRT DLL 导入检查
├── AGENTS.md                   # 本规范文件
└── README.md                   # 面向用户的中文主说明文档
```

---

## 2. 不可破坏的核心红线（Architecture Invariants）

### 2.1 `crates/slimkvm-core`（零 CRT 核心引擎）
- **保持 `#![no_std]` 与零 CRT 依赖**：严禁引入依赖 VC++ Runtime（`vcruntime` / `ucrtbase` / `msvcp`）或重型第三方加密/网络 crate；系统能力必须直接调用 Windows 内置 DLL（`bcrypt.dll`、`dxgi.dll`、`mfplat.dll`、`ole32.dll` 等）。
- **独立版体积门禁**：`scripts/check_size.ps1` 强制校验独立 `slimkvm.exe` 无禁止 CRT 导入且体积 `<= 512 KB`（目标 `<= 350 KB`）。
- **INI 编码跨语言兼容**：`config.rs` 写入 `config.ini` 时必须确保文件以 UTF-16 LE BOM（`0xFF 0xFE`）开头，保证 `WritePrivateProfileStringW` 在英文/非中文系统代码页下不会损坏中文设备名。
- **单实例互斥**：独立版与 Tauri 桌面版共享命名互斥锁 `Local\SlimKVM`，禁止修改名称破坏互斥语义。
- **允许系统正常息屏与休眠**：禁止在空闲时周期性调用 `SendInput`（会不断重置 Windows 用户空闲计时器）或持有粘性 `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` 电源锁；Hook 存活探针仅在近期存在真实物理输入（`< 15s`）时触发，远端唤醒屏幕仅发送一次性 `ES_DISPLAY_REQUIRED` 脉冲，且系统从休眠恢复（`on_power_resume`）时自动重装 Hook 并重连节点。

### 2.2 `apps/desktop/src-tauri`（Tauri v2 桌面壳）
- **关窗即释内存生命周期**：控制面板窗口收到 `WindowEvent::CloseRequested` 时必须拦截关闭并调用 `win.destroy()` 彻底销毁 WebView2 进程释放内存，同时在 `RunEvent::ExitRequested` 中通过 `api.prevent_exit()` 保持 Rust 核心与系统托盘常驻；仅当托盘主动退出或自更新触发 `APP_QUITTING = true` 时才允许进程真正退出。
- **一体化无边框窗口**：保持 `decorations: false` + `shadow: true`，窗口拖拽区与最小化 / 最大化还原 / 关闭按钮集成在前端顶栏中。
- **自更新安全约束（`src-tauri/src/updater.rs`）**：
  - 使用 Windows 原生 `WinHTTP`（`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`，自动遵循系统代理）与 `slimkvm::net::crypto::Sha256`（Windows CNG），不引入多余 HTTP/TLS crate。
  - 仅允许 `https://` 且目标域名锁定在 `api.github.com`、`github.com`、`*.githubusercontent.com`，禁止 HTTPS→HTTP 降级重定向。
  - 下载资产前拉取 `SHA256SUMS.txt` 并强制核验 SHA-256，校验不匹配时必须立即删除临时文件并中止安装。
  - 自动区分安装版（存在同目录 `uninstall.exe` → 下载 `*-setup.exe`）与绿色版（下载 `*-portable.exe` 并以 `.bak` 备份保护原地替换重启）。

### 2.3 `apps/desktop/src`（前端 UI 与交互规范）
- **设计系统一致性**：基于 `assistant-ui` 的极简高对比度 OKLCH 浅色/深色双主题（`globals.css`），侧边栏可折叠，无原生顶部 Banner。
- **真实组件库要求**：剪贴板推送流与远程桌面悬浮抽屉必须使用真实 `@assistant-ui/react` 原语（要求 `>= 0.15.38`，避免 `0.11.x` 上游 `setGetInitializePromise` 未绑定 `this` 崩溃问题）。
- **图标体系统一**：界面内部图标统一使用 `lucide-react` 原生线性图标（与 `@assistant-ui/react` / Shadcn 极简风格保持一致），不在界面内混入高反差位图或拟物图标。
- **双语同步**：任何新增可见文案必须同时补齐 `src/lib/i18n.ts` 中的 `zh` 与 `en` 键，不允许硬编码未国际化的界面文本。
- **预览模式可用**：`src/lib/api.ts` 保留 `?demo=1` 纯浏览器演示模式，便于在无多台真机环境下进行自动化视觉回归验收。

---

## 3. 本地开发与已知环境注意事项

- **Node.js 版本**：构建 `apps/desktop` 需使用 **Node.js 22+**；前端构建使用 `minify: "terser"` 以规避部分 Windows 沙箱环境下 `esbuild` 清理临时文件报 `Access is denied` 的问题。
- **中文路径编译注意**：若本地克隆路径包含中文目录，Windows 下 `libc` 的 `build.rs` 调用 `rustc` 可能异常退出。执行 Cargo 命令前临时设置纯英文构建目录即可：
  ```powershell
  $env:CARGO_TARGET_DIR = "C:\temp\slimkvm-target"
  ```
- **Git 与隐私卫生**：
  - 本地内部规划文档（`方案-*.md`）、运行态配置/密钥/缓存（`config.ini`、`portable.ini`、`key.bin`、`recv/`）和构建产物（`target/`、`node_modules/`、`dist/`）严禁提交入库。
  - 向公开仓库推送前确认仓库本地 `user.name` / `user.email` 指向公开账号身份，禁止泄露个人或公司内网邮箱与本地绝对路径。

---

## 4. 提交前必做验证清单

改动提交或推送前，按改动范围执行对应检查并确保全部通过：

1. **修改了 `crates/slimkvm-core`**：
   ```powershell
   cd crates/slimkvm-core
   cargo test
   cd ../..
   pwsh -File scripts/check_size.ps1
   ```
2. **修改了 `apps/desktop/src`（前端）**：
   ```powershell
   cd apps/desktop
   npm run build
   ```
   并在浏览器打开 `?demo=1` 确认浅色/深色模式无布局溢出、无截断且控制台 `0` 报错。
3. **修改了 `apps/desktop/src-tauri`（Tauri 壳/更新器）**：
   ```powershell
   cd apps/desktop/src-tauri
   cargo test
   cargo check --release
   ```

---

## 5. Commit 规范与版本发布说明要求

### 5.1 提交信息规范（Conventional Commits）
为保证自动化 Release 能够准确提炼出清晰易懂的变更清单，所有提交信息**必须使用清晰、面向用户可理解的标题前缀**：

- `feat: ...` — 新增功能（例：`feat: 新增上游 GitHub Releases 自动检测与一键更新`）
- `fix: ...` — 问题修复（例：`fix: 修复英文 Windows 下中文主机名写入 INI 乱码问题`）
- `perf: ...` — 性能优化
- `refactor: ...` — 架构重构或目录整理
- `docs: ...` — 文档与视觉资源更新
- `ci:` / `chore:` — CI、发包脚本或依赖维护

### 5.2 每次发布必须附带清晰明了的功能说明
每次发布新版本（推送 `vX.Y.Z` 标签或通过 GitHub Actions `workflow_dispatch` 触发 `SlimKVM Release`）时，**必须确保 Release Notes 包含简洁明了的本次更新功能说明**，该说明会同时展示在 GitHub Releases 页面与桌面端「同步上游发布更新」弹窗中：

1. **推荐做法 A（打附注标签时直接写清更新要点，最直观）**：
   ```powershell
   git tag -a v0.1.1 -m "新增应用内一键检测并升级上游 Release 功能；补充 README Hero 宣传图与项目 Agent 开发规范"
   git push origin v0.1.1
   ```
2. **推荐做法 B（在 GitHub 网页 Actions → `SlimKVM Release` → `Run workflow` 手动发布）**：
   - 在 `summary` 输入框中用一两句话简明写出本版本核心改动。
3. **自动兜底汇总**：
   - `release.yml` 已配置 `fetch-depth: 0`，会自动提取上一个 `v*` 标签到当前提交之间的所有改动，按 **新增功能 / 问题修复 / 优化与重构 / 文档与构建** 分类列出，并附上完整对比链接（`compare/<prev>...<tag>`）与 3 份 Windows 成品下载说明。
4. **版本号同步**：
   - `release.yml` 会自动将标签版本号同步写入 `apps/desktop/src-tauri/tauri.conf.json` 与 `apps/desktop/src-tauri/Cargo.toml`，发布前无需手工多处修改版本号。
