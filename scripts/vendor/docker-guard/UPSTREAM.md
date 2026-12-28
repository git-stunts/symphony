---
title: Vendored docker-guard provenance
summary: Records the exact upstream source and local adapter boundary for the vendored @git-stunts/docker-guard runtime.
type: reference
created: 2026-12-28T00:00:00-08:00
updated: 2026-12-28T05:55:00-08:00
visibility: public
authors:
  - James Ross
  - Antigravity
---

# Vendored docker-guard

This directory holds an unmodified copy of the runtime, package metadata, and Apache-2.0 license from [`git-stunts/docker-guard`](https://github.com/git-stunts/docker-guard/tree/aa086b41b5312765ffb5df7355d6af1a58cf3df0) at commit `aa086b41b5312765ffb5df7355d6af1a58cf3df0` (package version `0.1.0`).

The local [`scripts/require-docker.mjs`](../../require-docker.mjs) adapter supplies verified container evidence to `ensureDocker`. Vendoring this package allows raw container test invocations to fail closed on the host without any host package installation or network access.
