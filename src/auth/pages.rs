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
  --md-primary: #D0BCFF;
  --md-on-primary: #381E72;
  --md-primary-container: #4F378B;
  --md-on-primary-container: #EADDFF;
  --md-surface: #141218;
  --md-on-surface: #E6E0E9;
  --md-surface-container: #211F26;
  --md-surface-container-low: #1D1B20;
  --md-surface-container-high: #2B2930;
  --md-on-surface-variant: #CAC4D0;
  --md-outline-variant: #49454F;
  --md-error: #F2B8B5;
  --md-error-container: #8C1D18;
  --md-on-error-container: #F9DEDC;
  --md-warning: #F5DBA4;
  --md-shape-card: 12px;
  --md-shape-btn: 20px;
  --md-ease: cubic-bezier(0.2, 0, 0, 1);
  --md-font-display: "Roboto Flex", "Inter", "Noto Sans SC", sans-serif;
  --md-font-body: "Inter", "Noto Sans SC", sans-serif;
  --md-font-mono: "Roboto Mono", "SFMono-Regular", Consolas, monospace;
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
  background: var(--md-surface);
  color: var(--md-on-surface);
  font-family: var(--md-font-body);
  font-size: 14px;
  line-height: 1.55;
}
.card {
  width: min(640px, 100%);
  padding: 30px 28px 26px;
  border: 1px solid var(--md-outline-variant);
  border-radius: var(--md-shape-card);
  background: var(--md-surface-container);
}
.eyebrow {
  margin: 0 0 8px;
  color: var(--md-primary);
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.16em;
  text-transform: uppercase;
}
h1 {
  margin: 0;
  font-family: var(--md-font-display);
  font-size: clamp(26px, 4vw, 36px);
  line-height: 1.15;
  letter-spacing: -0.025em;
}
.copy {
  margin: 12px 0 0;
  color: var(--md-on-surface-variant);
  font-size: 13px;
  line-height: 1.7;
}
.spinner {
  width: 44px;
  height: 44px;
  margin: 28px 0 22px;
  border: 4px solid var(--md-outline-variant);
  border-top-color: var(--md-primary);
  border-radius: 50%;
  animation: spin 900ms linear infinite;
}
@keyframes spin { to { transform: rotate(360deg); } }
.status-icon {
  width: 48px;
  height: 48px;
  display: grid;
  place-items: center;
  margin-bottom: 18px;
  border-radius: 16px;
  background: var(--md-primary-container);
  color: var(--md-on-primary-container);
  font-size: 24px;
  font-weight: 700;
}
.status-icon.error {
  background: var(--md-error-container);
  color: var(--md-on-error-container);
}
.status-icon.warning {
  background: #493B16;
  color: var(--md-warning);
}
.missing {
  margin: 16px 0;
  padding: 12px 16px;
  border-left: 3px solid var(--md-warning);
  background: var(--md-surface-container-low);
  color: var(--md-on-surface-variant);
  font-size: 12px;
}
.missing strong { color: var(--md-on-surface); }
pre {
  margin: 16px 0;
  padding: 16px;
  overflow: auto;
  border: 1px solid var(--md-outline-variant);
  border-radius: 8px;
  background: var(--md-surface-container-low);
  color: var(--md-on-surface-variant);
  font-family: var(--md-font-mono);
  font-size: 11px;
  line-height: 1.65;
  white-space: pre;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 22px;
}
.button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-height: 44px;
  padding: 0 22px;
  border: 0;
  border-radius: var(--md-shape-btn);
  background: var(--md-primary);
  color: var(--md-on-primary);
  font-family: var(--md-font-body);
  font-size: 13px;
  font-weight: 650;
  text-decoration: none;
  cursor: pointer;
  transition: transform 150ms var(--md-ease), background-color 150ms var(--md-ease);
}
.button:hover { background: #EADDFF; transform: translateY(-1px); }
.button:active { transform: translateY(0); }
.button.secondary {
  background: transparent;
  color: var(--md-primary);
  border: 1px solid var(--md-outline-variant);
}
code {
  font-family: var(--md-font-mono);
  color: var(--md-on-surface);
}
@media (max-width: 560px) {
  body { padding: 16px; }
  .card { padding: 24px 20px; }
}
"#;

fn shell(title: &str, eyebrow: &str, body: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="zh-CN" data-theme="m3dark">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="#141218">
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
