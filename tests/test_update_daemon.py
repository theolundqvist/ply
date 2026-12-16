"""Exercise the actual binary swap against temporary files, never the host service."""

import importlib.util
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location('updater', Path(__file__).parents[1] / 'deploy/update-daemon.py')
updater = importlib.util.module_from_spec(spec)
spec.loader.exec_module(updater)


class UpdateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        updater.state = root = Path(tmp.name)
        self.binary = root / 'ply'
        self.binary.write_text('old')
        self.built = root / 'new'
        self.built.write_text('new')
        self.db = sqlite3.connect(root / 'sessions.db')
        self.addCleanup(self.db.close)
        self.db.executescript('''CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
            CREATE TABLE events(seq INTEGER PRIMARY KEY);
            INSERT INTO events VALUES(11);''')

    def test_legacy_service_uses_current_cargo_artifact(self):
        cache = updater.state
        release = cache / 'target/release'
        release.mkdir(parents=True)
        (release / 'plywake').write_text('stale')
        with patch.object(updater, 'cache', cache, create=True), patch.object(updater, 'name', 'plywake'), \
             patch.object(updater, 'run') as build:
            self.assertEqual(updater.build_daemon(cache), release / 'ply')
            args = build.call_args.args
            self.assertEqual(args[args.index('--bin') + 1], 'ply')

    def test_waits_until_parked(self):
        replies = [{'ok': {'busy': n}} for n in (2, 1, 0)]
        with patch.object(updater, 'request', side_effect=replies), patch.object(updater.time, 'sleep') as sleep:
            updater.wait_for_turns(1, self.db)
            self.assertEqual(sleep.call_count, 2)

    def test_legacy_waits_for_gap_between_commands(self):
        self.db.executescript("""CREATE TABLE inbox(agent TEXT, state TEXT);
            INSERT INTO inbox VALUES('a','running');
            ALTER TABLE events ADD COLUMN agent TEXT;
            ALTER TABLE events ADD COLUMN kind TEXT;
            UPDATE events SET agent='a', kind='shell';""")
        with patch.object(updater, 'request', return_value={'error': 'unknown operation: prepare-update'}), \
             patch.object(updater.time, 'monotonic', side_effect=[0, 40, 41]), \
             patch.object(updater.time, 'sleep', side_effect=lambda _: self.db.execute(
                 "UPDATE events SET kind='shell_end'")) as sleep:
            updater.wait_for_turns(1, self.db)
            sleep.assert_called_once()

    def test_deadline(self):
        with patch.object(updater, 'request', return_value={'ok': {'busy': 1}}), \
             patch.object(updater.time, 'monotonic', side_effect=[0, 40, 90]), \
             patch.object(updater.time, 'sleep') as sleep:
            updater.wait_for_turns(1, self.db)
            sleep.assert_called_once()

    def test_rollback_before_recovery(self):
        self.check_rollback(consumed=False)

    def test_rollback_after_recovery(self):
        self.check_rollback(consumed=True)

    def check_rollback(self, consumed):
        run = updater.run
        restarts = []

        def fake_run(*args, **kwargs):
            if args[0] != 'fake-service':
                self.assertIn(args[0], ('mktemp', 'install', 'ln', 'mv', 'rm', 'rmdir'))
                return run(*args, **kwargs)
            self.assertEqual(args[1:], ('restart', 'ply.service'))
            marker, = self.db.execute("SELECT value FROM settings WHERE key='update_after'").fetchone()
            restarts.append((self.binary.read_text(), marker))
            if len(restarts) == 1:
                self.db.execute('INSERT INTO events VALUES(12)')
                if consumed:
                    self.db.execute('DELETE FROM settings')
                self.db.commit()

        with patch.multiple(updater, service=['fake-service'], run=fake_run,
                            service_binary=lambda pid: self.binary, connected=lambda pid: True,
                            property_of_service=lambda name: '1', wait_for_turns=lambda *a: None), \
             patch.object(updater, 'wait_for_daemon', side_effect=[RuntimeError('bad build'), None]), \
             patch.object(updater.os.path, 'samefile', return_value=True), \
             patch.object(updater.traceback, 'print_exc'), \
             self.assertRaisesRegex(SystemExit, 'restored previous daemon'):
            updater.install(self.binary, self.built, 1, self.binary.stat())
        self.assertEqual(restarts, [('new', '11'), ('old', '12' if consumed else '11')])
        self.assertEqual(self.binary.read_text(), 'old')


if __name__ == '__main__':
    unittest.main()
