FROM rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS rust-toolchain

RUN rustup component add clippy rustfmt \
    && rustup set auto-self-update disable \
    && mkdir -p /usr/local/cargo/vendor \
    && printf '[net]\noffline = true\n' > /usr/local/cargo/config.toml \
    && chmod -R a+rX,go-w /usr/local/rustup /usr/local/cargo

FROM node:24.18.0@sha256:5711a0d445a1af54af9589066c646df387d1831a608226f4cd694fc59e745059

# Toolchain only: no source, test output, host Git metadata, or package caches.
ARG GIT_LOCKS_VERSION=0.9.0
ARG GIT_LOCKS_SHA256=73fab03f6eb1cdd9b410412f5b18ed18f3f39dfbc81ee40f2c157aaa605da0aa

RUN apt-get update \
    && apt-get install -y --no-install-recommends bash ca-certificates curl git jq make python3 shellcheck time \
    && curl -fsSL "https://github.com/git-stunts/locks/releases/download/v${GIT_LOCKS_VERSION}/git-locks" -o /usr/local/bin/git-locks \
    && printf '%s  /usr/local/bin/git-locks\n' "${GIT_LOCKS_SHA256}" | sha256sum -c - \
    && chmod 0755 /usr/local/bin/git-locks \
    && mkdir -p /opt/symphony-runtime \
    && npm install --prefix /opt/symphony-runtime --no-save @git-stunts/docker-guard@0.1.0 \
    && rm -rf /root/.npm /var/lib/apt/lists/* \
    && printf 'git-symphony isolated test runtime v1\n' > /opt/git-symphony-test-runtime

COPY --from=rust-toolchain /usr/local/rustup /opt/rustup
COPY --from=rust-toolchain /usr/local/cargo /opt/cargo

USER node
WORKDIR /work
ENV HOME=/home/node \
    PYTHONDONTWRITEBYTECODE=1 \
    GIT_CONFIG_NOSYSTEM=1 \
    RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo \
    CARGO_TARGET_DIR=/tmp/symphony-cargo-target \
    CARGO_NET_OFFLINE=true \
    CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_PROFILE_TEST_DEBUG=0 \
    PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
CMD ["sleep", "infinity"]
