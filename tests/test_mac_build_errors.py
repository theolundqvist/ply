import importlib.util
import os
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('worker', Path(__file__).parents[1] / 'deploy/ply-mac.py')
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class ScapeErrors(unittest.TestCase):
    sha = 'a' * 40
    failed = 'Scape Dev: Build failed; inspect build.log on the Mac. Signing and dependencies were not changed.'
    generic = 'Scape Dev: Build failed'

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.log = Path(temp.name) / 'build.log'
        self.cache = self.log.parent / 'Mac cache'
        self.run = self.cache / ('scape-' + self.sha + '.aB1234')
        self.run.mkdir(parents=True)
        self.build = self.run / 'build.log'
        self.build.write_text('/Users/owner/src/InboxView.swift:41:9: error: cannot find \'privateValue\' in scope\n')
        self.mark(self.run)

    def mark(self, path, reason=None):
        self.log.write_text(f'{reason or self.failed}\nScape Dev stopped; inspect Mac logs: {path}\n')

    def errors(self):
        return worker.scape_errors(self.log, self.cache, self.sha)

    def test_only_fixed_adapter_reasons(self):
        self.log.write_text('Scape Dev: Missing bun; prepare dependencies locally on the Mac.\n')
        self.assertEqual(self.errors(), 'Scape Dev: Missing bun')
        self.mark(self.run, 'Scape Dev: Requested SHA is not a forward update of private/branch.')
        self.assertEqual(self.errors(), 'Scape Dev: Requested SHA is not a forward update')
        self.mark(self.run, 'Scape Dev: Installation did not confirm success; inspect install.log and the phone before retrying.')
        self.assertEqual(self.errors(), 'Scape Dev: Installation did not confirm success')
        self.mark(self.run, 'Scape Dev: error: private data')
        self.assertEqual(self.errors(), '')
        self.log.unlink()
        self.assertEqual(self.errors(), '')

    def test_only_selected_build_and_fixed_diagnostics(self):
        other = self.cache / ('scape-' + self.sha + '.zzzzzz')
        other.mkdir()
        (other / 'build.log').write_text('Other.swift:1:1: error: missing argument\n')
        with self.build.open('a') as out:
            out.write('TOKEN=private example\nerror: https://secret@example.org\n')
            out.write('/Users/owner/SecretKey.swift:11:2: error: no such module \'Private\'\n')
            out.write('00008110-0000000000000001.mm:9:2: fatal error: \'private.h\' file not found\n')
            out.write('/tmp/ScapeMobile.xcodeproj: error: No profiles for \'private-id\' were found\n')
            out.write('error: Command PhaseScriptExecution failed with a nonzero exit code\n')
        self.assertEqual(self.errors().splitlines(), [
            self.generic, 'Xcode error at InboxView.swift:41:9: name or type not found',
            'Xcode error at line 11:2: no such module', 'Xcode error at line 9:2: file not found',
            'Xcode error: missing provisioning profile', 'Xcode error: build script failed',
        ])

    def test_requires_exact_run_and_revision(self):
        self.assertEqual(worker.scape_errors(self.log, self.cache, 'b' * 40), self.generic)
        for path in (self.run / '..' / self.run.name, self.run.parent / 'other', self.run.name):
            with self.subTest(path=path):
                self.mark(path)
                self.assertEqual(self.errors(), self.generic)
        self.log.write_text(self.failed + '\n')
        self.assertEqual(self.errors(), self.generic)

    def test_no_links_or_special_files(self):
        real = self.build.rename(self.cache / 'real')
        self.build.symlink_to(real)
        self.assertEqual(self.errors(), self.generic)
        self.build.unlink()
        os.mkfifo(self.build)
        self.assertEqual(self.errors(), self.generic)
        self.build.unlink()
        real.rename(self.build)
        target = self.run.rename(self.cache / 'other')
        self.run.symlink_to(target)
        self.assertEqual(self.errors(), self.generic)
        wrapper = self.log.rename(self.cache / 'wrapper')
        self.log.symlink_to(wrapper)
        self.assertEqual(self.errors(), '')

    def test_bounded_tail_and_distinct_error_count(self):
        self.build.write_text('Old.swift:1:1: error: no such module\n' + 'x' * 300000 + '\n' + ''.join(
            f'Source.swift:{i}:3: error: missing argument\n' * 2 for i in range(1, 50)))
        self.assertEqual(self.errors().splitlines(), [self.generic] + [
            f'Xcode error at Source.swift:{i}:3: missing argument' for i in range(1, 7)])


if __name__ == '__main__':
    unittest.main()
