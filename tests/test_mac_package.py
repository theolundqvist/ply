"""Exercise the actual install scripts with no Apple tools or network access."""

import os
from pathlib import Path
import plistlib
import shlex
import shutil
import subprocess
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[1]


class MacPackage(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='Ply packaging ')
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.base = self.home / 'Library/Application Support/Ply'
        self.base.mkdir(parents=True)
        self.script = self.base / 'update-mac.sh'
        self.icon = self.base / 'Personal.icns'
        self.app = self.home / 'Applications/Ply.app'
        self.helpers = self.app / 'Contents/Helpers'
        self.app.parent.mkdir()
        self.bin = self.home / 'bin'
        self.bin.mkdir()
        self.env = dict(os.environ, HOME=str(self.home), PATH=f'{self.bin}:/usr/bin:/bin')
        self.executable(self.bin / 'cargo', '''
set -eu
echo "$*" >> "$HOME/builds"
mkdir -p "$CARGO_TARGET_DIR/debug"
while [ $# -gt 0 ]; do
    if [ "$1" = --bin ]; then
        shift
        printf 'binary: %s\\n' "$1" > "$CARGO_TARGET_DIR/debug/$1"
        chmod 755 "$CARGO_TARGET_DIR/debug/$1"
    fi
    shift
done
''')
        self.executable(self.bin / 'plutil', '''
if [ "$1" = -extract ]; then
    python3 -c '
import plistlib, sys
value = plistlib.load(open(sys.argv[1], "rb"))
for key in sys.argv[2].split("."):
    value = value[int(key) if isinstance(value, list) else key]
print(value)' "$4" "$2"
fi
''')
        self.executable(self.bin / 'codesign', 'test -z "${FAIL_SIGN:-}"')
        self.executable(self.base / 'refresh-ply-icon', 'echo refresh >> "$HOME/refreshed"')
        # Never register a test bundle with Launch Services on a developer Mac.
        self.package = self.home / 'package.sh'
        self.package.write_text((REPO / 'deploy/package-mac.sh').read_text().replace(
            'register=/System/', 'register=/nonexistent/'))

    @staticmethod
    def executable(path, body):
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def install(self, rev='same-revision', **kw):
        return subprocess.run(['bash', self.package, rev], cwd=REPO,
                              env={**self.env, **kw}, check=not kw, capture_output=True, text=True)

    def migrate(self, script=None):
        runner = script or REPO / 'deploy/refresh-mac-updater.sh'
        subprocess.run(['bash', runner, (REPO / 'deploy/update-mac.sh').read_text()],
                       cwd=REPO, env=self.env, check=True)

    def assert_complete(self):
        contents = self.app / 'Contents'
        self.assertEqual(list(contents.rglob('*.app')), [])
        self.assertNotIn('--bin ply-local', (self.home / 'builds').read_text())
        for path, binary in [('MacOS/Ply', 'ply-ui'), ('MacOS/ply-mcp', 'ply-mcp'), ('Helpers/ply', 'ply')]:
            self.assertTrue(os.access(contents / path, os.X_OK), path)
            self.assertEqual((contents / path).read_text().strip(), f'binary: {binary}')
        with (contents / 'Info.plist').open('rb') as f:
            plist = plistlib.load(f)
        self.assertEqual(plist['CFBundleIdentifier'], 'com.theolundqvist.ply')
        self.assertEqual(plist['CFBundleExecutable'], 'Ply')
        self.assertNotIn('CFBundleURLTypes', plist)
        icon = self.icon if self.icon.exists() else REPO / 'ui/Ply.icns'
        self.assertEqual((contents / 'Resources' / plist['CFBundleIconFile']).read_bytes(), icon.read_bytes())

    def test_local_only_installer_points_at_the_main_app(self):
        for tool in ['xcode-select', 'rustup', 'launchctl']:
            self.executable(self.bin / tool, 'exit 0')
        self.executable(self.bin / 'ssh', 'exit 1')
        installer = self.home / 'install-updates.sh'
        shutil.copyfile(REPO / 'deploy/install-updates.sh', installer)
        self.executable(self.home / 'update-mac.sh', 'exec bash "$HOME/package.sh" local-only')
        result = subprocess.run(['bash', installer, '--local-only'], cwd=REPO, env=self.env,
                                check=True, capture_output=True, text=True)
        self.assert_complete()
        self.assertEqual(shlex.split(result.stdout.splitlines()[-1])[-2:], ['open', str(self.app)])
        choice = self.base / 'window-host'
        self.assertEqual(choice.read_text().strip(), 'only-mac')
        choice.write_text('split-cloud')
        subprocess.run(['bash', installer, '--local-only'], cwd=REPO, env=self.env,
                       check=True, capture_output=True, text=True)
        self.assertEqual(choice.read_text(), 'split-cloud')

    def test_replace_two_app_bundle_and_partial_installs_at_same_revision(self):
        self.install()
        self.assert_complete()
        legacy = self.helpers / 'Ply Local.app'
        (legacy / 'Contents/MacOS').mkdir(parents=True)
        self.executable(legacy / 'Contents/MacOS/Ply Local', 'exit 0')
        (legacy / 'Contents/Info.plist').write_bytes(plistlib.dumps({
            'CFBundleIdentifier': 'com.theolundqvist.ply.local',
        }))
        # Never destroy the previous installation if signing its replacement fails.
        self.assertNotEqual(self.install(FAIL_SIGN='1').returncode, 0)
        self.assertTrue(legacy.is_dir())
        self.install()
        self.assert_complete()
        legacy.mkdir()
        self.install()
        self.assert_complete()
        # The nested app is gone, but the outer app still has its old handoff.
        info = self.app / 'Contents/Info.plist'
        plist = plistlib.loads(info.read_bytes())
        plist['CFBundleURLTypes'] = [{'CFBundleURLSchemes': ['ply-cloud']}]
        info.write_bytes(plistlib.dumps(plist))
        self.install()
        self.assert_complete()
        (self.helpers / 'ply').write_bytes(b'')  # Still executable, but truncated.
        self.install()
        self.assert_complete()
        (self.helpers / 'ply').chmod(0o644)
        self.install()
        self.assert_complete()

    def test_recover_missing_updater_only_for_managed_launch_agent(self):
        agent = self.home / 'Library/LaunchAgents/com.theolundqvist.ply.update.plist'
        agent.parent.mkdir()
        agent.write_bytes(plistlib.dumps({'ProgramArguments': ['/other/updater']}))
        self.migrate()
        self.assertFalse(self.script.exists())
        agent.write_bytes(plistlib.dumps({'ProgramArguments': [str(self.script)]}))
        self.migrate()
        self.assertEqual(self.script.read_bytes(), (REPO / 'deploy/update-mac.sh').read_bytes())
        self.assertTrue(os.access(self.script, os.X_OK))

    def test_icon_updater_migrates_exact_copy_and_repairs_same_revision(self):
        # Substitute a fixture's blob ID for the known legacy artwork updater.
        # No personal script, artwork or local configuration belongs in this repo.
        self.executable(self.script, 'echo legacy')
        old = self.script.read_bytes()
        digest = subprocess.check_output(['git', 'hash-object', self.script], text=True).strip()
        refresh = self.home / 'refresh.sh'
        refresh.write_text((REPO / 'deploy/refresh-mac-updater.sh').read_text().replace(
            'e469a30cbe07cf069d35f131dc3cdd2d74e3b2db', digest))
        self.package.write_text(self.package.read_text().replace(
            'e469a30cbe07cf069d35f131dc3cdd2d74e3b2db', digest))
        self.migrate(refresh)
        self.assertEqual(self.script.read_bytes(), (REPO / 'deploy/update-mac.sh').read_bytes())
        self.assertEqual((self.base / 'update-mac.sh.before-local').read_bytes(), old)
        self.migrate(refresh)
        shutil.copyfile(REPO / 'ui/Puffin.icns', self.icon)
        self.install()
        self.assert_complete()
        # Legacy artwork updater installed the current UI without the daemon.
        shutil.rmtree(self.helpers)
        self.install()
        self.assert_complete()
        count = (self.home / 'builds').read_text()
        self.install()
        self.assertEqual((self.home / 'builds').read_text(), count)
        shutil.copyfile(REPO / 'ui/Ply.icns', self.icon)
        self.install()
        self.assert_complete()
        self.assertEqual((self.home / 'builds').read_text(), count)
        self.assertEqual((self.home / 'refreshed').read_text(), 'refresh\nrefresh\n')
        self.assertNotEqual(self.install('next', FAIL_SIGN='1').returncode, 0)
        self.assert_complete()
        self.assertEqual((self.app / 'Contents/Resources/revision').read_text().strip(), 'same-revision')

    def test_do_not_replace_custom_updater_or_follow_symlink(self):
        self.executable(self.script, 'echo custom')
        old = self.script.read_bytes()
        self.migrate()
        self.assertEqual(self.script.read_bytes(), old)
        self.script.rename(self.base / 'custom')
        self.script.symlink_to('custom')
        self.migrate()
        self.assertTrue(self.script.is_symlink())
        self.assertEqual(self.script.read_bytes(), old)
        self.install()
        self.assertFalse((self.home / 'refreshed').exists())


if __name__ == '__main__':
    unittest.main()
