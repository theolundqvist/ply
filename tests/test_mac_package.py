"""Exercise the actual install scripts with no Apple tools or network access."""

import os
from pathlib import Path
import plistlib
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
        self.local = self.app / 'Contents/Helpers/Ply Local.app'
        self.app.parent.mkdir()
        self.bin = self.home / 'bin'
        self.bin.mkdir()
        self.env = dict(os.environ, HOME=str(self.home), PATH=f'{self.bin}:/usr/bin:/bin')
        self.executable(self.bin / 'cargo', '''
set -eu
echo build >> "$HOME/builds"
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
    python3 -c 'import plistlib,sys; print(plistlib.load(open(sys.argv[1], "rb"))[sys.argv[2]])' "$4" "$2"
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
        for binary in ['MacOS/Ply', 'MacOS/ply-mcp', 'Helpers/ply',
                       'Helpers/Ply Local.app/Contents/MacOS/Ply Local']:
            self.assertTrue(os.access(self.app / 'Contents' / binary, os.X_OK), binary)
        with (self.local / 'Contents/Info.plist').open('rb') as f:
            self.assertEqual(plistlib.load(f)['CFBundleIdentifier'], 'com.theolundqvist.ply.local')
        with (self.app / 'Contents/Info.plist').open('rb') as f:
            name = plistlib.load(f)['CFBundleIconFile']
        self.assertEqual((self.app / 'Contents/Resources' / name).read_bytes(), self.icon.read_bytes())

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
        # Legacy updater installed a current Cloud binary but neither local helper.
        shutil.rmtree(self.app / 'Contents/Helpers')
        self.install()
        self.assert_complete()
        (self.local / 'Contents/Info.plist').unlink()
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
