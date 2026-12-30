# Termian sync server

Run this Rust server to sync encrypted Vault snapshots and session logs between [Termian](../README.md) devices on infrastructure you control. The client encrypts data before upload. One bearer token grants access to every Vault on the server.

## Start with Docker Compose

Install Docker with Compose, `openssl` and `curl`. From the repository root, run `cd cloud-sync-server`. Run all commands below in that directory.

**Check network access before starting.** The [Compose file](docker-compose.yml) publishes the API on port `8080` and the web panel on port `8081` on all interfaces. For local use, change the port mappings to `127.0.0.1:8080:8080` and `127.0.0.1:8081:8081`. For remote clients, use HTTPS and restrict panel access to administrators.

For a new installation, generate a token. Skip this step if you already have a `.env` file. The command refuses to overwrite an existing file.

```bash
(
  umask 077
  set -C
  token=$(openssl rand -hex 32) &&
    printf 'SYNC_BEARER_TOKEN=%s\n' "$token" > .env
)
```

Start the server and check the API:

```bash
docker compose up -d --build
curl -fsS http://127.0.0.1:8080/health
```

The health check returns `ok` when the API is ready. It does not test the bearer token.

## Connect Termian

1. Open **Settings > Account** in Termian.
2. Enter the API URL. Use `http://127.0.0.1:8080` on the server itself or the server's HTTPS URL on another device.
3. Enter the `SYNC_BEARER_TOKEN` value from `.env` and choose a separate encryption password.
4. Save the settings. Use the same URL, token and encryption password on each device.

To pause sync on one device, turn off **Enable server sync** in Account. Termian keeps the connection settings.

## Protect your data

Compose stores snapshots and logs in the `sync-data` volume. Back up the volume and keep a secure copy of your token and encryption password. **`docker compose down -v` deletes the volume.**

Open the [web panel](http://127.0.0.1:8081) on the server to inspect snapshots or change the encryption password. The panel decrypts snapshots in server memory. JSON export requires both the password and the token. The exported file contains passwords and private keys in plain text.

## Run without Docker

Install stable Rust. Set `SYNC_BEARER_TOKEN` in the process environment to a random token of at least 32 characters. Keep the token for future starts. The standalone server reads environment variables directly.

```bash
cargo run --locked --release
```

Run the same health check in another terminal. The standalone server stores data in `./data` by default.

## Configuration

These defaults apply to the standalone server. The [Compose file](docker-compose.yml) sets the container's data path to `/data` and overrides the panel settings.

| Variable | Default | Purpose |
| --- | --- | --- |
| `SYNC_BEARER_TOKEN` | Required | Authenticate API requests. |
| `SYNC_BIND` | `0.0.0.0:8080` | Listen for API requests. |
| `SYNC_DATA_DIR` | `./data` | Store snapshots, revisions and logs. |
| `SYNC_MAX_BODY_BYTES` | `67108864` | Limit each request body to 64 MiB by default. |
| `SYNC_LOG_RETENTION_DAYS` | `60` | Set how long the server keeps session logs. |
| `SYNC_AUTH_MAX_FAILURES` | `5` | Allow this many failed token checks before lockouts begin. |
| `SYNC_AUTH_LOCKOUT_SECONDS` | `30` | Set the initial lockout duration. |
| `SYNC_PANEL_BIND` | `127.0.0.1:8081` | Listen for panel requests. Set `off` to disable the panel. |
| `SYNC_PANEL_ALLOWED_HOSTS` | Local hosts only | Allow additional hostnames or IP addresses separated by commas. Compose defaults to `*`, which accepts any Host header. |
| `SYNC_TRUST_FORWARDED_FOR` | Disabled | Set `1` only if a trusted proxy overwrites `X-Forwarded-For`. |

If a reverse proxy requires Basic authentication, enable it in the client and forward `X-Termian-Token` to the API. See the [project specification](../spec.md) for the sync protocol and storage layout.

## Get help

If the health check fails, run `docker compose ps` and `docker compose logs cloud-sync-server` for a Compose installation. Report problems in [GitHub Issues](https://github.com/hahatulk/termian/issues). Include the deployment method, version and error message. Remove tokens, passwords and private data from logs. Never attach `.env` or exported Vaults.

## Contributing

[@hahatulk](https://github.com/hahatulk) and [Termian contributors](https://github.com/hahatulk/termian/graphs/contributors) maintain the server. Read the [development rules](../AGENTS.md) and run `cargo test --locked` from `cloud-sync-server/` before opening a pull request.

## License

[MIT](../LICENSE)
