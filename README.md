# MCSM-Auto-Deployer

A single-binary Rust service that keeps Minecraft servers up to date. It pulls
releases from GitHub, Modrinth, CurseForge or SpigotMC, verifies the SHA-256 and
uploads the file straight to an MCSManager daemon. A web dashboard is embedded
in the binary; access is protected by CasDoor single sign-on.

## Features

- Multiple tasks for server cores, plugins, mods or any other file.
- Sources: GitHub Releases, Modrinth, CurseForge, SpigotMC (via Spiget).
- Scheduled polling, "check now", "update now" and batch deploys.
- Cleanup of the previously deployed file before uploading the new one.
- Scheduled restarts, applied once per instance after a batch.
- Live deployment timeline per task and an SSE log stream in the dashboard.
- Hot-reloadable configuration from the web UI; secrets are never sent to the browser.
- CasDoor SSO with role-based access and an idle sign-out.
- Dashboard and login pages in English, 简体中文, Français, Español, Русский and
  العربية (right-to-left), chosen from the browser language or the language menu.

## Quick start

1. Copy `config.toml` to `config.local.toml` and fill in `mcsm.base_url`,
   `mcsm.api_key` and, for each task, `mcsm_daemon_id` and `mcsm_instance_uuid`
   (both ids are shown in the MCSManager panel).
2. Configure CasDoor (see below) and fill in `[sso]`. There is no way to turn
   SSO off: until every required `[sso]` value is present and free of
   placeholders, the dashboard shows a setup page and every `/api/*` request is
   rejected.
3. Run the binary:

   ```bash
   ./mcsm-auto-deployer --config config.local.toml
   ```

Prebuilt static Linux binaries are published to GitHub Releases by the
workflow in `.github/workflows/build-release.yml` on every push to `main`.

## CasDoor single sign-on

The dashboard has no local accounts and no per-project user list. Access is
decided by the roles a user holds in CasDoor. The service uses CasDoor's
standard OAuth 2.0 / OIDC authorization-code flow with PKCE against these
endpoints, all derived from `sso.endpoint`:

| Step | Endpoint |
| --- | --- |
| Authorize | `{endpoint}/login/oauth/authorize` |
| Token | `{endpoint}/api/login/oauth/access_token` |
| User and roles | `{endpoint}/api/userinfo` (falls back to `/api/get-account`) |
| Sign-out | `{endpoint}/api/logout` |

### CasDoor application

1. Create an application and copy its client id and secret into `[sso]`.
2. Add both redirect URLs to the application's **Redirect URLs**:
   `https://<host>/auth/callback` and `https://<host>/auth/logged-out`.
3. Keep `profile` in the scopes. If the application restricts **Token fields**,
   leave `Roles` enabled, otherwise the user's roles are not returned.
4. Create CasDoor roles (for example `mcsm-admin`, `mcsm-operator`,
   `mcsm-viewer`) and assign them to your users. The roles can live in any
   organization.

### Roles

| `[sso]` key | Dashboard role | Can do |
| --- | --- | --- |
| `admin_roles` | admin | Everything, including tasks and settings |
| `operator_roles` | operator | Check, deploy, restart; cannot change tasks or settings |
| `viewer_roles` | viewer | Read-only |

A user needs at least one of the listed roles; the highest match wins. A user
without any of them is authenticated but gets a "no permission" page. Role
names may be written as `name` or `org/name`, and a bare name matches any
organization. Role changes take effect on the next sign-in.

### Sessions and idle sign-out

- `session_ttl_seconds` is the absolute session lifetime.
- `idle_timeout_seconds` signs the session out after that long without user
  interaction. The dashboard's automatic polling does not count as activity;
  `0` disables the timeout. A warning with a "stay signed in" button appears
  before it fires.
- `idle_logout_from_casdoor = true` (default) also ends the CasDoor session when
  the idle timeout fires, so the user has to sign in to CasDoor again. With
  `false` only the local session ends and CasDoor may sign the user straight
  back in while its own session is still valid.
- Sessions live in process memory. Restarting the service signs everyone out.

### Requests without a valid session

| Status | `code` | Meaning |
| --- | --- | --- |
| `401` | `sso_required` | No session, or the session expired |
| `401` | `session_idle` | The idle timeout fired |
| `403` | `sso_not_configured` | `[sso]` is missing or still has placeholder values |

Write requests additionally need the `X-CSRF-Token` header set to the value of
the `mcsm_csrf` cookie. Scripts that call the API must therefore keep the
session cookie and send that header.

## Language

The interface follows the browser's `Accept-Language` header on first visit.
The language menu in the header (and on the login pages) switches between the
six UN languages; the choice is stored in the `mcsm_lang` cookie for one year.
API error messages, configuration validation errors, login pages, the live log
stream and deployment step details all use the same language. Terminal logs
stay in Chinese.

## Configuration

Every field except the ones shown below has a default, so a minimal file only
lists what you actually changed. Saving from the dashboard writes back only
non-default values.

```toml
[server]
bind = "0.0.0.0:8080"            # changing this needs a restart
poll_interval_secs = 600         # 30 – 86400
state_file = "data/state.json"
log_history = 500

[mcsm]
base_url = "http://127.0.0.1:23333"
api_key = "YOUR_MCSM_API_KEY"    # generated in the MCSM panel user settings
timeout_secs = 180
restart_mode = "restart"         # restart | stop_then_open
daemon_scheme = "http"           # optional, when the daemon is not on the panel's scheme
accept_invalid_certs = false     # self-signed certificates only
api_min_interval_ms = 800        # spacing between panel API calls, max 5000
api_retry_attempts = 4           # retries on panel cooldowns and daemon 5xx, 1 – 10
url_download_threshold_mb = 8    # files this large are downloaded by the daemon, 0 = off
allowed_daemon_hosts = []        # optional allowlist for daemon hosts
cleanup_max_files = 5            # max files removed per cleanup, 1 – 100

[github]
token = ""                       # optional, raises the API rate limit
api_base = "https://api.github.com"

[providers]
modrinth_base = "https://api.modrinth.com/v2"
curseforge_base = "https://api.curseforge.com/v1"
curseforge_api_key = ""          # required for CurseForge tasks
spiget_base = "https://api.spiget.org/v2"

[sso]
endpoint = "https://casdoor.example.com"
client_id = "YOUR_CLIENT_ID"
client_secret = "YOUR_CLIENT_SECRET"
redirect_uri = "https://your-host/auth/callback"
# post_logout_redirect_uri = "https://your-host/auth/logged-out"
scope = "openid profile email"
admin_roles = ["mcsm-admin"]
operator_roles = ["mcsm-operator"]
viewer_roles = ["mcsm-viewer"]
session_ttl_seconds = 3600       # 60 – 604800
idle_timeout_seconds = 1800      # 60 – 2592000, 0 = off
idle_logout_from_casdoor = true

[[tasks]]
name = "Lophine core"
source_type = "github"           # github (default) | modrinth | curseforge | spigot
source = "LophineLabs/Lophine"   # owner/repo, Modrinth slug or id, CurseForge mod id, Spigot resource id
asset_regex = '^lophine-.*\.jar$'
mcsm_daemon_id = "DAEMON_UUID"
mcsm_instance_uuid = "INSTANCE_UUID"
mcsm_target_path = "/server.jar"
```

Task fields that can be omitted: `id` (derived from the name), `category`
(inferred from the target path: core | plugin | mod | other), `enabled`
(true), `include_prerelease` (false), `game_versions` and `loaders` (no
filter, Modrinth / CurseForge only), `restart` (true), `restart_mode`
(follows `mcsm.restart_mode`), `cleanup_old` (false) and `cleanup_regex`
(empty: only the file deployed by the previous run is removed).

`mcsm_target_path` ending in `/` is a directory that keeps the asset name
(`/plugins/`, `/mods/`); any other path is a file target and the uploaded asset
is renamed to it. `cleanup_old` requires a directory target. A `cleanup_regex`
written too broadly (such as `.*\.jar$` in `/plugins/`) deletes every matching
file; prefer no regex or a narrow one such as `^EssentialsX-.*\.jar$`.

The `User-Agent` sent to GitHub, Modrinth, CurseForge and Spiget is built into
the binary (`MCSM-Auto-Deployer/<version>`).

## HTTP API

All routes are under `/api` and require a session (except `/api/health`).

| Method | Path | Description |
| --- | --- | --- |
| GET | `/health` | Liveness probe |
| GET | `/status` | System status and task runtimes |
| GET, POST | `/session` | Signed-in user and session policy; POST records activity |
| GET, POST | `/config` | Read (secrets blanked) or validate, save and apply the configuration (admin) |
| POST | `/check-all` | Check every enabled task |
| POST | `/batch/update` | Deploy several tasks and schedule one restart per instance |
| GET, POST | `/restarts` | List or schedule a restart |
| DELETE | `/restarts/{id}` | Cancel a pending restart |
| POST | `/tasks/{id}/check` | Check one task |
| POST | `/tasks/{id}/update` | Deploy one task |
| GET | `/logs/stream` | SSE log stream |

`POST /config` replaces the whole configuration: the body must contain
`server`, `mcsm`, `github`, `providers`, `sso` and `tasks`. Send back the
`revision` from `GET /config` so a concurrent edit is answered with `409` and
`code: "config_stale"` instead of overwriting it. Empty secret fields keep the
stored secret.

Long-running actions return immediately; progress is reported through
`/status` and the log stream, so closing the browser does not cancel a deploy.

## MCSManager compatibility

The panel API key is sent in the `X-Requested-Api-Key` header, which MCSManager
added in v10.4. Against older panels the client detects the rejection once and
falls back to the legacy `apikey` query parameter. MCSManager v10.4 or newer is
recommended.

## Deploying on Linux

```bash
sudo useradd --system --home /opt/mcsm-auto-deployer --shell /usr/sbin/nologin mcsmdeploy
sudo mkdir -p /opt/mcsm-auto-deployer/data
sudo cp mcsm-auto-deployer-linux-x86_64 config.toml /opt/mcsm-auto-deployer/
sudo chown -R mcsmdeploy:mcsmdeploy /opt/mcsm-auto-deployer
sudo chmod 600 /opt/mcsm-auto-deployer/config.toml
```

`/etc/systemd/system/mcsm-auto-deployer.service`:

```ini
[Unit]
Description=MCSM-Auto-Deployer
After=network-online.target
Wants=network-online.target

[Service]
User=mcsmdeploy
Group=mcsmdeploy
WorkingDirectory=/opt/mcsm-auto-deployer
ExecStart=/opt/mcsm-auto-deployer/mcsm-auto-deployer-linux-x86_64 --config /opt/mcsm-auto-deployer/config.toml
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/opt/mcsm-auto-deployer
UMask=0077

[Install]
WantedBy=multi-user.target
```

### Reverse proxy

Terminating TLS in front of the service is strongly recommended: the session
cookie is only marked `Secure` when `redirect_uri` is HTTPS or the request
carries `X-Forwarded-Proto: https`.

```nginx
server {
    listen 443 ssl http2;
    server_name deploy.example.com;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # required for the SSE log stream
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 3600s;
    }
}
```

## Building

```bash
cargo build --release                                   # native
cargo zigbuild --release --target x86_64-unknown-linux-musl   # static Linux binary
cargo test
```

On Windows, `cargo run` may fail inside `ring` when the MSVC C compiler cannot
start (`c1.dll ... D8050`), and in Git Bash the coreutils `link` command shadows
MSVC's `link.exe`. Use the GNU target through Zig instead:

```powershell
rustup target add x86_64-pc-windows-gnu
cargo install cargo-zigbuild
.\scripts\run-windows.cmd -Config config.local.toml
```

## Security notes

- Only listen on `127.0.0.1`, or put the service behind a reverse proxy, and
  keep the MCSM API key and CasDoor client secret out of git. Keep the real
  configuration in `config.local.toml`, which is git-ignored.
- Files are uploaded directly to the daemon with a one-time passport issued by
  the panel; the panel API key is only ever sent to the panel.
- Logs never contain secrets, tokens, session ids or CasDoor user ids.
- `accept_invalid_certs = true` disables TLS verification; use it only on a
  trusted network with self-signed certificates.
- Cleanup runs before the upload. A failed upload does not restore the removed
  file, so keep the cleanup regex narrow and back up important servers.

## Upgrading from 1.x

- CasDoor is now the only account source; `authuser.json` is gone and replaced
  by `admin_roles` / `operator_roles` / `viewer_roles` in `[sso]`.
- `[sso]` endpoint names follow CasDoor's standard OAuth/OIDC paths; `enabled`
  is no longer a setting (removing it or leaving it in the file is harmless),
  and `user_agent` is no longer configurable.
- The dashboard's `POST /api/config` expects a complete configuration and a
  `revision`; see the API section.

## License

MIT
