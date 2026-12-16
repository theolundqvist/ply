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

    def test_only_approved_targets_and_no_pending_fanout(self):
        names = {'targets': ['owner', 'guest']}
        self.run_job('poll', names)
        with self.assertRaises(ValueError):
            self.run_job('install:other')
        self.run_job('install:all')
        self.assertEqual(self.run_job('poll', {'targets': ['owner', 'guest', 'other']}), {})
        self.assertEqual(self.run_job('status')['job']['state'], 'cancelled')
        self.run_job('poll', names)
        self.run_job('install:guest')
        self.assertEqual(self.run_job('poll', names)['action'], 'install:guest')
        with self.assertRaises(ValueError):
            worker.build({'devices': {'owner': 'phone'}}, 'install:guest')

    def test_guest_no_preset_even_with_stale_build(self):
        source = worker.BASE / 'source/ios'
        (source / 'Ply').mkdir(parents=True)
        (source / 'Ply/Server.json').write_text('owner')
        (source / 'Ply.xcodeproj').mkdir()
        (source / 'Ply.xcodeproj/project.pbxproj').write_text('PRODUCT_BUNDLE_IDENTIFIER = com.ludvig.ply;')
        app = worker.BASE / 'GuestDerivedData/Build/Products/Debug-iphoneos/Ply.app'
        app.mkdir(parents=True)
        config = dict(bundle='org.test.ply', team='TEST', host='private-host', device='primary',
                      devices={'owner': 'primary', 'guest': 'other'})
        (app / 'Info.plist').write_bytes(plistlib.dumps({'CFBundleIdentifier': config['bundle']}))
        (app / 'Server.json').write_text('stale')
        with patch.object(subprocess, 'run') as run, patch.object(subprocess, 'check_output', return_value='abc'):
            with self.assertRaises(worker.InstallFailure):
                worker.build(config, 'install:guest')
            self.assertFalse(any(c.args[0][0] == 'xcrun' for c in run.call_args_list))
            (app / 'Server.json').unlink()
            self.assertIn('guest: installed', worker.build(config, 'install:guest'))
            self.assertFalse((worker.BASE / 'ios/Ply/Server.json').exists())
            self.assertFalse(any('private-host' in c.args[0] for c in run.call_args_list))
            self.assertEqual(run.call_args.args[0][-2:], ('other', app))

    def test_all_reports_partial_success_without_retries(self):
        config = dict(devices={'owner': 'one', 'guest': 'two', 'third': 'three'})
        with patch.object(subprocess, 'run'), patch.object(subprocess, 'check_output', return_value='abc'), \
             patch.object(worker, 'compile_app', side_effect=[None, ValueError('offline'), None]) as compile_app:
            reply = worker.perform(config, dict(id='a'*32, action='install:all'))
            self.assertEqual(reply['state'], 'failed')
            self.assertIn('owner: installed, guest: failed (ValueError), third: installed', reply['result'])
            self.assertEqual([call.args[-1] for call in compile_app.call_args_list], ['one', 'two', 'three'])

    def test_enrollment_prompts_for_each_phone_and_requires_confirmation(self):
        import json
        (worker.BASE / 'config.json').write_text('{"device":"primary"}')
        def discover(args, **kwargs):
            rows = [dict(hardwareProperties=dict(deviceType='iPhone', udid=d*24),
                         deviceProperties=dict(name=d), connectionProperties=dict(pairingState=state))
                    for d, state in [('a', 'unpaired'), ('b', 'paired'), ('c', 'paired')]]
            args[-1].write_text(json.dumps({'result': {'devices': rows}}))
        with patch.object(subprocess, 'run', discover), patch.object(worker, 'setup') as setup, \
             patch('builtins.input', side_effect=['', '1', 'no', '', '1', '', '1', 'yes']), patch('builtins.print'):
            worker.enroll(['owner', 'guest'])
            setup.assert_not_called()
            worker.enroll(['owner', 'guest', 'third'])
            self.assertEqual(setup.call_args.args[1], {'owner': 'primary', 'guest': 'b'*24, 'third': 'c'*24})

    def test_watch_independent_targets_retry_and_no_implicit_guests(self):
        names = {'targets': ['guest', 'owner', 'other']}
        with patch.object(worker, 'ios_version', return_value='v1') as version, patch.object(worker, 'now') as clock:
            clock.return_value = 100
            def tick(name):
                worker.watch(self.db, [name])
                return self.run_job('poll', names)
            worker.watch(self.db, ['owner'])
            version.assert_not_called()
            self.run_job('poll', names)
            with self.assertRaises(ValueError):
                tick('all')
            self.assertEqual(tick('absent'), {})
            first = tick('owner')
            self.assertEqual(first['action'], 'install:owner')
            self.assertEqual(tick('guest'), {})
            self.run_job('poll', dict(id=first['id'], state='failed', result='unreachable'))
            self.assertEqual(tick('owner'), {})
            second = tick('guest')
            self.assertEqual(second['action'], 'install:guest')
            self.run_job('poll', dict(id=second['id'], state='ok', result='Installed'))
            clock.return_value += 120
            self.assertEqual(tick('guest'), {})
            self.assertEqual(tick('owner')['action'], 'install:owner')
            clock.return_value += 3000
            self.run_job('poll', names)
            self.assertEqual(tick('owner'), {})  # ambiguous completion
            version.return_value = 'v2'
            self.assertEqual(tick('guest')['action'], 'install:guest')
            self.assertEqual(self.run_job('status')['last_auto_install'], {'owner': 'expired', 'guest': 'running'})

    def test_fingerprint_ignores_non_shipping_changes(self):
        origin = worker.HOST_DIR / 'origin'
        subprocess.run(['git', 'init', '-q', '-b', 'main', origin], check=True)
        subprocess.run(['git', 'config', 'uploadpack.allowFilter', 'true'], cwd=origin, check=True)

        def commit(path):
            file = origin / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text('change')
            subprocess.run(['git', 'add', '.'], cwd=origin, check=True)
            subprocess.run(['git', '-c', 'user.name=Unit', '-c', 'user.email=test@example.com',
                            'commit', '-qm', 'change'], cwd=origin, check=True)
        for path in ('ios/project.yml', 'ios/project-push.yml', 'ios/Ply.entitlements',
                     'ios/Package.resolved', 'ios/configure.py', 'ios/Ply/App.swift'):
            commit(path)
        with patch.object(worker, 'REPO', str(origin)):
            first = worker.ios_version()
            commit('ios/README.md')
            self.assertEqual(first, worker.ios_version())
            commit('ios/Ply/Chat.swift')
            self.assertNotEqual(first, worker.ios_version())
