# syntax=docker/dockerfile:1
FROM rust:1.100-slim-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --locked --release -p mimvox-server -p mimvox-worker \
    && install -D -t /out target/release/mimvox-server target/release/mimvox-worker

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl libgomp1 python3 tini \
    && rm -rf /var/lib/apt/lists/*
COPY --from=ghcr.io/astral-sh/uv:0.13.13 /uv /usr/local/bin/uv
# Debian marks its Python as managed by apt, and this image has no other use for it. The date, the day after this
# version came out, also fixes the versions of what runpod needs.
RUN uv pip install --system --break-system-packages --no-cache --exclude-newer 2026-12-12 runpod==2.5.0
COPY --from=build /out/ /usr/local/bin/
COPY engine/src /usr/local/lib/mimvox/engine/src
COPY engine/vendor /usr/local/lib/mimvox/engine/vendor
COPY presets /usr/local/lib/mimvox/presets
COPY tools/setup /usr/local/lib/mimvox/tools/setup
COPY COMMERCIAL-LICENSE.md DISCLAIMER.md LICENSE.md THIRD_PARTY_NOTICES.md /usr/local/lib/mimvox/
COPY docker/worker/handler.py /usr/local/lib/mimvox/worker/handler.py
RUN useradd --create-home --uid 1000 mimvox && install -d -o mimvox -g mimvox /work
ENV MIMVOX_RUNTIME=/runpod-volume/mimvox/runtime.toml MIMVOX_ENGINE_SRC=/usr/local/lib/mimvox/engine/src MIMVOX_WORK_DIR=/work \
    MIMVOX_INDEX_DIR=/work/data/index \
    XDG_CACHE_HOME=/work/cache XDG_CONFIG_HOME=/work/config PYTHONDONTWRITEBYTECODE=1
USER mimvox
ENTRYPOINT ["tini", "--"]
CMD ["python3", "/usr/local/lib/mimvox/worker/handler.py"]
