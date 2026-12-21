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


class ProjectMacWorker(unittest.TestCase):
    """Project capabilities supplement, never replace, the legacy Ply worker."""

    def setUp(self):
        import hashlib
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.base_patch = patch.object(worker, 'BASE', self.root / 'Mac')
        self.host_patch = patch.object(worker, 'HOST_DIR', self.root / 'Host')
        self.base_patch.start()
        self.host_patch.start()
        self.addCleanup(self.base_patch.stop)
        self.addCleanup(self.host_patch.stop)
        worker.BASE.mkdir()
        self.db = worker.database()
        self.addCleanup(self.db.close)
        self.cwd = self.root / 'checkout'
        self.cwd.mkdir()
        self.version = 'a' * 32
        self.script = worker.BASE / 'projects' / 'scape-dev' / self.version / 'build.sh'
        self.script.parent.mkdir(parents=True)
        self.script.write_text('#!/bin/sh\nset -eu\nprintf done > executed\n')
        self.script.chmod(0o700)
        self.sha = 'b' * 40
        self.profiles = {'scape-dev': {
            'version': self.version, 'cwd': str(self.cwd),
            'path': '/usr/bin:/bin',
            'tasks': {'build': {'script': str(self.script),
                               'sha256': hashlib.sha256(self.script.read_bytes()).hexdigest()}}}}
        self.write_profiles()
        self.advertisement = {'targets': [], 'projects': {
            'scape-dev': {'version': self.version, 'tasks': ['build']}}}

    def write_profiles(self):
        import json
        path = worker.BASE / 'projects.json'
        path.write_text(json.dumps(self.profiles))
        path.chmod(0o600)

    def action(self, task='build', version=None, sha=None):
        return ':'.join(('project', 'scape-dev', task, version or self.version,
                         sha or self.sha))

    def perform(self, action=None):
        return worker.perform({}, {'id': 'c' * 32, 'action': action or self.action()})

    def test_project_wire_validation(self):
        for action in (self.action(), self.action(sha='local')):
            worker.validate({'id': 'c' * 32, 'action': action})
        invalid = [
            'project:scape-dev:build', self.action() + ':extra',
            self.action(version='a' * 31), self.action(version='A' * 32),
            self.action(sha='b' * 39), self.action(sha='B' * 40),
            self.action(sha='main'), self.action(task=''),
            self.action(task='x' * 25), self.action(task='../build'),
            'project:' + 'p' * 25 + ':build:' + self.version + ':' + self.sha,
            'project:scape-dev:build:' + self.version + ':' + 'b' * 4096,
        ]
        for action in invalid:
            with self.subTest(action=action[:100]), self.assertRaises(ValueError):
                worker.validate({'id': 'c' * 32, 'action': action})
        with self.assertRaises(ValueError):
            worker.validate({'id': 'c' * 32, 'action': self.action(), 'script': str(self.script)})

    def test_approved_script_runs_in_approved_directory(self):
        result = self.perform()
        self.assertEqual(result['state'], 'ok', result)
        self.assertEqual((self.cwd / 'executed').read_text(), 'done')

    def test_script_failure_is_reported(self):
        import hashlib
        self.script.write_text('#!/bin/sh\nexit 7\n')
        self.profiles['scape-dev']['tasks']['build']['sha256'] = hashlib.sha256(self.script.read_bytes()).hexdigest()
        self.write_profiles()
        result = self.perform()
        self.assertEqual(result['state'], 'failed', result)
        self.assertFalse((self.cwd / 'executed').exists())

    def test_unapproved_task_and_changed_approval_do_not_execute(self):
        for action in (self.action(task='deploy'), self.action(version='d' * 32)):
            with self.subTest(action=action):
                result = self.perform(action)
                self.assertEqual(result['state'], 'failed', result)
                self.assertFalse((self.cwd / 'executed').exists())

    def test_modified_script_is_not_executed(self):
        self.script.write_text(self.script.read_text() + '# changed after approval\n')
        result = self.perform()
        self.assertEqual(result['state'], 'failed', result)
        self.assertFalse((self.cwd / 'executed').exists())

    def test_locally_revoked_project_is_not_executed(self):
        self.profiles.clear()
        self.write_profiles()
        result = self.perform()
        self.assertEqual(result['state'], 'failed', result)
        self.assertFalse((self.cwd / 'executed').exists())

    def test_project_claim_requires_current_worker_capability(self):
        worker.transaction(self.db, 'poll', self.advertisement)
        worker.transaction(self.db, self.action())
        # A legacy worker must not be handed a generic project action.
        self.assertEqual(worker.transaction(self.db, 'poll', {'targets': []}), {})
        self.assertNotEqual(worker.transaction(self.db, 'status')['job']['state'], 'running')

    def test_project_claim_and_completion(self):
        worker.transaction(self.db, 'poll', self.advertisement)
        task = worker.transaction(self.db, self.action())['job']
        claimed = worker.transaction(self.db, 'poll', self.advertisement)
        self.assertEqual(claimed, {'id': task['id'], 'action': self.action()})
        self.assertEqual(worker.transaction(self.db, 'poll', self.advertisement), {})
        result = worker.transaction(self.db, 'poll', {
            'id': task['id'], 'state': 'ok', 'result': 'built'})
        self.assertEqual(result, {'ack': task['id']})
        self.assertEqual(worker.transaction(self.db, 'status')['job']['state'], 'ok')

    def test_unadvertised_project_cannot_be_queued(self):
        with self.assertRaises(ValueError):
            worker.transaction(self.db, self.action())
        worker.transaction(self.db, 'poll', self.advertisement)
        with self.assertRaises(ValueError):
            worker.transaction(self.db, self.action(task='deploy'))
        with self.assertRaises(ValueError):
            worker.transaction(self.db, self.action(version='d' * 32))

    def test_project_revocation_cancels_queued_work(self):
        worker.transaction(self.db, 'poll', self.advertisement)
        worker.transaction(self.db, self.action())
        self.assertEqual(worker.transaction(self.db, 'poll', {'targets': [], 'projects': {}}), {})
        self.assertEqual(worker.transaction(self.db, 'status')['job']['state'], 'cancelled')

    def test_project_approval_change_cancels_queued_work(self):
        worker.transaction(self.db, 'poll', self.advertisement)
        worker.transaction(self.db, self.action())
        self.advertisement['projects']['scape-dev']['version'] = 'd' * 32
        self.assertEqual(worker.transaction(self.db, 'poll', self.advertisement), {})
        self.assertEqual(worker.transaction(self.db, 'status')['job']['state'], 'cancelled')

    def test_project_result_retry_does_not_execute_twice(self):
        import json
        (worker.BASE / 'config.json').write_text(json.dumps({'host': 'test-host'}))
        worker.transaction(self.db, 'poll', self.advertisement)
        worker.transaction(self.db, self.action())
        lost_ack = []

        def exchange(host, report=None):
            reply = worker.transaction(self.db, 'poll', report)
            if report and 'state' in report and not lost_ack:
                lost_ack.append(True)
                raise TimeoutError('ack lost')
            return reply

        with patch.object(worker, 'exchange', exchange), \
             patch.object(worker, 'perform', wraps=worker.perform) as perform:
            with self.assertRaises(TimeoutError):
                worker.tick()
            self.assertTrue((worker.BASE / 'result.json').exists())
            worker.tick()
            perform.assert_called_once()
        self.assertEqual((self.cwd / 'executed').read_text(), 'done')
        self.assertFalse((worker.BASE / 'result.json').exists())
        self.assertEqual(worker.transaction(self.db, 'status')['job']['state'], 'ok')

    def test_revision_and_task_environment_are_local_bindings(self):
        import hashlib
        self.script.write_text('#!/bin/sh\nset -eu\nprintf "%s" "$PLY_SOURCE_SHA" > revision\n'
                               'printf "%s" "$PLY_TASK_NAME" > task-name\n'
                               'printf "%s" "$PLY_TASK_ROOT" > task-root\n')
        self.profiles['scape-dev']['tasks']['build']['sha256'] = hashlib.sha256(self.script.read_bytes()).hexdigest()
        self.write_profiles()
        for revision, expected in ((self.sha, self.sha), ('local', '')):
            with self.subTest(revision=revision):
                result = self.perform(self.action(sha=revision))
                self.assertEqual(result['state'], 'ok', result)
                self.assertEqual((self.cwd / 'revision').read_text(), expected)
                self.assertEqual((self.cwd / 'task-name').read_text(), 'build')
                self.assertEqual((self.cwd / 'task-root').read_text(),
                                 str(worker.BASE / 'projects' / 'scape-dev' / 'cache'))

    def test_project_capabilities_are_bounded_and_strict(self):
        capability = {'version': self.version, 'tasks': ['build']}
        invalid = [[], {'bad/name': capability},
                   {'scape-dev': {'version': self.version, 'tasks': []}},
                   {'scape-dev': {'version': self.version, 'tasks': ['build', 'build']}},
                   {'scape-dev': {'version': self.version, 'tasks': ['t' + str(i) for i in range(11)]}},
                   {'scape-dev': {'version': self.version, 'tasks': ['build'], 'cwd': str(self.cwd)}},
                   {'p' + str(i): capability for i in range(21)}]
        for projects in invalid:
            with self.subTest(projects=projects), self.assertRaises(ValueError):
                worker.transaction(self.db, 'poll', {'targets': [], 'projects': projects})

    def test_local_approval_requires_mac_and_explicit_confirmation(self):
        import argparse
        args = argparse.Namespace(name='scape-dev', directory=str(self.cwd),
                                  task=[('build', str(self.script))])
        before = (worker.BASE / 'projects.json').read_bytes()
        with patch.object(worker.sys, 'platform', 'linux'), self.assertRaises(ValueError):
            worker.approve_project(args)
        with patch.object(worker.sys, 'platform', 'darwin'), \
             patch('builtins.input', return_value='no'), patch('builtins.print'):
            worker.approve_project(args)
        self.assertEqual((worker.BASE / 'projects.json').read_bytes(), before)

    def test_local_approval_copies_script_and_rotates_generation(self):
        import argparse
        import json
        source = self.root / 'reviewed.sh'
        source.write_text('#!/bin/sh\nprintf approved > executed\n')
        args = argparse.Namespace(name='scape-dev', directory=str(self.cwd),
                                  task=[('build', str(source))])
        with patch.object(worker.sys, 'platform', 'darwin'), \
             patch('builtins.input', return_value='yes'), patch('builtins.print'):
            worker.approve_project(args)
        profile = json.loads((worker.BASE / 'projects.json').read_text())['scape-dev']
        self.assertNotEqual(profile['version'], self.version)
        copied = Path(profile['tasks']['build']['script'])
        self.assertNotEqual(copied, source)
        self.assertEqual(copied.read_bytes(), source.read_bytes())
        source.write_text('# changed source after approval\n')
        result = self.perform(self.action(version=profile['version']))
        self.assertEqual(result['state'], 'ok', result)
        self.assertEqual((self.cwd / 'executed').read_text(), 'approved')
        with patch.object(worker.sys, 'platform', 'darwin'), patch('builtins.print'):
            worker.revoke_project('scape-dev')
        result = self.perform(self.action(version=profile['version']))
        self.assertEqual(result['state'], 'failed', result)

    def test_project_script_cannot_consume_its_own_program_from_stdin(self):
        import hashlib
        self.script.write_text('#!/bin/sh\nset -eu\ncat > swallowed\nprintf done > executed\n')
        self.profiles['scape-dev']['tasks']['build']['sha256'] = hashlib.sha256(self.script.read_bytes()).hexdigest()
        self.write_profiles()
        result = self.perform()
        self.assertEqual(result['state'], 'ok', result)
        self.assertEqual((self.cwd / 'swallowed').read_bytes(), b'')
        self.assertEqual((self.cwd / 'executed').read_text(), 'done')

    def test_host_only_setup_does_not_require_xcode_or_ios_settings(self):
        import argparse
        import json
        args = argparse.Namespace(host='test-host')
        plist = self.root / 'LaunchAgents' / 'test.plist'
        with patch.object(worker.sys, 'platform', 'darwin'), \
             patch.object(worker, 'PLIST', plist), patch.object(worker, 'unload'), \
             patch.object(worker.shutil, 'which', return_value=None) as which, \
             patch.object(worker.subprocess, 'check_output', return_value=b'{"job":null}'), \
             patch.object(worker.subprocess, 'run') as run, patch('builtins.print'):
            worker.setup(args)
        config = json.loads((worker.BASE / 'config.json').read_text())
        self.assertEqual(config['host'], 'test-host')
        self.assertFalse(config['ios_enabled'])
        self.assertNotIn('device', config)
        which.assert_not_called()
        self.assertEqual(run.call_args.args[0][:2], ['launchctl', 'bootstrap'])
        self.assertTrue((worker.BASE / 'projects.json').exists())

    def test_project_only_worker_refuses_legacy_ios_execution(self):
        with patch.object(worker, 'build') as build:
            result = worker.perform({'host': 'test-host', 'ios_enabled': False},
                                    {'id': 'c' * 32, 'action': 'install'})
        self.assertEqual(result['state'], 'failed', result)
        build.assert_not_called()

    def test_setup_refuses_while_tick_is_active_without_touching_configuration(self):
        import argparse
        import json
        config_file = worker.BASE / 'config.json'
        config_file.write_text(json.dumps({'host': 'test-host', 'ios_enabled': False}))
        before = config_file.read_bytes()
        checks = []

        def exchange(host, report=None):
            with patch.object(worker.sys, 'platform', 'darwin'), \
                 patch.object(worker, 'unload') as unload, \
                 patch.object(worker.subprocess, 'check_output') as remote_status, \
                 self.assertRaises(ValueError):
                worker.setup(argparse.Namespace(host='replacement-host'))
            unload.assert_not_called()
            remote_status.assert_not_called()
            self.assertEqual(config_file.read_bytes(), before)
            checks.append(True)
            return {}

        with patch.object(worker, 'exchange', exchange):
            worker.tick()
        self.assertEqual(checks, [True])

    def test_setup_preserves_pending_result_and_existing_configuration(self):
        import argparse
        import json
        config_file = worker.BASE / 'config.json'
        config_file.write_text(json.dumps({'host': 'test-host', 'ios_enabled': False}))
        pending = worker.BASE / 'result.json'
        report = json.dumps({'id': 'c' * 32, 'state': 'ok', 'result': 'already executed'})
        pending.write_text(report)
        before = config_file.read_bytes()
        with patch.object(worker.sys, 'platform', 'darwin'), \
             patch.object(worker, 'unload') as unload, \
             patch.object(worker.subprocess, 'check_output') as remote_status, \
             self.assertRaises(ValueError):
            worker.setup(argparse.Namespace(host='replacement-host'))
        unload.assert_not_called()
        remote_status.assert_not_called()
        self.assertEqual(pending.read_text(), report)
        self.assertEqual(config_file.read_bytes(), before)

    def test_second_tick_cannot_execute_or_consume_pending_result(self):
        import json
        (worker.BASE / 'config.json').write_text(json.dumps({'host': 'test-host'}))
        pending = worker.BASE / 'result.json'
        report = json.dumps({'id': 'c' * 32, 'state': 'ok', 'result': 'already executed'})
        pending.write_text(report)
        with worker.worker_lock(), patch.object(worker, 'exchange') as exchange, \
             patch.object(worker, 'perform') as perform, self.assertRaises(ValueError):
            worker.tick()
        exchange.assert_not_called()
        perform.assert_not_called()
        self.assertEqual(pending.read_text(), report)

    def test_project_timeout_cleans_up_process_group_and_snapshot(self):
        import signal
        from unittest.mock import call
        with patch.object(worker.subprocess, 'Popen') as popen, \
             patch.object(worker.os, 'killpg') as killpg, \
             patch.object(worker.time, 'sleep'):
            process = popen.return_value
            process.pid = 987654
            process.wait.side_effect = [subprocess.TimeoutExpired('approved-script', 42 * 60), 0]
            result = self.perform()
        self.assertEqual(result['state'], 'failed', result)
        self.assertEqual(killpg.call_args_list,
                         [call(987654, signal.SIGTERM), call(987654, signal.SIGKILL)])
        self.assertEqual(process.wait.call_args_list, [call(timeout=42 * 60), call()])
        self.assertTrue(popen.call_args.kwargs['start_new_session'])
        self.assertEqual(popen.call_args.kwargs['stdin'], subprocess.DEVNULL)
        snapshot = Path(popen.call_args.args[0][1])
        self.assertFalse(snapshot.exists())
        self.assertTrue(self.script.exists())
