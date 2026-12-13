const SAMPLE_CONFIG: &str = r#"[sso]
enabled = true
protocol = "oidc"
authorize_url = "https://sso.example.com/authorize"
token_url = "https://sso.example.com/token"
userinfo_url = "https://sso.example.com/userinfo"
logout_url = "https://sso.example.com/logout"
client_id = "YOUR_CLIENT_ID"
client_secret = "YOUR_CLIENT_SECRET"
redirect_uri = "https://your-host/auth/callback"
scope = "openid profile"
session_ttl_seconds = 3600"#;

const PAGE_CSS: &str = r#"
:root {
  color-scheme: light dark;
  --bg: #f5f5f7;
  --surface: #ffffff;
  --surface-2: #f5f5f7;
  --text: #1d1d1f;
  --text-2: #6e6e73;
  --text-3: #86868b;
  --hairline: rgba(0, 0, 0, 0.1);
  --accent: #0066cc;
  --accent-soft: rgba(0, 102, 204, 0.1);
  --fill: #0071e3;
  --fill-hover: #0077ed;
  --on-fill: #ffffff;
  --danger: #d70015;
  --danger-soft: rgba(255, 59, 48, 0.12);
  --warn: #b25000;
  --warn-soft: rgba(255, 149, 0, 0.16);
  --terminal: #1d1d1f;
  --shadow: 0 30px 90px rgba(0, 0, 0, 0.12);
  --ease: cubic-bezier(0.25, 0.1, 0.25, 1);
  --dur: 280ms;
  --font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "SF Pro Display", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans SC", "Helvetica Neue", Helvetica, Arial, sans-serif;
  --mono: "SF Mono", ui-monospace, Menlo, Consolas, "Cascadia Mono", "Roboto Mono", monospace;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #000000;
    --surface: #1d1d1f;
    --surface-2: #2c2c2e;
    --text: #f5f5f7;
    --text-2: #a1a1a6;
    --text-3: #86868b;
    --hairline: rgba(255, 255, 255, 0.12);
    --accent: #2997ff;
    --accent-soft: rgba(41, 151, 255, 0.16);
    --danger: #ff453a;
    --danger-soft: rgba(255, 69, 58, 0.2);
    --warn: #ff9f0a;
    --warn-soft: rgba(255, 159, 10, 0.18);
    --shadow: 0 30px 90px rgba(0, 0, 0, 0.6);
  }
}
* { box-sizing: border-box; }
html, body { min-height: 100%; }
body {
  margin: 0;
  min-height: 100dvh;
  display: grid;
  place-items: center;
  padding: 24px;
  overflow-x: hidden;
  background: var(--bg);
  color: var(--text);
  font-family: var(--font);
  font-size: 15px;
  line-height: 1.5;
  -webkit-font-smoothing: antialiased;
}
.card {
  width: min(620px, 100%);
  padding: 40px 36px 36px;
  border-radius: 28px;
  background: var(--surface);
  box-shadow: var(--shadow);
}
.eyebrow {
  margin: 0 0 8px;
  color: var(--accent);
  font-size: 12px;
  font-weight: 500;
}
h1 {
  margin: 0;
  font-size: 32px;
  line-height: 1.2;
  font-weight: 600;
  letter-spacing: -0.02em;
}
.copy {
  margin: 12px 0 0;
  color: var(--text-2);
  font-size: 15px;
  line-height: 1.6;
}
.spinner {
  width: 40px;
  height: 40px;
  margin: 8px 0 24px;
  border: 3px solid var(--hairline);
  border-top-color: var(--accent);
  border-radius: 50%;
  animation: spin 900ms linear infinite;
}
@keyframes spin { to { transform: rotate(360deg); } }
.status-icon {
  width: 56px;
  height: 56px;
  display: grid;
  place-items: center;
  margin-bottom: 20px;
  border-radius: 16px;
  background: var(--accent-soft);
  color: var(--accent);
  font-size: 21px;
  font-weight: 600;
}
.status-icon.error {
  background: var(--danger-soft);
  color: var(--danger);
}
.status-icon.warning {
  background: var(--warn-soft);
  color: var(--warn);
}
.missing {
  margin: 20px 0 0;
  padding: 14px 16px;
  border-radius: 14px;
  background: var(--surface-2);
  color: var(--text-2);
  font-size: 14px;
  line-height: 1.6;
}
.missing strong { color: var(--text); font-weight: 600; }
.missing ul { margin: 8px 0 0; padding-left: 20px; }
pre {
  margin: 20px 0 0;
  padding: 18px;
  overflow: auto;
  border-radius: 14px;
  background: var(--terminal);
  color: #f5f5f7;
  font-family: var(--mono);
  font-size: 12px;
  line-height: 1.7;
  white-space: pre;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  margin-top: 28px;
}
.button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-height: 44px;
  padding: 0 22px;
  border: 0;
  border-radius: 980px;
  background: var(--fill);
  color: var(--on-fill);
  font-family: var(--font);
  font-size: 15px;
  font-weight: 500;
  text-decoration: none;
  cursor: pointer;
  transition: background-color var(--dur) var(--ease), transform var(--dur) var(--ease);
}
.button:hover { background: var(--fill-hover); text-decoration: none; }
.button:active { transform: scale(0.97); }
.button.secondary {
  background: var(--surface-2);
  color: var(--accent);
}
code {
  font-family: var(--mono);
  font-size: 0.92em;
  color: var(--text);
}
:focus-visible { outline: 3px solid var(--accent); outline-offset: 3px; }
@media (max-width: 560px) {
  body { padding: 16px; }
  .card { padding: 28px 22px 24px; border-radius: 22px; }
  h1 { font-size: 26px; }
}
"#;

fn shell(title: &str, eyebrow: &str, body: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<meta name="theme-color" content="#f5f5f7" media="(prefers-color-scheme: light)">
<meta name="theme-color" content="#000000" media="(prefers-color-scheme: dark)">
<title>{title} · MCSM-Auto-Deployer</title>
<style>{css}</style>
</head>
<body>
<main class="card">
<p class="eyebrow">{eyebrow}</p>
{body}
</main>
</body>
</html>"##,
        title = escape(title),
        eyebrow = escape(eyebrow),
        css = PAGE_CSS,
        body = body
    )
}

pub fn transition_page() -> String {
    shell(
        "正在连接单点登录",
        "SINGLE SIGN-ON",
        r#"<div class="spinner" role="status" aria-label="正在连接"></div>
<h1>正在尝试连接单点登录</h1>
<p class="copy">正在跳转到身份认证服务，请稍候。此页面不会收集任何账号或密码。</p>
<noscript><p class="copy">浏览器未自动跳转，请点击下方按钮继续。</p><div class="actions"><a class="button" href="/auth/login">继续登录</a></div></noscript>
<meta http-equiv="refresh" content="1;url=/auth/login">"#,
    )
}

pub fn not_configured_page(missing: &[&str]) -> String {
    let fields = missing
        .iter()
        .map(|field| format!("<li><code>{}</code></li>", escape(field)))
        .collect::<Vec<_>>()
        .join("");
    let body = format!(
        r#"<div class="status-icon warning" aria-hidden="true">SSO</div>
<h1>单点登录尚未配置</h1>
<p class="copy">控制台不会放行任何受保护请求。请在 <code>config.toml</code> 的 <code>[sso]</code> 段补全配置并重启进程后刷新此页。</p>
<div class="missing"><strong>缺失或无效字段：</strong><ul>{fields}</ul></div>
<pre>{sample}</pre>
<div class="actions"><button class="button" type="button" onclick="location.reload()">刷新重试</button></div>"#,
        fields = fields,
        sample = escape(SAMPLE_CONFIG)
    );
    shell("SSO 未配置", "SINGLE SIGN-ON", &body)
}

pub fn failure_page(reason: &str) -> String {
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">!</div>
<h1>单点登录失败</h1>
<p class="copy">无法完成身份认证。请检查 SSO 配置、回调地址或联系管理员。</p>
<div class="missing"><strong>失败原因：</strong><br>{reason}</div>
<div class="actions"><a class="button" href="/auth/login">重试</a><a class="button secondary" href="/">返回入口</a></div>"#,
        reason = escape(reason)
    );
    shell("单点登录失败", "SINGLE SIGN-ON", &body)
}

pub fn operation_denied_page(csrf: &str) -> String {
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">403</div>
<h1>当前账号没有此操作权限</h1>
<p class="copy">你的 SSO 身份已通过认证，但 <code>authuser.json</code> 中的角色不允许执行写操作。只读账号可以查看监控大屏，不能修改配置、部署或重启。</p>
<form class="actions" method="post" action="/auth/logout">
<input type="hidden" name="csrf_token" value="{}">
<button class="button" type="submit">退出当前账号</button>
</form>"#,
        escape(csrf)
    );
    shell("权限不足", "ACCESS DENIED", &body)
}

pub fn permission_denied_page(csrf: &str) -> String {
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">403</div>
<h1>当前 SSO 用户无权访问后台</h1>
<p class="copy">你的身份已通过 SSO 认证，但用户标识不在与 <code>config.toml</code> 同级的 <code>authuser.json</code> 允许列表中，因此不能访问后台管理或修改任何配置。</p>
<form class="actions" method="post" action="/auth/logout">
<input type="hidden" name="csrf_token" value="{}">
<button class="button" type="submit">退出当前账号</button>
</form>"#,
        escape(csrf)
    );
    shell("无权限访问", "ACCESS DENIED", &body)
}

pub fn forbidden_page() -> String {
    shell(
        "访问被拒绝",
        "AUTHENTICATION REQUIRED",
        r#"<div class="status-icon error" aria-hidden="true">403</div>
<h1>未通过单点登录认证，访问被拒绝</h1>
<p class="copy">此页面或接口要求有效的单点登录会话。绕过认证流程的请求不会被放行。</p>
<div class="actions"><a class="button" href="/auth/login">前往单点登录</a></div>"#,
    )
}

fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            other => output.push(other),
        }
    }
    output
}
