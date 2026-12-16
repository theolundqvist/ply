import importlib.util
from pathlib import Path
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('worker', Path(__file__).parents[1] / 'deploy/ply-mac.py')
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class MacWorker(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        worker.HOST_DIR = Path(temp.name)
        worker.BASE = Path(temp.name) / 'Mac'
        worker.BASE.mkdir()
        self.db = worker.database()
        self.addCleanup(self.db.close)

    def run_job(self, action, report=None):
        return worker.transaction(self.db, action, report)

    def test_single_claim_and_ambiguous_completion(self):
        self.assertIsNone(self.run_job('status')['last_seen_seconds_ago'])
        task = self.run_job('install')['job']
        with self.assertRaises(ValueError):
            self.run_job('build')
        self.assertEqual(self.run_job('poll'), dict(id=task['id'], action='install'))
        self.assertEqual(self.run_job('poll'), {})
        self.run_job('cancel')
        self.assertEqual(self.run_job('status')['job']['state'], 'running')
        with patch.object(worker, 'now', return_value=task['created'] + 3000):
            self.assertEqual(self.run_job('poll'), {})
            self.assertEqual(self.run_job('status')['job']['state'], 'expired')

    def test_no_stale_installs(self):
        task = self.run_job('install')['job']
        with patch.object(worker, 'now', return_value=task['created'] + 3601):
            self.assertEqual(self.run_job('poll'), {})
        self.run_job('test')
        self.run_job('cancel')
        self.assertEqual(self.run_job('poll'), {})

    def test_only_named_tasks(self):
        for job in [{'action': 'shell', 'id': 'a'*32}, {'action': 'test', 'id': '../x'},
                    {'action': 'install', 'id': 'b'*32, 'device': 'other'}]:
            with self.assertRaises(ValueError):
                worker.perform({}, job)

    def test_report_retry_does_not_rebuild(self):
        (worker.BASE / 'config.json').write_text('{"host":"mac"}')
        self.run_job('install')
        calls = []

        def exchange(host, report=None):
            reply = self.run_job('poll', report)
            if report and not calls:
                calls.append(1)
                raise TimeoutError()
            return reply

        with patch.object(worker, 'exchange', exchange), patch.object(worker, 'build', return_value='ok') as build:
            with self.assertRaises(TimeoutError):
                worker.tick()
            worker.tick()
            build.assert_called_once()
        self.assertEqual(self.run_job('status')['job']['state'], 'ok')
        self.assertFalse((worker.BASE / 'result.json').exists())

    def test_install_checks_bundle_and_targets_configured_phone(self):
        ios = worker.BASE / 'source/ios/Ply.xcodeproj'
        ios.mkdir(parents=True)
        (ios / 'project.pbxproj').write_text('PRODUCT_BUNDLE_IDENTIFIER = com.ludvig.ply;')
        app = worker.BASE / 'DerivedData/Build/Products/Debug-iphoneos/Ply.app'
        app.mkdir(parents=True)
        config = dict(bundle='org.test.ply', team='TEST', host='test-host', device='test-phone')
        with patch.object(subprocess, 'run') as run, patch.object(subprocess, 'check_output', return_value='abc'):
            (app / 'Info.plist').write_bytes(plistlib.dumps({'CFBundleIdentifier': 'wrong'}))
            with self.assertRaises(ValueError):
                worker.build(config, 'install')
            self.assertFalse(any(c.args[0][0] == 'xcrun' for c in run.call_args_list))
            (app / 'Info.plist').write_bytes(plistlib.dumps({'CFBundleIdentifier': config['bundle']}))
            self.assertEqual(worker.build(config, 'install'), 'Installed abc')
            self.assertEqual(run.call_args.args[0], ('xcrun', 'devicectl', 'device', 'install', 'app', '--device', 'test-phone', app))
