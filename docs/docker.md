# Docker Compose

Tawny has one Compose file for both development dependencies and a complete
server deployment. The default profile intentionally leaves the Tawny app out
because Dioxus builds it on the host during development.

## What is included

| Service | Development host address | Purpose |
| --- | --- | --- |
| `surrealdb` | `http://127.0.0.1:8001` | Persistent library, feed, sync, and cache data |
| `pot-provider` | `http://127.0.0.1:4421` | Video-bound PO-token generation (bgptp) |
| `extractor` | `http://127.0.0.1:8090` | yt-dlp, its provider plugin, Node, and the EJS challenge runtime |
| `tawny` | `http://127.0.0.1:8080` | Production-profile Dioxus full-stack server and web client |

The published dependency ports bind to loopback only. Containers use their
Compose service names internally. The Tawny port is public so a reverse proxy
can route to it; use HTTPS at the proxy for WebSub callbacks and remote apps.

## Development

Create the local configuration once and start the dependencies:

```sh
cp .env.template .env
docker compose up -d --build
docker compose ps
```

On PowerShell, use `Copy-Item .env.template .env` for the first command. Then run
the appropriate Dioxus command separately, for example `dx serve --android`.
The checked-in example points the host Tawny server at SurrealDB port 8001 and
the yt-dlp service on port 8090. No yt-dlp, Python plugin, Node provider, or
SurrealDB installation is required on the host.

Useful checks:

```sh
docker compose logs -f extractor pot-provider surrealdb
curl http://127.0.0.1:8090/health
curl http://127.0.0.1:4421/ping
```

## Production

At minimum, replace these `.env` values before exposing the server:

```dotenv
SURREALDB_PASSWORD=a-long-random-password
TAWNY_PUBLIC_URL=https://tawny.example
TAWNY_WEBSUB_CALLBACK_URL=https://tawny.example/api/v1/websub/youtube
TAWNY_WEBSUB_SECRET=a-random-64-character-secret
```

Build and run the complete stack from this repository:

```sh
docker compose --profile production up -d --build
docker compose --profile production ps
```

The Tawny image is multi-stage: Node installs the pinned browser transport,
cargo-chef cooks the dependencies, Rust/Dioxus builds the full-stack web
release, and only the release output and runtime libraries enter the final
image. The cook builds exactly what `dx` does (the web client as `wasm-release`
for wasm32, the server as `server-release` for the host), so a source change
reuses the cooked layer. `dx` is installed from the Gateway3B Dioxus fork the
app builds against. Local sibling crate overrides stay outside the image. The
portable lockfile resolves the Dioxus fork and the g3 crates from their public
Git repositories (`[patch.crates-io]` in `Cargo.toml`). A standalone clone
needs no organization credentials or private repositories.

The server runs as an unprivileged user, uid and gid `10001`, and writes
only to `/data` and the system temp directory. A new named volume takes its
ownership from the image. A volume or bind mount created when the image still
ran as root is owned by root, and the server then fails to create its data
directory. Both compose files run a one-shot `tawny-init` container that
chowns the app volume before Tawny starts. Without compose, do it once by
hand:

```sh
docker run --rm -v tawny_tawny-data:/data busybox:1.37 chown -R 10001:10001 /data
# or, for a bind mount
sudo chown -R 10001:10001 /srv/tawny/data
```

Place a TLS reverse proxy in front of port 8080. `TAWNY_PUBLIC_URL` must be the
public HTTPS origin for proxy URLs and WebSub lease callbacks. If the explicit
callback variable is omitted, Tawny derives it from a non-loopback public URL.

## Deploying from GHCR

The compose file above builds from source, which a home lab has no reason to do.
`.github/workflows/publish-staging.yml` builds the three images a deployment needs
and pushes them to GHCR, following the same shape as g3-ui's playground image
workflow. `compose.prod.yml` pulls them and builds nothing.

See [deployment.md](deployment.md) for the Portainer stack, the
environment variables it requires, and the one-time package visibility step.

## State, updates, and backups

`tawny_surrealdb-data` contains the SurrealDB SurrealKV files and
`tawny_tawny-data` contains extractor caches and the generated WebSub secret.
Compose does not delete either volume during ordinary stop, restart, or image
updates. Do not use `docker compose down -v` unless the library should be
erased.

`TAWNY_SURREALDB_VOLUME` and `TAWNY_APP_VOLUME` choose where each one
lives. A bare name is a Docker named volume, which Docker places under
`/var/lib/docker/volumes`; an absolute path is a bind mount instead. Use a path
when the stack directory is managed for you, as it is under Portainer, or when
the data belongs on a specific disk:

```sh
TAWNY_SURREALDB_VOLUME=/srv/tawny/surrealdb
TAWNY_APP_VOLUME=/srv/tawny/app
```

Both default to the named volumes, so leaving them unset keeps the existing
behaviour. Switching an existing stack from one to the other does not move any
data: copy it across first, or the containers come up empty. The init container
chowns whichever target it is given, so a fresh host directory needs no manual
permission setup.

These two are the only knobs for placing data under Docker. The container path
they are mounted at is fixed by the image, which sets `TAWNY_DATA_DIR=/data`;
that is the server's own setting for where it writes, and it is not worth
overriding for a container.

Versions are pinned through `.env` defaults (`SURREALDB_VERSION`,
`YTDLP_VERSION`, and `POT_PROVIDER_COMMIT`). Update one pin at a time, rebuild,
and verify playback before deploying it. The provider's commit is also in the
extractor's Dockerfile and `publish-staging.yml`; a test keeps them the same.

```sh
docker compose build pot-provider extractor
docker compose --profile production build tawny
docker compose --profile production up -d
```

SurrealDB defaults to a 2 GB container memory ceiling. Override
`SURREALDB_MEMORY_LIMIT` for a larger server after measuring the workload.

Back up the SurrealDB volume using your home lab's normal backup process.
Stop Tawny before restoring a database backup, and restart it after the restore
so its in-memory state and caches reflect the restored database.

## Legacy host mode

When `TAWNY_YTDLP_SERVICE_URL` is absent, Tawny can still run a binary from
`TAWNY_YTDLP_BIN` (or `PATH`) and can point that binary at
`TAWNY_PO_TOKEN_PROVIDER_URL`. This exists for diagnostics and migration; the
Compose sidecar is the supported self-contained setup.
