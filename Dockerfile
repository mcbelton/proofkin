# syntax=docker/dockerfile:1
#
# Proofkin's container image: an agent (a boss) with its web UI for a reverse proxy, such as
# deploy/compose.yaml runs on a VPS (docs/vps.md).
#
#   docker build -t proofkin .
#
# The final image is distroless: no shell and no package manager, running as the non-root
# user 65532. It holds no identity key: mount one read-only and name it in
# PROOFKIN_IDENTITY_FILE (docs/vps.md, Identity key).

FROM rust:1-bookworm AS build
# openssl links through native-tls; the keyring needs no system library.
RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# The dependencies first, in a layer of their own: it changes only with the manifest, the lock
# file, build.rs or vendor/, so a build with a layer cache (as CI's) compiles them once.
COPY Cargo.toml Cargo.lock build.rs ./
COPY .cargo .cargo
COPY vendor vendor
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src
COPY . .
# The repository whose releases the binary names (as release.yml builds it).
ARG PROOFKIN_RELEASE_REPO=mcbelton/proofkin
ENV PROOFKIN_RELEASE_REPO=${PROOFKIN_RELEASE_REPO}
# The web UI's scripts bundled and minified (scripts/bundle-ui.mjs), as the release's binaries
# serve them: release.yml's image job bundles them into this folder of the build context and
# names it. Empty, as in `docker build -t proofkin .`, the page loads each script on its own.
ARG PROOFKIN_UI_BUNDLE=
ENV PROOFKIN_UI_BUNDLE=${PROOFKIN_UI_BUNDLE}
# Touched, so Cargo builds Proofkin's own code instead of the empty stand-ins above.
RUN touch src/main.rs src/lib.rs \
    && cargo build --release --locked \
    && cp target/release/proofkin /usr/local/bin/proofkin
# The agent's folders, owned by the user it runs as: copied into the shell-less final image.
RUN mkdir -p /data/home /data/workspace

FROM gcr.io/distroless/cc-debian12:nonroot
ARG PROOFKIN_RELEASE_REPO=mcbelton/proofkin
LABEL org.opencontainers.image.title="Proofkin" \
      org.opencontainers.image.source="https://github.com/${PROOFKIN_RELEASE_REPO}" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
COPY --from=build /usr/local/bin/proofkin /usr/local/bin/proofkin
COPY --from=build --chown=65532:65532 /data /data
# Profiles under /data (mount a volume there); secrets other than the identity in its files,
# owner-only, since a container has no key store. PROOFKIN_IMAGE makes --upgrade say to pull
# the next tag instead.
ARG PROOFKIN_IMAGE=ghcr.io/mcbelton/proofkin
ENV PROOFKIN_HOME=/data \
    PROOFKIN_SECRET_STORE=file \
    PROOFKIN_IMAGE=${PROOFKIN_IMAGE} \
    HOME=/data/home
WORKDIR /data/workspace
USER 65532:65532
# The web UI, for the reverse proxy on the container network only. Never publish it.
EXPOSE 7420
# Without a service manager, the agent stops cleanly on Ctrl+C, which is SIGINT.
STOPSIGNAL SIGINT
HEALTHCHECK --interval=30s --timeout=10s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/proofkin", "ui", "health", "--port", "7420"]
ENTRYPOINT ["/usr/local/bin/proofkin"]
CMD ["--name", "boss", "--ui", "--ui-port", "7420", "--ui-listen", "0.0.0.0", "--no-open"]
