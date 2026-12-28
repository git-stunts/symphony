#!/usr/bin/env python3
"""Verify the hermetic copy-in Docker boundary and raw-entry guard refusals."""
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
subprocess.run(["node", str(ROOT / "scripts/require-docker.mjs")], check=True)

import os
import shutil
import tempfile

assert ROOT == Path('/work/source'), f'expected /work/source, got {ROOT}'
assert os.environ.get('GIT_STUNTS_DOCKER') == '1', 'GIT_STUNTS_DOCKER must be 1'
assert subprocess.check_output(['git', 'remote'], cwd=ROOT) == b'', 'copied repo must have zero git remotes'
assert not (ROOT / '.git/objects/info/alternates').exists()
assert not (ROOT / '.git/commondir').exists()
assert subprocess.check_output(['git', 'rev-parse', '--absolute-git-dir'], cwd=ROOT).strip() == b'/work/source/.git'
assert sorted(p.name for p in Path('/sys/class/net').iterdir()) == ['lo'], 'container network must be loopback-only (--network=none)'
assert not Path('/var/run/docker.sock').exists()
assert os.getuid() != 0, 'container must run unprivileged'
assert os.environ['TMPDIR'] == '/tmp'

for proto in ('http', 'https', 'ssh', 'git'):
    val = subprocess.check_output(['git', 'config', '--global', f'protocol.{proto}.allow'], text=True).strip()
    assert val == 'never', f'expected protocol.{proto}.allow=never, got {val!r}'

for mount, limit in (('/work', 512), ('/tmp', 512), ('/home/node', 32), ('/evidence', 16), ('/dev/shm', 16)):
    fs = os.statvfs(mount)
    assert fs.f_blocks * fs.f_frsize <= limit * 1024**2, (mount, fs)

assert (ROOT.parent / 'artifacts').resolve() == Path('/evidence/artifacts')

# Raw execution outside /work/source must fail closed even if env vars are spoofed.
with tempfile.TemporaryDirectory(prefix='git-symphony-guard-') as tmp:
    candidate = Path(tmp)
    for directory in ('scripts', 'test', 'bin', 'lib'):
        shutil.copytree(ROOT / directory, candidate / directory)
    entries = [
        ('bash', Path('test/test_symphony.sh')),
        ('bash', Path('test/test_multi_concert.sh')),
        ('python3', Path('scripts/docker-exec.py')),
    ]
    for interpreter, entry in entries:
        env = dict(os.environ, GIT_STUNTS_DOCKER='1', GITHUB_ACTIONS='true')
        result = subprocess.run(
            [interpreter, str(candidate / entry)],
            cwd=candidate,
            env=env,
            text=True,
            capture_output=True,
            timeout=10,
        )
        assert result.returncode != 0, (entry, result.stdout, result.stderr)
        assert 'HOST EXECUTION PROHIBITED' in result.stderr, (entry, result.stderr)

print(f'Docker boundary: isolated Git (0 remotes), offline unprivileged runtime, and {len(entries)} raw-entry refusals passed')
