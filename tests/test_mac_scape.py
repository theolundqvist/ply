import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / 'deploy/mac-scape.sh'


@unittest.skipUnless(sys.platform.startswith('linux'), 'Harmless Linux tool fixtures only')
class MacScapeAdapter(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.repo = self.root / 'repo'
        self.repo.mkdir()
        self.cache = self.root / 'cache'
        self.cache.mkdir()
        self.bin = self.root / '.local/share/fnm/node-versions/v22.23.4/installation/bin'
        self.bin.mkdir(parents=True)
        self.real_git = shutil.which('git')
        self.env = dict(os.environ, HOME=str(self.root), PATH=str(self.bin) + ':' + os.environ['PATH'],
                        PLY_TASK_ROOT=str(self.cache), PLY_TASK_NAME='build',
                        PLY_MAC_CONFIG=str(self.root / 'config.json'), REAL_GIT=self.real_git,
                        GIT_CONFIG_GLOBAL='/dev/null', GIT_CONFIG_NOSYSTEM='1',
                        SCAPE_PREVIEW_PR='')
        (self.root / 'config.json').write_text(json.dumps({'device': '0' * 24}))
        self.git('init', '-b', 'approved')
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        self.git('remote', 'add', 'origin', 'git@github.com:scape-app/scape.git')
        (self.repo / 'ios/ScapeMobile.xcodeproj').mkdir(parents=True)
        (self.repo / 'tracked').write_text('original\n')
        self.git('add', 'tracked')
        self.git('commit', '-m', 'base')
        self.base = self.git('rev-parse', 'HEAD')
        self.env['PLY_SOURCE_SHA'] = self.base
        self.tool('uname', 'echo Darwin')
        self.tool('node', 'echo 22')
        self.tool('bun', 'exit 0')
        self.tool('xcrun', 'echo "Unexpected Apple command" >&2; exit 97')
        self.tool('codesign', 'echo "Unexpected signing command" >&2; exit 97')
        self.tool('xcodebuild', '''
if [[ $* != *-showBuildSettings* ]]; then echo "Unexpected build" >&2; exit 97; fi
echo '[{"target":"ScapeMobile","buildSettings":{"DEVELOPMENT_TEAM":"AAAAAAAAAA"}}]'
''')
        self.tool('git', '''
if [[ $1 == fetch ]]; then
  if [[ -n ${FETCH_SWITCH:-} ]]; then "$REAL_GIT" checkout "$FETCH_SWITCH" >/dev/null 2>&1; fi
  exit 0
fi
exec "$REAL_GIT" "$@"
''')

    def tool(self, name, body):
        target = self.bin / name
        target.write_text('#!/bin/bash\nset -e\n' + body + '\n')
        target.chmod(0o755)

    def git(self, *args):
        return subprocess.check_output([self.real_git, *args], cwd=self.repo, env=self.env,
                                       text=True, stderr=subprocess.DEVNULL).strip()

    def run_adapter(self, **env):
        return subprocess.run(['bash', str(SCRIPT)], cwd=self.repo, env=self.env | env,
                              text=True, capture_output=True, timeout=15)

    def refused(self, message, **env):
        result = self.run_adapter(**env)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse((self.repo / '.scratch/scape-dev-worker.lock').exists())
        return result

    def test_shell_syntax(self):
        subprocess.run(['bash', '-n', str(SCRIPT)], check=True)

    def test_missing_sha_and_unapproved_task(self):
        self.refused('full, lowercase 40-character', PLY_SOURCE_SHA='')
        self.refused('No Scape test command is approved', PLY_TASK_NAME='test')
        self.refused('Only build and install are approved', PLY_TASK_NAME='shell')
        self.assertEqual(self.git('rev-parse', 'HEAD'), self.base)

    def test_dirty_tracked_checkout_is_preserved(self):
        (self.repo / 'tracked').write_text('local edit\n')
        self.refused('Tracked local edits found')
        self.assertEqual((self.repo / 'tracked').read_text(), 'local edit\n')
        self.assertEqual(self.git('rev-parse', 'HEAD'), self.base)

    def test_non_fast_forward_preserves_branch_and_edits(self):
        self.git('checkout', '-b', 'other')
        (self.repo / 'tracked').write_text('other branch\n')
        self.git('commit', '-am', 'other')
        other = self.git('rev-parse', 'HEAD')
        self.git('checkout', 'approved')
        (self.repo / 'tracked').write_text('approved newer\n')
        self.git('commit', '-am', 'approved newer')
        before = self.git('rev-parse', 'HEAD')
        self.refused('not a forward update', PLY_SOURCE_SHA=other)
        self.assertEqual(self.git('rev-parse', 'HEAD'), before)
        self.assertEqual(self.git('branch', '--show-current'), 'approved')
        self.assertEqual((self.repo / 'tracked').read_text(), 'approved newer\n')

    def test_incorrect_origin_is_rejected(self):
        self.git('remote', 'set-url', 'origin', 'https://example.invalid/other.git')
        self.refused('Origin must be the fixed scape-app/scape')
        self.assertEqual(self.git('rev-parse', 'HEAD'), self.base)

    def test_credentialed_https_origin_is_accepted_without_disclosure(self):
        token = 'fixture-token-not-a-real-credential'
        origins = [
            f'https://{token}@github.com/scape-app/scape.git',
            f'https://user:{token}@github.com/scape-app/scape.git',
            f'https://user:{token}@github.com:443/scape-app/scape',
        ]
        for origin in origins:
            with self.subTest(origin_format=origins.index(origin)):
                self.git('remote', 'set-url', 'origin', origin)
                result = self.refused('Provisioned SQLite dependencies are missing')
                self.assertNotIn(token, result.stdout + result.stderr)
                self.assertEqual(self.git('remote', 'get-url', 'origin'), origin)
                self.assertEqual(self.git('rev-parse', 'HEAD'), self.base)

    def test_origin_identity_validation_rejects_other_destinations(self):
        token = 'fixture-private-value'
        origins = [
            f'https://{token}@github.com.example.invalid/scape-app/scape.git',
            f'https://github.com@evil.invalid/scape-app/scape.git',
            f'https://{token}@github.com/other/scape.git',
            f'https://{token}@github.com:8443/scape-app/scape.git',
            f'http://{token}@github.com/scape-app/scape.git',
            f'https://{token}@github.com/scape-app/scape.git?other=1',
            f'https://{token}@github.com/scape-app/scape.git#other',
            f'https://{token}@github.com/scape-app/scape.git/extra',
            f'https://{token}@github.com:notaport/scape-app/scape.git',
        ]
        for origin in origins:
            with self.subTest(origin_format=origins.index(origin)):
                self.git('remote', 'set-url', 'origin', origin)
                result = self.refused('Origin must be the fixed scape-app/scape')
                self.assertNotIn(token, result.stdout + result.stderr)
                self.assertEqual(self.git('remote', 'get-url', 'origin'), origin)

    def test_branch_changed_during_fetch_is_not_merged(self):
        self.git('checkout', '-b', 'requested')
        (self.repo / 'tracked').write_text('requested\n')
        self.git('commit', '-am', 'requested')
        requested = self.git('rev-parse', 'HEAD')
        self.git('checkout', 'approved')
        self.git('branch', 'user-work')
        self.refused('Checkout changed while preparing', PLY_SOURCE_SHA=requested, FETCH_SWITCH='user-work')
        self.assertEqual(self.git('branch', '--show-current'), 'user-work')
        self.assertEqual(self.git('rev-parse', 'HEAD'), self.base)
        self.assertEqual((self.repo / 'tracked').read_text(), 'original\n')

    def test_ignored_local_file_is_not_overwritten(self):
        (self.repo / '.gitignore').write_text('private-local\n')
        self.git('add', '.gitignore')
        self.git('commit', '-m', 'ignore')
        before = self.git('rev-parse', 'HEAD')
        self.git('checkout', '-b', 'requested')
        (self.repo / 'private-local').write_text('incoming tracked file\n')
        self.git('add', '-f', 'private-local')
        self.git('commit', '-m', 'new tracked file')
        requested = self.git('rev-parse', 'HEAD')
        self.git('checkout', 'approved')
        (self.repo / 'private-local').write_text('private local data\n')
        self.refused('Fast-forward refused', PLY_SOURCE_SHA=requested)
        self.assertEqual(self.git('rev-parse', 'HEAD'), before)
        self.assertEqual((self.repo / 'private-local').read_text(), 'private local data\n')


if __name__ == '__main__':
    unittest.main()
