//! Server-rendered pages of the sign-in flow. They carry no JavaScript (the
//! CSP forbids it) and are rendered in the request language.

use crate::i18n::{L10n, Language, LANGUAGES};

/// Lower-case hex of the language's own name is not needed; the catalogue
/// sample below is assembled from localized comments.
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
  --font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "SF Pro Display", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans SC", "Segoe UI Emoji", "Noto Sans Arabic", "Noto Color Emoji", "Helvetica Neue", Helvetica, Arial, sans-serif;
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
  letter-spacing: 0.04em;
}
h1 {
  margin: 0;
  font-size: 32px;
  line-height: 1.2;
  font-weight: 600;
  letter-spacing: -0.02em;
}
[dir="rtl"] h1, [dir="rtl"] .eyebrow { letter-spacing: 0; }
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
  overflow-wrap: anywhere;
}
.missing strong { color: var(--text); font-weight: 600; }
.missing ul { margin: 8px 0 0; padding-inline-start: 20px; }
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
  direction: ltr;
  text-align: left;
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
.lang {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 12px;
  margin: 28px -4px -8px;
  padding-top: 18px;
  border-top: 1px solid var(--hairline);
  color: var(--text-3);
  font-size: 12px;
}
.lang ul {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 12px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.lang a {
  color: var(--text-2);
  text-decoration: none;
  padding: 4px 0;
}
.lang a:hover { color: var(--accent); text-decoration: underline; }
.lang a[aria-current="true"] { color: var(--text); font-weight: 600; text-decoration: underline; }
code {
  font-family: var(--mono);
  font-size: 0.92em;
  color: var(--text);
  direction: ltr;
  unicode-bidi: isolate;
}
:focus-visible { outline: 3px solid var(--accent); outline-offset: 3px; }
@media (max-width: 560px) {
  body { padding: 16px; }
  .card { padding: 28px 22px 24px; border-radius: 22px; }
  h1 { font-size: 26px; }
}
"#;

/// Minimal percent-encoding for a value placed in a query string.
fn encode_query(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                output.push(byte as char)
            }
            _ => output.push_str(&format!("%{byte:02X}")),
        }
    }
    output
}

/// Links that switch the language and return to `next`.
fn language_switch(l10n: &L10n, next: &str) -> String {
    let items: Vec<String> = LANGUAGES
        .iter()
        .map(|language: &Language| {
            let current = if language.code == l10n.language.code {
                " aria-current=\"true\""
            } else {
                ""
            };
            format!(
                "<li><a href=\"/language?lang={}&amp;next={}\" hreflang=\"{}\"{current}>{}</a></li>",
                language.code,
                encode_query(next),
                language.code,
                escape(language.name)
            )
        })
        .collect();
    format!(
        "<nav class=\"lang\" aria-label=\"{}\"><span>{}</span><ul>{}</ul></nav>",
        escape(&l10n.tr("language.select")),
        escape(&l10n.tr("language.label")),
        items.join("")
    )
}

/// `next` is the path the language links return to; `None` hides them (on
/// pages that redirect immediately).
fn shell(l10n: &L10n, title: &str, eyebrow: &str, body: &str, next: Option<&str>) -> String {
    let switch = next
        .map(|next| language_switch(l10n, next))
        .unwrap_or_default();
    let language = l10n.language;
    let dir = if language.rtl { "rtl" } else { "ltr" };
    format!(
        r##"<!doctype html>
<html lang="{lang}" dir="{dir}">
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
{switch}
</main>
</body>
</html>"##,
        lang = language.code,
        dir = dir,
        title = escape(title),
        eyebrow = escape(eyebrow),
        css = PAGE_CSS,
        body = body,
        switch = switch
    )
}

pub fn transition_page(l10n: &L10n, notice: Option<String>) -> String {
    let notice = notice
        .map(|notice| {
            format!(
                r#"<div class="missing" role="status">{}</div>"#,
                escape(&notice)
            )
        })
        .unwrap_or_default();
    shell(
        l10n,
        &l10n.tr("auth.transition.title"),
        &l10n.tr("auth.eyebrow.sso"),
        &format!(
            r#"<div class="spinner" role="status" aria-label="{}"></div>
<h1>{}</h1>
<p class="copy">{}</p>
{notice}
<noscript><p class="copy">{}</p><div class="actions"><a class="button" href="/auth/login">{}</a></div></noscript>
<meta http-equiv="refresh" content="1;url=/auth/login">"#,
            escape(&l10n.tr("auth.transition.title")),
            escape(&l10n.tr("auth.transition.h1")),
            escape(&l10n.tr("auth.transition.copy")),
            escape(&l10n.tr("auth.transition.noJs")),
            escape(&l10n.tr("auth.transition.continue"))
        ),
        None,
    )
}

pub fn not_configured_page(l10n: &L10n, missing: &[&str]) -> String {
    let fields = missing
        .iter()
        .map(|field| format!("<li><code>{}</code></li>", escape(field)))
        .collect::<Vec<_>>()
        .join("");
    let sample = format!(
        "[sso]\n# {endpoint}\nendpoint = \"https://casdoor.example.com\"\nclient_id = \"YOUR_CLIENT_ID\"\nclient_secret = \"YOUR_CLIENT_SECRET\"\n# {redirect}\nredirect_uri = \"https://your-host/auth/callback\"\n# {roles}\nadmin_roles = [\"mcsm-admin\"]\n# {idle}\nidle_timeout_seconds = 1800",
        endpoint = l10n.tr("auth.sample.endpoint"),
        redirect = l10n.tr("auth.sample.redirect"),
        roles = l10n.tr("auth.sample.roles"),
        idle = l10n.tr("auth.sample.idle"),
    );
    let body = format!(
        r#"<div class="status-icon warning" aria-hidden="true">SSO</div>
<h1>{title}</h1>
<p class="copy">{copy}</p>
<div class="missing"><strong>{missing}</strong><ul>{fields}</ul></div>
<pre>{sample}</pre>
<div class="actions"><a class="button" href="/">{retry}</a></div>"#,
        title = escape(&l10n.tr("auth.notConfigured.title")),
        copy = escape(&l10n.tr("auth.notConfigured.copy")),
        missing = escape(&l10n.tr("auth.notConfigured.missing")),
        fields = fields,
        sample = escape(&sample),
        retry = escape(&l10n.tr("auth.notConfigured.retry"))
    );
    shell(
        l10n,
        &l10n.tr("auth.notConfigured.title"),
        &l10n.tr("auth.eyebrow.sso"),
        &body,
        Some("/"),
    )
}

pub fn failure_page(l10n: &L10n, reason: &str) -> String {
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">!</div>
<h1>{title}</h1>
<p class="copy">{copy}</p>
<div class="missing"><strong>{label}</strong><br>{reason}</div>
<div class="actions"><a class="button" href="/auth/login">{retry}</a><a class="button secondary" href="/">{back}</a></div>"#,
        title = escape(&l10n.tr("auth.failure.h1")),
        copy = escape(&l10n.tr("auth.failure.copy")),
        label = escape(&l10n.tr("auth.failure.reason")),
        reason = escape(reason),
        retry = escape(&l10n.tr("auth.failure.retry")),
        back = escape(&l10n.tr("auth.failure.back"))
    );
    shell(
        l10n,
        &l10n.tr("auth.failure.title"),
        &l10n.tr("auth.eyebrow.sso"),
        &body,
        Some("/"),
    )
}

pub fn operation_denied_page(l10n: &L10n, csrf: &str) -> String {
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">403</div>
<h1>{}</h1>
<p class="copy">{}</p>
<form class="actions" method="post" action="/auth/logout">
<input type="hidden" name="csrf_token" value="{}">
<button class="button" type="submit">{}</button>
</form>"#,
        escape(&l10n.tr("auth.operationDenied.h1")),
        escape(&l10n.tr("auth.operationDenied.copy")),
        escape(csrf),
        escape(&l10n.tr("auth.signOut"))
    );
    shell(
        l10n,
        &l10n.tr("auth.operationDenied.h1"),
        &l10n.tr("auth.eyebrow.sso"),
        &body,
        Some("/"),
    )
}

/// `logout_url` is a GET link to CasDoor's logout; empty hides it.
pub fn permission_denied_page(l10n: &L10n, logout_url: &str) -> String {
    let actions = if logout_url.is_empty() {
        format!(
            r#"<a class="button secondary" href="/">{}</a>"#,
            escape(&l10n.tr("auth.failure.back"))
        )
    } else {
        format!(
            r#"<a class="button" href="{}">{}</a>"#,
            escape(logout_url),
            escape(&l10n.tr("auth.signOutCasdoor"))
        )
    };
    let body = format!(
        r#"<div class="status-icon error" aria-hidden="true">403</div>
<h1>{}</h1>
<p class="copy">{}</p>
<div class="actions">{actions}</div>"#,
        escape(&l10n.tr("auth.permissionDenied.h1")),
        escape(&l10n.tr("auth.permissionDenied.copy")),
        actions = actions
    );
    shell(
        l10n,
        &l10n.tr("auth.permissionDenied.h1"),
        &l10n.tr("auth.eyebrow.sso"),
        &body,
        Some("/"),
    )
}

pub fn forbidden_page(l10n: &L10n) -> String {
    shell(
        l10n,
        &l10n.tr("auth.forbidden.title"),
        &l10n.tr("auth.forbidden.eyebrow"),
        &format!(
            r#"<div class="status-icon error" aria-hidden="true">401</div>
<h1>{}</h1>
<p class="copy">{}</p>
<div class="actions"><a class="button" href="/auth/login">{}</a></div>"#,
            escape(&l10n.tr("auth.forbidden.h1")),
            escape(&l10n.tr("auth.forbidden.copy")),
            escape(&l10n.tr("auth.goSignIn"))
        ),
        Some("/"),
    )
}

pub fn logged_out_page(l10n: &L10n, idle: bool) -> String {
    let (title, copy) = if idle {
        (
            l10n.tr("auth.loggedOut.idle.h1"),
            l10n.tr("auth.loggedOut.idle.copy"),
        )
    } else {
        (l10n.tr("auth.loggedOut.h1"), l10n.tr("auth.loggedOut.copy"))
    };
    let next = if idle {
        "/auth/logged-out?state=idle"
    } else {
        "/auth/logged-out"
    };
    let body = format!(
        r#"<div class="status-icon" aria-hidden="true">✓</div>
<h1>{}</h1>
<p class="copy">{}</p>
<div class="actions"><a class="button" href="/auth/login">{}</a></div>"#,
        escape(&title),
        escape(&copy),
        escape(&l10n.tr("auth.signInAgain"))
    );
    shell(
        l10n,
        &title,
        &l10n.tr("auth.eyebrow.sso"),
        &body,
        Some(next),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{language, DEFAULT_LANGUAGE};

    #[test]
    fn pages_are_rendered_in_the_request_language_and_direction() {
        let arabic = L10n::new(language("ar").unwrap());
        let page = forbidden_page(&arabic);
        assert!(page.contains("<html lang=\"ar\" dir=\"rtl\">"));
        assert!(page.contains("href=\"/language?lang=en&amp;next=%2F\""));
        assert!(page.contains("aria-current=\"true\">العربية"));
        assert!(!page.contains("onclick"));

        let english = L10n::new(DEFAULT_LANGUAGE);
        let page = logged_out_page(&english, true);
        assert!(page.contains("<html lang=\"en\" dir=\"ltr\">"));
        assert!(page.contains("next=%2Fauth%2Flogged-out%3Fstate%3Didle"));
    }

    #[test]
    fn page_content_is_escaped() {
        let english = L10n::new(DEFAULT_LANGUAGE);
        let page = failure_page(&english, "<script>alert(1)</script>");
        assert!(!page.contains("<script>"));
        assert!(page.contains("&lt;script&gt;"));
    }

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(encode_query("/a b?c=d&e"), "%2Fa%20b%3Fc%3Dd%26e");
        assert_eq!(encode_query("/plain/path-1.2~x"), "%2Fplain%2Fpath-1.2~x");
        assert_eq!(encode_query("中文"), "%E4%B8%AD%E6%96%87");
    }
}
