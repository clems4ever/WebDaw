# Web DAW: the server and its web interface in one image.
#
#   docker build -t webdaw .
#   docker run -p 7890:7890 -v webdaw-data:/data -e DAW_PUBLIC_URL=http://localhost:7890 webdaw
#
# Configuration is by environment (see `daw` without arguments): DAW_PUBLIC_URL, the address
# people use; GOOGLE_CLIENT_ID and GOOGLE_CLIENT_SECRET for signing in. Everything the server
# keeps (accounts, projects, samples) is under /data.

# ---------------------------------------------------------------------------------- web interface
FROM docker.io/library/node:22-bookworm-slim AS ui
WORKDIR /src/ui
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
COPY ui/package.json ui/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY ui/ ./
# the browser engine's JavaScript (its WebAssembly module is built with the server, below)
COPY wasm/js /src/wasm/js
RUN npm run build

# ------------------------------------------------------------------------------------------ server
FROM docker.io/library/rust:1.94-bookworm AS server
WORKDIR /src
# the whole workspace (its members are listed in Cargo.toml), without the web interface
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo ./.cargo
COPY src ./src
COPY core ./core
COPY wasm ./wasm
COPY api ./api
COPY tools ./tools
COPY testplugins ./testplugins
# the server, and the same engine built for the browser, which plays live notes there
# (served as /engine/daw.wasm)
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin daw && cp target/release/daw /usr/local/bin/daw \
 && rustup target add wasm32-unknown-unknown \
 && cargo build --release --locked -p daw-wasm --target wasm32-unknown-unknown \
 && cp target/wasm32-unknown-unknown/release/daw_wasm.wasm /usr/local/share/daw.wasm

# ----------------------------------------------------------------------------------------- runtime
FROM docker.io/library/debian:bookworm-slim
# ffmpeg: FLAC and MP3 export; curl: the health check; tini: signals and child processes
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates ffmpeg curl tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin daw \
 && mkdir -p /data && chown daw:daw /data
COPY --from=server /usr/local/bin/daw /usr/local/bin/daw
COPY --from=ui /src/ui/dist /app/ui
COPY --from=server /usr/local/share/daw.wasm /app/ui/engine/daw.wasm
ENV DAW_DATA=/data \
    DAW_HOST=0.0.0.0 \
    DAW_PORT=7890 \
    DAW_WEB=/app/ui
USER daw
VOLUME ["/data"]
EXPOSE 7890
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:7890/auth/config || exit 1
ENTRYPOINT ["tini", "--", "daw"]
CMD ["serve"]
