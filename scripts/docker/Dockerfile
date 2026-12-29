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

USER node
WORKDIR /work
ENV HOME=/home/node PYTHONDONTWRITEBYTECODE=1 GIT_CONFIG_NOSYSTEM=1
CMD ["sleep", "infinity"]
