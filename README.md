# MCSM-Auto-Deployer

面向 Minecraft 生态的通用自动部署工具：从 GitHub Releases、Modrinth、CurseForge 或 SpigotMC 获取更新，下载并完成 SHA-256 校验，再通过 **MCSManager 的两步上传协议** 直接上传到 Daemon。支持上传前清理旧版、批量部署以及指定时间统一重启。后端使用 Rust（Axum + Tokio），前端是一套嵌入二进制的可视化控制台。

编译产物是单一静态二进制，部署时不需要 Node.js、数据库或额外运行时。

> GitHub Actions 会在推送到 `main` 或手动触发时自动构建 `x86_64-unknown-linux-musl` 静态二进制，并发布到 GitHub Releases。发布流程见 [Build and Release](.github/workflows/build-release.yml)，下载与安装见「GitHub Actions 自动构建与发布」。

## 功能一览

- 多任务模型：服务端核心、Plugins、Mods、任意其他文件统一配置。
- 多来源：GitHub Releases、Modrinth、CurseForge、SpigotMC（Spiget）。
- 定时轮询；GitHub 支持 **ETag 条件请求**，避免浪费 Rate Limit。
- 流式下载 + 边下边算 SHA-256；GitHub Release 提供 `digest` 时会交叉校验。
- **MCSM 两步上传**：面板只签发一次性凭证，文件字节直传 Daemon，不经过面板 API。
- **MCSM API 节流与冷却重试**：面板调用共享最小间隔，遇到「此操作冷却中」会自动等待并重试；避免上传末尾的 `api/files/move` 偶发失败。
- **Daemon 直传重试**：遇到上传 408/429/5xx 或连接超时时，会等待后重新申请全新上传凭证并重传，避免 `piece at ... failed on all targets` 这类 502 直接终止部署。
- **大文件 URL 下载模式**：达到 `url_download_threshold_mb` 的文件不再直传，而是让 MCSM Daemon 通过来源公开 URL 自行下载到目标路径；URL 下载失败自动回退直传。
- **部署过程可视化**：每张任务卡可打开过程对话框，查看检查、下载、校验、清理、凭证、直传、重命名、重启的实时状态、耗时和 API 重试次数。
- 文件目标自动重命名：例如上传 `lophine-0.9.2.jar` 后移动为 `/server.jar`。
- 目录目标保留资产原名：`/plugins/`、`/mods/`。
- **上传前清理旧版**：支持按目标目录远程文件名正则清理，即使旧文件被手动重命名也能匹配；未配置正则时回退到本地记录的部署路径。
- 批量部署：一次选择多个任务，逐个更新，结束后只登记一次统一重启（按实例分组）。
- 定时统一重启：指定未来时间，到达时间后执行 `restart` 或 `stop → 等待停止 → 启动`。计划持久化，面板重启后仍会继续。
- 单任务仍支持直接重启、「停止 → 等待停止 → 启动」两种即时策略。
- 配置热更新、任务增删改、立即检查、立即更新、实时 SSE 日志。
- **单点登录（SSO）**：OAuth 2.0 / OIDC 授权码登录，无本地账号体系；只有 `authuser.json` 中列出的 `sub` 才能访问后台，未认证/无权限请求统一 403。
- 简洁的控制台界面：浅色 / 深色外观自动跟随系统，卡片式任务面板、底部黑色终端样式的可折叠日志区、设置与批量部署使用弹出面板。

## 界面

控制台按 1080p 设计，顶部为系统状态和全局操作，中部为任务卡片，底部为可折叠 SSE 日志终端。任务类型与来源平台以标签标注，每张卡片展示：

- 类型（核心 / 插件 / 模组 / 其他）与来源平台
- 目标实例与实例内路径
- 当前版本 → 最新版本
- 检查、下载、校验、旧版清理、上传、重启各阶段状态
- 当前资产名、执行错误或下载进度
- 待统一重启标记
- 当前内部动作（URL 下载、申请凭证、直传 Daemon、冷却重试、重命名等）
- 「立即检查」「立即更新」「过程」「编辑」操作

顶部「批量部署」对话框可选择多个任务、指定统一重启时间，并管理/取消已登记的重启计划。每张任务卡的「过程」按钮会打开部署时间线，展示内部步骤、当前动作、耗时、重试次数与失败原因。设置对话框可以修改轮询间隔、MCSM 面板地址、API Key、Daemon 协议、API 操作间隔、冷却/上传重试次数、URL 下载阈值、重启策略、GitHub Token、CurseForge API Key 等。已配置的密钥不会下发到浏览器；留空提交表示保持原密钥。

## 架构

```
GitHub / Modrinth / CurseForge / Spigot
        │  统一解析为 ResolvedArtifact
        ▼
  SourceManager ──► 临时文件 + SHA-256
        │
        ▼
  DeploymentEngine（每个任务一把异步锁）
        │  1. （可选）列出目标目录并删除旧版
        │  2. 申请上传凭证（面板 API）
        │  3. multipart 直传 Daemon（不经过面板）
        │  4. 文件目标：/api/files/move 重命名
        │  5. 立即重启，或标记为待统一重启
        ▼
  MCSManager 实例
        ▲
        │ 统一重启队列（持久化 + 定时执行）
  Axum API + SSE ──► 嵌入式 Web 控制台
```

仓库与核心目录：

```text
.github/workflows/build-release.yml   GitHub Actions 构建 + Release
scripts/run-windows.ps1                Windows 本地构建辅助脚本
scripts/run-windows.cmd                Windows 一键启动入口

src/
├── auth/             SSO 路由、会话、OAuth/OIDC 客户端、认证页面
│   ├── mod.rs
│   ├── middleware.rs
│   ├── pages.rs
│   ├── session.rs
│   └── sso_client.rs
├── main.rs           启动、日志、Axum、优雅退出
├── config.rs         配置模型、校验、归一化
├── state.rs          Arc<AppState>、任务运行时状态、持久化
├── engine.rs         检查 → 下载 → 校验 → 清理 → 上传 → 重启/批量调度
├── api.rs            JSON API、配置热更新、批量部署、重启计划、SSE
├── logs.rs           日志广播与 tracing Layer
├── mcsm/
│   ├── client.rs     两步上传、文件移动、实例重启
│   └── types.rs      MCSM JSON 结构
├── github/
│   └── client.rs     GitHub Releases、ETag、资产选择
├── sources/
│   ├── mod.rs        统一来源抽象、流式下载、SHA-256
│   ├── modrinth.rs   Modrinth v2
│   ├── curseforge.rs CurseForge v1
│   └── spigot.rs     SpigotMC via Spiget
└── web/
    ├── index.html    单页界面（样式内联）
    └── app.js        原生 JS 交互
```

## 快速开始

### 1. 准备 MCSManager

1. 在面板右上角用户设置中生成 API Key。
2. 获取节点 UUID（Daemon ID）和实例 UUID。
3. 确保运行本程序的机器能同时访问面板端口（默认 `23333`）和 Daemon 端口（默认 `24444`）。

### 2. 编辑配置

复制并编辑仓库根目录的 `config.toml`，至少替换：

- `mcsm.base_url`
- `mcsm.api_key`
- 每个任务的 `mcsm_daemon_id`
- 每个任务的 `mcsm_instance_uuid`

如需启用单点登录，还必须填写文件末尾的 `[sso]` 段并将 `enabled = true`；未配置时首页显示配置提示页，API 返回 403。

没有 Node/Python 要求，编辑 TOML 即可：

```bash
cp config.toml config.local.toml
chmod 600 config.local.toml
```

### 3. 本地运行

#### Linux / macOS

```bash
cargo run -- --config config.local.toml
# 或 ./mcsm-auto-deployer --config config.local.toml
```

#### Windows 本地测试（推荐）

Windows 直接 `cargo run` 会使用 **MSVC 的 cl.exe** 编译 `ring` 的 C 代码。如果你遇到 `c1.dll ... D8050`，说明本机 MSVC 工具链无法启动 C 编译器；请改用 Zig + GNU 目标，完全绕开 MSVC：

```powershell
# 一次性准备
rustup target add x86_64-pc-windows-gnu
cargo install cargo-zigbuild

# 构建并启动 Windows 本地版本（推荐，自动绕过 PowerShell 执行策略）
.\scripts\run-windows.cmd

# 指定配置 / 发布模式
.\scripts\run-windows.cmd -Config config.local.toml
.\scripts\run-windows.cmd -Config config.local.toml -Release
```

如果直接运行 `.ps1`，Windows 可能会拦截未签名脚本，请改用：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\run-windows.ps1 -Config config.local.toml
```

手动执行时，等价命令是：

```powershell
cargo zigbuild --target x86_64-pc-windows-gnu
.\target\x86_64-pc-windows-gnu\debug\mcsm-auto-deployer.exe --config config.local.toml
```

脚本会自动安装 Rust 的 GNU 目标、创建 Zig/Cargo 临时目录，并运行生成的 `.exe`。这里构建出来的是 Windows 本地测试程序，不会改变生产目标的 `x86_64-unknown-linux-musl` rustls 静态构建。

浏览器访问 <http://127.0.0.1:8080>。首次启动 4 秒后会执行一次全局检查，之后按 `poll_interval_secs` 轮询。

### Windows 上出现 `ring` / `cl.exe` / `c1.dll` D8050

这不是 Rust 代码错误，而是 MSVC 无法启动 C 编译器（`c1.dll`），发生位置是 `ring` 的 C 源码编译。处理方式：

1. **推荐**：使用上面的 Windows GNU + Zig 方案，完全不调用 MSVC。
2. 如果必须使用 MSVC：从开始菜单打开 **x64 Native Tools Command Prompt for VS 2022**，在同一窗口执行 `cargo build`；若仍报 D8050，请修复或重装 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载，并检查杀毒软件是否拦截 `cl.exe` / `c1.dll`。
3. 单元测试建议在 WSL/Linux 中执行 `cargo test`，避免 Windows C 工具链问题。

## Windows 环境交叉编译静态 Linux 二进制

目标：`x86_64-unknown-linux-musl`，得到不依赖 glibc 的单一可执行文件。

### 前置

1. 安装 Rust（MSVC toolchain 即可）。
2. 安装 [Zig](https://ziglang.org/download/)（Windows 版），把 `zig.exe` 加入 `PATH`。
3. 安装 cargo-zigbuild：

```powershell
rustup target add x86_64-unknown-linux-musl
cargo install cargo-zigbuild
zig version
```

### 编译

```powershell
cd C:\path\to\MCSM-Auto-Deployer

cargo zigbuild --release --target x86_64-unknown-linux-musl
```

产物：

```
target\x86_64-unknown-linux-musl\release\mcsm-auto-deployer
```

在 Linux 上检查静态链接：

```bash
file target/x86_64-unknown-linux-musl/release/mcsm-auto-deployer
# ELF 64-bit LSB executable, x86-64, statically linked, stripped
ldd target/x86_64-unknown-linux-musl/release/mcsm-auto-deployer
# not a dynamic executable
```

### 在 Linux 上直接编译

```bash
sudo apt install musl-tools
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

> `rustls` 默认带 Mozilla WebPKI 根证书；同时启用了系统根证书支持，因此在企业代理 / 自建 CA 环境也能读取本机证书库。

## GitHub Actions 自动构建与发布

工作流文件：[.github/workflows/build-release.yml](.github/workflows/build-release.yml)

触发方式：

- 推送到 `main` 分支；
- 在 Actions 页面手动执行 `workflow_dispatch`。

工作流功能：

1. 从 `Cargo.toml` 读取当前 `version`；
2. 安装 Rust `x86_64-unknown-linux-musl` target、Zig 与 `cargo-zigbuild`；
3. 执行静态构建：`cargo zigbuild --release --target x86_64-unknown-linux-musl`；
4. 将二进制重命名为 `mcsm-auto-deployer-linux-x86_64`，生成 `SHA256SUMS`；
5. 上传 Build Artifact；
6. 创建或更新 GitHub Release `v<version>`，把二进制和校验文件作为 Release 资产，并自动生成 Release Notes。

工作流只使用仓库自带的 `GITHUB_TOKEN`（权限 `contents: write`），不需要额外 Secrets。

### 发布新版本

1. 修改 [Cargo.toml](Cargo.toml) 中的 `version`，例如 `0.2.0`；
2. 提交并推送到 `main`；
3. Actions 完成后，Releases 中会出现或更新 `v0.2.0`。

如果版本号未变化，工作流会使用 `allowUpdates: true` 更新同一个 Release 的资产与说明。

### 从 Releases 安装

在 GitHub Releases 页面下载以下文件：

- `mcsm-auto-deployer-linux-x86_64`
- `SHA256SUMS`

```bash
# 可选：确认下载的是工作流生成的产物
sha256sum -c SHA256SUMS

chmod +x mcsm-auto-deployer-linux-x86_64

# 编辑配置后启动
./mcsm-auto-deployer-linux-x86_64 --config config.toml
```

> Release 构建产物为 Linux x86_64 静态二进制；Windows 本地测试请使用 `scripts/run-windows.cmd`。

## 服务器部署

```bash
sudo useradd --system --home /opt/mcsm-auto-deployer --shell /usr/sbin/nologin mcsmdeploy
sudo mkdir -p /opt/mcsm-auto-deployer/data
sudo cp mcsm-auto-deployer-linux-x86_64 config.toml /opt/mcsm-auto-deployer/
sudo chown -R mcsmdeploy:mcsmdeploy /opt/mcsm-auto-deployer
sudo chmod 600 /opt/mcsm-auto-deployer/config.toml
```

`/etc/systemd/system/mcsm-auto-deployer.service`：

```ini
[Unit]
Description=MCSM-Auto-Deployer
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=mcsmdeploy
Group=mcsmdeploy
WorkingDirectory=/opt/mcsm-auto-deployer
ExecStart=/opt/mcsm-auto-deployer/mcsm-auto-deployer-linux-x86_64 --config /opt/mcsm-auto-deployer/config.toml
Restart=on-failure
RestartSec=5
Environment=RUST_LOG=info,mcsm_auto_deployer=debug
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/opt/mcsm-auto-deployer
UMask=0077

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now mcsm-auto-deployer
sudo journalctl -u mcsm-auto-deployer -f
```

### Nginx 反向代理 / SSE

```nginx
server {
    listen 443 ssl http2;
    server_name deploy.example.com;

    # 建议额外加 auth_basic，见“安全”
    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # SSE /api/logs/stream 必须关闭缓冲
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 3600s;
    }
}
```

## 配置参考

```toml
[server]
bind = "0.0.0.0:8080"           # 改这个需要重启进程
poll_interval_secs = 600         # 30–86400；最小 30 防止滥用 GitHub 限额
state_file = "data/state.json"   # 已部署版本持久化
log_history = 500                # 控制台保留日志条数

[mcsm]
base_url = "http://127.0.0.1:23333"
api_key = "YOUR_MCSM_API_KEY"
timeout_secs = 180
restart_mode = "restart"         # restart | stop_then_open
# daemon_scheme = "http"         # 面板 HTTPS、节点 HTTP 时显式指定
accept_invalid_certs = false     # 仅自签名内网建议开启
api_min_interval_ms = 800        # 面板 API 最小间隔；并发部署可调到 1000–1500
api_retry_attempts = 4           # 冷却 / Daemon 5xx 上传的总尝试次数（1–10）
url_download_threshold_mb = 8    # 文件达到此大小改用 Daemon URL 下载；0 关闭
allowed_daemon_hosts = []        # 可选：限制 passport 返回的 Daemon 主机，空表示不限制
cleanup_max_files = 5            # 单次 cleanup_old 最多删除的文件数

[github]
token = ""                       # 可留空；建议配置 PAT 提高限额
api_base = "https://api.github.com"
user_agent = "MCSM-Auto-Deployer/1.0.0"

[providers]
modrinth_base = "https://api.modrinth.com/v2"
curseforge_base = "https://api.curseforge.com/v1"
curseforge_api_key = ""          # CurseForge 来源必填
spiget_base = "https://api.spiget.org/v2"
user_agent = "MCSM-Auto-Deployer/1.0.0"

[sso]
enabled = false
protocol = "oidc"                # oidc | oauth2
authorize_url = "https://sso.example.com/authorize"
token_url = "https://sso.example.com/token"
userinfo_url = "https://sso.example.com/userinfo"
logout_url = "https://sso.example.com/logout"
client_id = "YOUR_CLIENT_ID"
client_secret = "YOUR_CLIENT_SECRET"
redirect_uri = "https://your-host/auth/callback"
scope = "openid profile"
session_ttl_seconds = 3600

[[tasks]]
id = "lophine-core"              # 可省略，程序会从 name 生成稳定 slug
name = "Lophine 服务端核心"
category = "core"                # core | plugin | mod | other；省略时按路径推断
enabled = true
source_type = "github"           # github | modrinth | curseforge | spigot
source = "LophineLabs/Lophine"   # 仓库 / 项目 slug / 项目 ID / 资源 ID
asset_regex = '^lophine-.*\.jar$'
include_prerelease = false
mcsm_daemon_id = "DAEMON_UUID"
mcsm_instance_uuid = "INSTANCE_UUID"
mcsm_target_path = "/server.jar" # 文件目标：上传后重命名
restart = true
cleanup_old = false

[[tasks]]
id = "essentialsx-plugin"
name = "EssentialsX 基础插件"
category = "plugin"
enabled = true
source_type = "github"
source = "EssentialsX/Essentials"
asset_regex = '^EssentialsX-.*\.jar$'
mcsm_daemon_id = "DAEMON_UUID"
mcsm_instance_uuid = "INSTANCE_UUID"
mcsm_target_path = "/plugins/"    # 目录目标：保留资产文件名
restart = true
cleanup_old = true
cleanup_regex = '^EssentialsX-.*\.jar$'
```

### 单点登录（SSO）

本项目没有本地账号、密码表单或注册入口，认证全部委托给外部 OAuth 2.0 / OIDC 提供方。

#### 行为

- 未认证访问 `/`：SSO 配置完整时显示「正在尝试连接单点登录」过渡页，并自动跳转 `/auth/login`；配置缺失时显示「单点登录尚未配置」提示页（HTTP 200）。
- 未认证访问其他页面：返回 403 页面，不会自动重定向。
- 未认证访问 `/api/*`：返回 403 JSON，例如：

```json
{"error":"未通过单点登录认证","code":"sso_required"}
```

- SSO 未配置时 API 返回：

```json
{"error":"单点登录尚未配置","code":"sso_not_configured"}
```

- 回调失败、用户取消、Token/UserInfo 错误：显示失败页，可点击「重试」。
- 会话有效期由 `session_ttl_seconds` 控制；会话保存在进程内存中，使用 HttpOnly + SameSite=Lax Cookie，HTTPS（或 `X-Forwarded-Proto: https`）时附加 Secure。
- `/auth/logout` 清除本地会话，并按配置跳转 `logout_url`。

#### 授权用户列表 `authuser.json`

SSO 认证成功只代表身份有效；用户还必须出现在与 `config.toml` 同级的 `authuser.json` 中，才允许访问后台、调用 `/api/*` 和修改配置。

仓库根目录跟踪的 `authuser.json` 只保存占位示例（不含真实 `sub`）；实际部署时请在同目录的 `authuser.json` 中替换占位值，并避免把真实用户标识提交到 Git（可通过 `git update-index --skip-worktree authuser.json` 或仅在生产机本地修改配置与用户列表来隔离）。

支持两种格式：

```json
["user-sub-1", "user-sub-2"]
```

或带有可选显示名的对象格式：

```json
{
  "users": [
    "user-sub-1",
    { "sub": "user-sub-2", "name": "User Two", "role": "viewer" }
  ]
}
```

- `sub` 必须与 UserInfo 返回的 `sub` 完全一致，区分大小写。
- `name` 仅作说明，当前不参与鉴权。
- 可选 `role`：`viewer` 只读，不能写配置、部署或重启；`operator` / `admin` 可写；字符串数组项默认 `admin`。
- 文件必须与启动参数 `--config` 使用的配置文件在同一目录；例如 `config.local.toml` 对应同目录的 `authuser.json`。
- 文件缺失、JSON 无效或没有有效 `sub` 时，所有 SSO 用户都会被拒绝，不会降级放行。
- 所有写请求还必须通过 CSRF 双提交校验（`mcsm_csrf` Cookie + `X-CSRF-Token`）；浏览器 UI 已自动携带，脚本调用 API 时需自行读取 Cookie 并加头。
- 每次请求都会重新读取该文件，修改后无需重启或重新登录即可生效。
- 无权限页面是 403；`/api/*` 返回 JSON：

```json
{"error":"当前 SSO 用户无权访问后台","code":"no_permission"}
```

- 建议设置文件权限为 `chmod 600 authuser.json`；仓库中的 `authuser.json` 仅含占位示例，不要把真实 `sub` 提交到 Git。

#### 配置要求

1. 将 `enabled` 改为 `true`。
2. 填写 `authorize_url`、`token_url`、`userinfo_url`、`logout_url`、`client_id`、`client_secret`。
3. `redirect_uri` 必须与 SSO 后台登记的回调地址完全一致，例如 `https://your-host/auth/callback`。
4. `scope` 至少包含提供方要求的范围；OIDC 通常使用 `openid profile`。
5. 所有 `YOUR_*`、`your-host`、`sso.example.com` 等占位值都视为未配置，会显示配置提示页。

启动时会以 `WARN` 输出缺失字段名（不输出字段值）；运行期每次发起登录、回调和入口请求都会重新校验配置。手工修改 `config.toml` 后需要重启进程；如果通过受保护的 `POST /api/config` 热更新，则可直接刷新恢复。

#### 当前实现边界（待确认）

- 当前支持 **OAuth 2.0 / OIDC 授权码流程**；CAS、SAML 未实现，配置为这些协议时会显示未配置/失败页。
- 用户标识优先读取 UserInfo 的 `sub`，其次 `preferred_username`、`email`、`name`；未做提供方专属字段映射。
- 未在本地校验 OIDC `id_token` 签名，认证结果以 Token + UserInfo 端点为准；如提供方要求严格 ID Token 校验，需要按提供方文档补充。
- 未实现 PKCE、OIDC discovery 或提供方专属登出回调参数；`logout_url` 按配置原样跳转。以上属于文档未明确的「待确认」项。
- 会话为单进程内存存储。多实例部署需要粘性会话或共享会话存储，否则同一用户可能随机遇到 403；当前版本不支持多实例共享会话。

### 目标路径语义

| `mcsm_target_path` | MCSM `upload_dir` | 最终文件 |
| --- | --- | --- |
| `/server.jar` | `/` | 上传 `资产名.jar` 后移动成 `/server.jar` |
| `/plugins/` | `/plugins` | `/plugins/资产名.jar` |
| `/mods/` | `/mods` | `/mods/资产名.jar` |
| `/config/extra.yml` | `/config` | 上传后移动成 `/config/extra.yml` |

### 来源平台字段

| `source_type` | `source` 含义 | 必需配置 |
| --- | --- | --- |
| `github` | `owner/repo` | 可选 GitHub Token（提高限额） |
| `modrinth` | 项目 slug 或 project ID，如 `fabric-api` | 无 |
| `curseforge` | 数字项目 ID，如 `306612` | `providers.curseforge_api_key` |
| `spigot` | 数字 Spigot 资源 ID，如 `9089` | 无；通过 Spiget 访问 |

- Modrinth / CurseForge 可使用 `game_versions = ["1.21.1"]` 和 `loaders = ["fabric"]` 过滤版本；字段留空表示不筛选。
- CurseForge 文件若作者禁用了第三方下载，API 的 `downloadUrl` 会为空；程序会明确报错，无法绕过。
- Spigot 资源若为“外部托管”（Spiget 只返回外部页面 URL），无法保证直接下载文件；请改用该项目的 GitHub 或 Modrinth 来源。
- 旧版配置字段 `github_repo` 仍然兼容（会映射到 `source`），但保存后统一写为 `source`。

### 旧版文件清理（`cleanup_old`）

启用后，在 SHA-256 校验通过之后、上传新版之前：

1. 调用 MCSM `GET /api/files/list` 列出目标目录；
2. 用 `cleanup_regex` 匹配**服务器上的远程文件名**，而不是 GitHub Asset 名；
3. 排除即将上传的新文件名后，调用 `DELETE /api/files` 删除旧文件；
4. 上传新版。

因此即使旧文件在服务器上被管理员重命名，只要名称仍符合 `cleanup_regex`，也能被清理。若未填写正则，则仅尝试删除本地状态记录的上次部署路径（文件被重命名时可能找不到）。为避免误删，`cleanup_old` 只允许目录目标，且不会删除目录或未匹配文件。

### 资产正则

`asset_regex` 匹配候选资产的文件名，而不是 Release Tag / 版本号。TOML 字面量字符串（单引号）中 `\.` 只写一次即可：

```toml
asset_regex = '^fabric-api-.*\.jar$'
```

- GitHub：从最新 Release 向旧遍历，返回第一个匹配文件；必填。
- Modrinth / CurseForge：在同一版本的文件列表中选 primary 或第一个匹配项；可留空表示匹配任意文件。
- Spigot：使用资源名生成稳定 `.jar` 文件名，`asset_regex` 不参与选择。
- `include_prerelease = true` 时 GitHub 接受 prerelease，Modrinth 接受 beta/alpha，CurseForge 接受 beta/alpha 文件。

## 内容平台凭据

- **GitHub**：`[github].token` 可选；匿名 API 限额较低。
- **Modrinth**：无需 Key，但必须提供可识别的 `providers.user_agent`。
- **CurseForge**：需要 [CurseForge for Studios](https://console.curseforge.com/) 的 API Key，填入 `[providers].curseforge_api_key` 或设置对话框。程序使用 `GET /v1/mods/{id}/files` 获取文件，并读取 `downloadUrl`。
- **SpigotMC**：通过 Spiget 社区 API；无需 Key。Spiget 只能保证 Spigot 托管文件的直链；外部托管或需要登录的资源可能失败，见“已知边界”。

## 网页使用说明

1. **新增任务**：点击「更新通道」标题右侧的「新建任务」按钮。
2. **选择来源平台**：GitHub / Modrinth / CurseForge / SpigotMC。来源标识会随平台切换提示（`owner/repo`、项目 slug、数字项目 ID 或 Spigot 资源 ID）。
3. **选择任务类型**：核心 / 插件 / 模组 / 其他。选择「自动识别」时：
   - 目标以 `.jar` 结尾且不在 `/plugins/`、`/mods/` 下 → 核心；
   - 路径含 `/plugins/` → 插件；
   - 路径含 `/mods/` → 模组；
   - 其余 → 其他。
4. **平台筛选**：Modrinth / CurseForge 可填写逗号分隔的 Minecraft 版本与加载器，例如 `1.21.1` 和 `fabric, neoforge`。
5. **资产正则**：GitHub 必填；Modrinth / CurseForge 可选；Spigot 会隐藏此字段。
6. **Daemon / 实例 UUID**：从 MCSManager 面板 URL 或实例详情中获取。
7. **目标路径**：以 `/` 结尾或最后一段没有扩展名表示目录；否则是文件路径。
8. **旧版清理**：目录任务可开启。填写清理正则时会按**远程文件名**删除旧版，适合旧文件已被重命名的情况；留空时只按本地记录的上次部署路径清理。
9. **立即检查**：只解析来源并更新「最新版本」，不下载文件。
10. **立即更新**：完整执行下载 → 校验 → （可选清理）→ 上传 → 重启。按钮进入 loading，状态通过 2.5 秒轮询与 SSE 实时更新。
11. **批量部署**：顶部「批量部署」按钮，勾选多个任务并指定统一重启时间。批量期间不逐个重启；结束后按实例登记一条计划重启。
12. **统一重启计划**：批量部署对话框中可查看所有待执行/最近完成的重启计划并取消 pending 计划；任务卡片会显示「待统一重启」。
13. **筛选器**：全部 / 有更新 / 执行中 / 异常。
14. **设置**：修改轮询间隔、MCSM 凭据、GitHub Token、CurseForge API Key 等。密钥字段留空表示保持原值。
15. **日志面板**：底部可折叠，SSE 断线会自动重连。

## HTTP API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/health` | 健康检查 |
| GET | `/api/status` | 系统信息 + 所有任务运行时状态 |
| GET | `/api/config` | 配置（密钥脱敏为 `""`，并带 `api_key_set` / `token_set` / `curseforge_api_key_set` / `client_secret_set`） |
| POST | `/api/config` | 热更新配置，写回 TOML；空密钥表示保留原密钥 |
| POST | `/api/check-all` | 全局检查（异步，202 语义） |
| POST | `/api/batch/update` | 批量部署，body 必含 `task_ids`、`restart_at`（Unix ms），可选 `restart_mode` |
| GET | `/api/restarts` | 查看统一重启计划 |
| POST | `/api/restarts` | 单独登记统一重启 |
| DELETE | `/api/restarts/{id}` | 取消待执行的重启计划 |
| POST | `/api/tasks/{id}/check` | 立即检查单个任务 |
| POST | `/api/tasks/{id}/update` | 立即完整部署单个任务 |
| GET | `/api/logs/stream` | SSE 日志流 |

所有耗时接口立即返回「已受理」，实际进度通过状态接口/SSE 观察；这保证关闭浏览器不会取消部署。

所有 `/api/*` 路由都经过 SSO 中间件：无有效会话返回 403 JSON，不会跳转到 SSO；SSO 未配置时 `code` 为 `sso_not_configured`。

## MCSM 两步上传边界（实现说明）

第一步，面板：

```
POST {panel}/api/files/upload?apikey=...&upload_dir=/plugins&daemonId=...&uuid=...
X-Requested-With: XMLHttpRequest
```

返回 `password` + `addr`（新版）或 `uploadAddress`（旧版）。

第二步，Daemon：

```
POST {daemon}/upload/{password}?overwrite=true
X-Requested-With: XMLHttpRequest
Content-Type: multipart/form-data

file=@artifact.jar
```

文件字节**绝不**提交到面板的 `/api/files/upload`。

> **MCSM 操作冷却**：面板对文件移动/删除等操作有独立限速。程序会在所有面板 API 之间强制 `api_min_interval_ms` 间隔；若仍收到「此操作冷却中，约 N 秒后可继续操作」，会解析 N 秒并自动重试（`api_retry_attempts`），日志和任务「过程」对话框会显示等待与重试次数。

> **Daemon 直传重试**：若 `/upload/{password}` 返回 502（例如 `piece at 8388608 failed on all targets`）、503、504、429、408 或连接超时，程序会按指数退避重新申请上传凭证并重传。每次重试都使用新凭证，避免一次性密码失效；401/403/404 等确定性错误不会重试。

> MCSM 面板可能返回 `ws://` 或 `wss://` 形式的 Daemon 地址（Socket.IO 使用）。程序会按官方前端的转换逻辑将 `wss://` 转为 `https://`、`ws://` 转为 `http://`，再 POST 到 `/upload/{password}`；文件上传本身仍是 HTTP(S) multipart 请求。

- **文件目标重命名**：上传后通过面板 `PUT /api/files/move` 将资产移动到目标路径，例如 `/lophine-0.9.2.jar` → `/server.jar`。该能力始终启用，不需要额外开关。
- **旧版清理**：如果任务开启 `cleanup_old`，在下载和 SHA-256 校验完成后、上传前，通过 `GET /api/files/list` 列出目录，再通过 `DELETE /api/files` 删除匹配的旧文件。删除前会排除即将上传的新文件名。
- **重启**：单任务立即执行 `/api/protected_instance/restart`（或 stop → 等待 status=0 → open）；批量任务先跳过重启，全部结束后把统一重启计划持久化，由独立调度器在指定时间执行一次。
- **大文件 URL 下载**：文件大小达到 `url_download_threshold_mb` 且来源提供公开 URL 时，调用面板 `POST /api/files/download_from_url`，Daemon 直接写入最终目标路径；之后轮询 `GET /api/files/status` 的 `downloadTasks`（0 下载中、1 完成、2 失败）。失败会自动回退到常规直传。URL 模式仍会先在本地下载并校验 SHA-256，确保完整性和回退能力。

核心实现带详细边界注释，见 `src/mcsm/client.rs` 与 `src/engine.rs`。

## 安全建议

- 控制台没有本地账号/密码登录，认证由外部 SSO 负责；`POST /api/config` 仍能修改任务和访问凭据。生产环境请：
  - 启用并正确配置 SSO；
  - 只监听 `127.0.0.1` 或通过 Nginx / Caddy 暴露；
  - 防火墙限制端口；
  - 不把面板 API Key 暴露给公网。
- 仓库中的 `config.toml` 只保存占位示例；真实配置请放在 `config.local.toml`（已被 `.gitignore` 忽略），并保持 `chmod 600`。
- SSO 日志只记录缺失字段名或错误类型，不记录 client_secret、access_token、session id 或 user sub。
- `authuser.json` 是本地访问控制文件，建议 `chmod 600`；仓库中的示例只含占位符，真实 `sub` 不要提交；`sub` 不匹配与文件损坏都会拒绝访问。
- `/api/*` 写请求要求 CSRF Token；所有页面响应带 CSP、`X-Frame-Options: DENY`、`Referrer-Policy` 等安全头。管理台已移除 Tailwind/DaisyUI/Google Fonts 第三方 CDN，只使用嵌入式资源。
- 直传 Daemon 不再携带面板 API Key；MCSM Daemon 的 `/upload/{password}` 以一次性 passport 鉴权（源码 `http_router.ts` 不读取 apikey），面板 API Key 只发给面板。
- MCSM HTTP 客户端只允许同一主机的重定向（最多 3 次），允许 HTTP→HTTPS 同主机跳转，但拒绝跨主机重定向。
- 可通过 `mcsm.allowed_daemon_hosts` 限制 passport 返回的 Daemon 主机。
- 配置文件与状态文件采用临时文件 + 备份替换；配置/状态临时文件在 Unix 上以 0600 创建。
- 如果密钥曾经进入 Git 历史，必须立即在对应平台轮换，并用 `git filter-repo` / BFG 清理历史；仅删除当前文件或加入 `.gitignore` 不能撤回历史中的密钥。
- Web UI 从不接收真实密钥；GET 配置时密钥永远为空。
- 建议使用最小权限的 MCSM 子账号 API Key，只授予目标实例的文件/实例权限。
- 开启 `accept_invalid_certs` 会关闭 TLS 校验，仅限自签名内网。

## 已知边界

- GitHub/Modrinth/CurseForge 每个版本只取第一个匹配资产；不做多文件/多附件安装。
- 目录任务默认保留资产原名；启用 `cleanup_old` 可清理旧版，但清理正则由用户负责，过宽的正则会误删文件。
- 清理发生在新版上传之前：若随后上传失败，旧文件不会自动恢复；重要实例请先备份并先在测试实例验证清理正则。
- 文件任务会覆盖目标文件，不提供回滚/备份。重要服务器建议配合世界与配置备份。
- CurseForge 中作者禁用第三方分发的文件没有 `downloadUrl`，无法自动下载。
- Spigot 通过 Spiget 社区 API 访问，仅保证 Spigot 托管文件可下载；外部托管资源会给出明确错误。部分资源可能触发 Cloudflare/登录限制，建议优先使用项目的 GitHub 或 Modrinth 来源。
- URL 下载模式要求 Daemon 能直接访问来源公开 URL；私有 GitHub 仓库的 `browser_download_url` 通常不可匿名访问，会自动回退本地下载后直传。URL 模式仍会占用本机一次下载和临时磁盘空间，用于 SHA-256 校验与回退。
- 统一重启每个实例同一时间只保留一条 pending 计划；重复登记会合并。计划时间早于批量任务完成时会自动顺延至少 5 秒。
- 轮询间隔硬下限为 30 秒，避免无意义的 Rate Limit 消耗。
- 页面样式依赖 Google Fonts、Tailwind CSS 4 Browser、DaisyUI 5 的 CDN；核心布局同时有内联 fallback CSS，CDN 不可用时仍可操作，但字体和少数 DaisyUI 细节会退化。

## 开发

```bash
cargo fmt
cargo check
cargo test
cargo zigbuild --release --target x86_64-unknown-linux-musl
```

> 当前 GitHub Actions 只负责构建静态二进制并发布 Release，不执行测试；提交前请自行运行 `cargo fmt --check`、`cargo test`，或在单独的 CI 中增加测试作业。

仓库的 `.gitignore` 已忽略 `target/`、`dist/`、`data/`、本地配置（`config.*.toml`，但保留占位示例 `config.toml` 与 `authuser.json`）、日志、IDE 配置和本地浏览器测试目录。

在 Windows 上，`cargo check` / `cargo test` 同样会触发 `ring` 的 MSVC C 编译；如遇到 D8050，可先执行 `cargo zigbuild --target x86_64-pc-windows-gnu` 验证编译，或使用 WSL/Linux 运行完整测试。只启动应用请用 `scripts/run-windows.cmd`。

环境变量：

- `MCSM_CONFIG`：配置文件路径，默认 `config.toml`。
- `RUST_LOG`：日志过滤，默认 `info,mcsm_auto_deployer=debug`。

单测位于各模块底部，覆盖：

- 目标路径归一化、类型推断与旧文件清理限制；
- 文件 / 目录上传目标解析与上传后重命名；
- 新旧上传凭证 URL 构造；
- GitHub Release 资产匹配与预发布跳过；
- Modrinth 游戏版本/加载器筛选；
- CurseForge 加载器映射；
- Spigot 外部托管检测；
- 配置 slug 行为。

集成验证建议使用本地 mock（避免真实下载和重启生产实例），覆盖以下链路：四种来源解析 → 下载 SHA-256 → 旧文件列表/删除 → 两步上传 → 文件重命名 → 批量部署 → 统一重启。

## License

MIT
