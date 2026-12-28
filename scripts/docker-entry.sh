#!/usr/bin/env bash
# Called only after the host runner has copied regular source files into tmpfs.
set -euo pipefail
# shellcheck source=require-docker.sh
source scripts/require-docker.sh

[[ ! -e .git ]]
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_PREFIX GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE

# Block all network Git transport protocols inside the test container.
git config --global protocol.http.allow never
git config --global protocol.https.allow never
git config --global protocol.ssh.allow never
git config --global protocol.git.allow never
git config --global init.defaultBranch main
git config --global user.name 'git-symphony tests'
git config --global user.email 'tests@example.invalid'

# Fresh isolated local repo with zero host history, remotes, hooks, or alternates.
git init -q -b isolated-input
git add --all
git commit -qm 'Isolated copied test input'

remotes=$(git remote)
[[ -z $remotes ]]
[[ ! -e .git/objects/info/alternates && ! -e .git/commondir ]]
git_dir=$(git rev-parse --absolute-git-dir)
[[ $git_dir == "/work/source/.git" ]]
printf 'Docker input: fresh local Git fixture; no remotes, host mounts, or network.\n'
