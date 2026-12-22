"""Exercise the Linux selector, watcher and the real Mac receiver without a Mac.

Only the SSH hop is replaced: rsync reads directly from a temporary worktree.
"""
import argparse
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess as sp
import sys
import tempfile
import unittest
from unittest.mock import patch

MAC = runpy.run_path(Path(__file__).resolve().parents[1] / 'deploy/mac')


@unittest.skipUnless(sys.platform == 'linux', 'Linux client')
class Preview(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.src = self.home / "work tree's files"
        self.dst = self.home / 'Previews/demo'
        self.folder = self.home / 'pull-abc'
        self.folder.mkdir()
        self.folder.joinpath('src').symlink_to(self.src)
        sp.run(['git', 'init', '-q', self.src], check=True)
        grant = self.home / 'Library/Application Support/Ply/cloud-bash.json'
        grant.parent.mkdir(parents=True)
        grant.write_text(json.dumps({'alias': 'fake', 'server': {
            'hostKey': 'fake', 'host': 'host.invalid', 'port': 22, 'user': 'me'}}))
        home = patch.dict(os.environ, HOME=tmp.name)
        home.start()
        self.addCleanup(home.stop)

    def pull(self, prior=None, fail=False):
        if not shutil.which('rsync'):
            self.skipTest('rsync required')
        files = MAC['snapshot'](self.src)
        command = MAC['sync_command']('demo', self.folder, prior, files)
        _, _, _, program, *args = shlex.split(command)
        run = sp.run

        def local(argv, **kwargs):
            self.assertEqual(argv[0], '/usr/bin/rsync')
            self.assertIn('-oStrictHostKeyChecking=yes', shlex.split(argv[argv.index('-e') + 1]))
            self.assertEqual(argv[-2], 'fake:pull-abc/src/')
            if fail:
                return sp.CompletedProcess(argv, 23)
            return run(['rsync', *argv[1:-2], str(self.src) + '/', argv[-1]], **kwargs)

        def manifest(argv):
            self.assertEqual(argv[-2:], ['fake', 'cat pull-abc/batch'])
            return (self.folder / 'batch').read_bytes()

        with patch.object(sys, 'argv', ['-c', *args]), patch.object(sp, 'run', local), \
                patch.object(sp, 'check_output', manifest):
            previous = os.umask(0o077)
            try:
                exec(program, {})
            finally:
                os.umask(previous)
        return files

    def test_names_and_source_boundaries(self):
        for arg in ('abc', '~/Previews/abc', str(self.home / 'Previews/abc')):
            self.assertEqual(MAC['preview_name'](arg), 'abc')
        for bad in ('.', '..', '~', '/tmp', '/Users/me', '../foo', 'a/b'):
            with self.assertRaises(argparse.ArgumentTypeError):
                MAC['preview_name'](bad)
        (self.src / 'escape').symlink_to('../private')
        with self.assertRaisesRegex(ValueError, 'internal symlink'):
            MAC['snapshot'](self.src)

    def test_edits_additions_removals_and_local_dependencies(self):
        root = self.src
        (root / '.gitignore').write_text('build/\n')
        for folder in ('node_modules', 'build', 'code'):
            (root / folder).mkdir()
            (root / folder / 'app').write_text('v1')
        (root / '.env').write_text('not synced')
        (root / '.env.example').write_text('template')
        sp.run(['git', '-C', root, 'add', '.'], check=True)
        files = self.pull()
        self.assertEqual(set(files), {'.gitignore', '.env.example', 'code/app'})
        (self.dst / '.env').write_text('local')
        (self.dst / 'node_modules').mkdir()
        (self.dst / 'node_modules/abi').write_text('mac')
        path = root / 'code/app'
        stamp = path.stat().st_mtime_ns
        path.write_text('v2')
        os.utime(path, ns=(stamp, stamp))
        (root / 'extra file').write_bytes(b'\x00added')
        files = self.pull(files)
        self.assertEqual((self.dst / 'code/app').read_text(), 'v2')
        self.assertEqual((self.dst / 'extra file').read_bytes(), b'\x00added')
        path.unlink()
        (root / 'extra file').unlink()
        self.pull(files)
        self.assertFalse((self.dst / 'code/app').exists())
        self.assertFalse((self.dst / 'extra file').exists())
        self.assertEqual((self.dst / '.env').read_text(), 'local')
        self.assertEqual((self.dst / 'node_modules/abi').read_text(), 'mac')

    def test_unmanaged_and_symlinked_destinations(self):
        self.dst.mkdir(parents=True)
        (self.dst / 'local').touch()
        with self.assertRaisesRegex(SystemExit, 'not a Ply preview'):
            self.pull()
        (self.dst / 'local').unlink()
        files = self.pull()
        (self.dst / 'sub').symlink_to(self.home)
        (self.src / 'sub').mkdir()
        (self.src / 'sub/lost').write_text('outside')
        with self.assertRaisesRegex(SystemExit, 'follow'):
            self.pull(files)
        self.assertFalse((self.home / 'lost').exists())

    def test_staged_failure_does_not_remove_or_claim_files(self):
        (self.src / 'previous').touch()
        files = self.pull()
        (self.src / 'previous').unlink()
        (self.src / 'next').touch()
        with self.assertRaisesRegex(SystemExit, 'rsync failed'):
            self.pull(files, fail=True)
        self.assertTrue((self.dst / 'previous').exists())
        (self.dst / 'next').write_text('local')
        with self.assertRaisesRegex(SystemExit, 'overwritten'):
            self.pull()
        self.assertEqual((self.dst / 'next').read_text(), 'local')

    def test_large_batch_and_directory_to_file(self):
        (self.src / 'sub').mkdir()
        for i in range(110):
            (self.src / 'sub' / ('a' * 80 + str(i))).touch()
        files = self.pull()
        self.assertTrue((self.folder / 'batch').exists())
        shutil.rmtree(self.src / 'sub')
        (self.src / 'sub').write_text('now a file')
        files = self.pull(files)
        self.assertEqual((self.dst / 'sub').read_text(), 'now a file')
        (self.src / 'sub').unlink()
        (self.src / 'sub').mkdir()
        (self.src / 'sub/child').touch()
        self.pull(files)
        self.assertTrue((self.dst / 'sub/child').exists())

    def test_case_collisions(self):
        (self.src / 'File').touch()
        (self.src / 'file').touch()
        with self.assertRaisesRegex(SystemExit, 'conflicting'):
            self.pull()

    def test_linux_watch_detects_atomic_save(self):
        stream = MAC['snapshots'](self.src, True)
        self.addCleanup(stream.close)
        self.assertEqual(next(stream), {})
        (self.src / 'tmp').write_text('hello')
        (self.src / 'tmp').rename(self.src / 'doc')
        self.assertEqual(set(next(stream)), {'doc'})

    def test_terminal_uses_private_self_cleaning_launcher(self):
        cmd = MAC['terminal_command']("cd ~/Previews/demo && echo 'my test' > result")
        fake = self.home / 'open'
        fake.write_text('#!/bin/bash\n[ "$1" = -a ] && [ "$2" = Terminal ] || exit 1\n'
                        'test -x "$3" && exec env SHELL=/bin/true "$3"\n')
        fake.chmod(0o700)
        self.dst.mkdir(parents=True)
        sp.run(['bash', '-ec', cmd.replace('/usr/bin/open', str(fake))], check=True,
               env=dict(os.environ, TMPDIR=str(self.home)))
        self.assertEqual((self.dst / 'result').read_text(), 'my test\n')
        self.assertEqual(list(self.home.glob('ply-terminal.*')), [])


if __name__ == '__main__':
    unittest.main()
