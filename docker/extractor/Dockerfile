FROM node:22-bookworm-slim AS node-runtime

# yt-dlp and its PO-token plugin are Python programs installed with pip, so the
# image keeps a Python base for them. The service around them is Node, the
# same runtime yt-dlp uses for YouTube's JavaScript challenges.
FROM python:3.13-slim-bookworm

ARG YTDLP_VERSION=2026.12.12
# The yt-dlp plugin installed here and the pot-provider container in compose
# are two halves of one protocol, so they move together. The commit is the head
# of grqz/yt-dlp-bgptp#1, which has no release yet; why it and not bgutil is in
# docs/sabr.md. A test keeps it the same everywhere it is written.
ARG POT_PROVIDER_COMMIT=06e46776572ea12ad422c52bbb20e9b6c5d4e1ce

COPY --from=node-runtime /usr/local/bin/node /usr/local/bin/node

RUN python -m pip install --no-cache-dir \
    "yt-dlp[default]==${YTDLP_VERSION}" \
    "yt-dlp-bgptp @ https://github.com/grqz/yt-dlp-bgptp/archive/${POT_PROVIDER_COMMIT}.tar.gz#subdirectory=plugin" \
    && useradd --create-home --uid 10001 tawny

WORKDIR /app
COPY --chown=tawny:tawny server.mjs /app/server.mjs
# Tawny's own yt-dlp plugin, found through PYTHONPATH: what the server needs to
# stream SABR (docs/sabr.md).
COPY --chown=tawny:tawny yt_dlp_plugins /app/plugins/yt_dlp_plugins

USER tawny
ENV PORT=8080 \
    PYTHONPATH=/app/plugins \
    PYTHONDONTWRITEBYTECODE=1

EXPOSE 8080
HEALTHCHECK --interval=10s --timeout=4s --start-period=10s --retries=6 \
    CMD ["node", "-e", "fetch('http://127.0.0.1:8080/health',{signal:AbortSignal.timeout(3000)}).then(r=>process.exit(r.ok?0:1),()=>process.exit(1))"]

ENTRYPOINT ["node", "/app/server.mjs"]
