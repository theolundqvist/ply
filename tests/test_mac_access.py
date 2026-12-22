import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'deploy/ply-mac.py'
spec = importlib.util.spec_from_file_location('worker', SCRIPT)
w = importlib.util.module_from_spec(spec)
spec.loader.exec_module(w)


class Access(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        w.HOST_DIR = self.root / 'server'
        w.BASE = self.root / 'Mac'
        w.BASE.mkdir()
        w.SHARE = self.root / 'Ply Share'
        w.PLIST = self.root / 'worker.plist'
        w.PLIST.touch()
        self.db = w.database()
        self.addCleanup(self.db.close)
        self.config = {'host': 'linux', 'device': 'private-destination', 'ios_enabled': True}
        (w.BASE / 'config.json').write_text(json.dumps(self.config))
        self.installed = w.BASE / 'worker.py'
        self.installed.write_text('old version')
        self.grant = w.BASE / 'access.json'
        self.summary = {'version': 'd' * 32, 'tasks': ['build', 'install']}
        (w.BASE / 'projects.json').write_text(json.dumps({'scape': self.summary}))

    def status(self):
        return w.transaction(self.db, 'status')

    def approve(self, *scopes, answer='yes'):
        with patch.object(w.sys, 'platform', 'darwin'), patch('builtins.input', return_value=answer), \
             patch('builtins.print'), patch.object(w.subprocess, 'check_output', return_value=json.dumps(self.status())):
            w.configure_access(list(scopes))

    def tick(self):
        with patch.object(w, 'exchange', lambda host, report: w.transaction(self.db, 'poll', report)):
            w.tick()

    def action(self, suffix):
        return 'access:' + json.loads(self.grant.read_text())['policy']['version'] + ':' + suffix

    def test_explicit_opt_in_local_only_and_preserves_existing_build_enrollment(self):
        before = (w.BASE / 'config.json').read_bytes(), (w.BASE / 'projects.json').read_bytes()
        with patch.object(sys, 'platform', 'linux'), self.assertRaises(ValueError):
            w.configure_access(['diagnostics'])
        self.approve('diagnostics', 'files', answer='no')
        self.assertFalse(w.SHARE.exists() or self.grant.exists())
        self.assertEqual(self.installed.read_text(), 'old version')
        self.approve('diagnostics', 'files', 'scape-errors')
        self.assertEqual(self.installed.read_bytes(), SCRIPT.read_bytes())
        self.assertEqual(w.SHARE.stat().st_mode & 0o777, 0o700)
        self.assertEqual(before, ((w.BASE / 'config.json').read_bytes(), (w.BASE / 'projects.json').read_bytes()))
        self.tick()
        s = self.status()
        self.assertTrue(s['ios_enabled'])
        self.assertEqual(s['projects']['scape'], self.summary)
        self.assertEqual(s['access']['scopes'], list(w.ACCESS))
        self.assertNotIn('private-destination', json.dumps(s))
        self.assertNotIn(str(self.root), json.dumps(s))
        self.approve()
        self.tick()
        self.assertIsNone(self.status()['access'])
        self.assertEqual(self.status()['projects']['scape'], self.summary)

    def test_access_scopes_version_host_and_legacy_conflict(self):
        self.approve('diagnostics')
        self.tick()
        action = self.action('electron')
        for suffix in ('files', 'get:ok.txt'):
            with self.assertRaises(ValueError):
                w.transaction(self.db, self.action(suffix))
        job = {'id': '0' * 32, 'action': action}
        with patch.object(w, 'diagnose') as probe:
            self.assertEqual(w.perform({'host': 'other'}, job)['state'], 'failed')
            self.approve('diagnostics')
            self.assertEqual(w.perform(self.config, job)['state'], 'failed')
            probe.assert_not_called()
        w.transaction(self.db, action)
        self.tick()
        self.assertEqual(self.status()['job']['state'], 'cancelled')
        w.transaction(self.db, self.action('ios'))
        self.assertEqual(w.transaction(self.db, 'poll', {'targets': []}), {})
        self.assertEqual(self.status()['job']['state'], 'cancelled')
        self.assertIsNone(self.status()['access'])
        self.assertIsNone(self.status()['ios_enabled'])
        self.assertEqual(w.transaction(self.db, 'build')['job']['state'], 'queued')
        self.assertEqual(w.transaction(self.db, 'poll')['action'], 'build')

    def test_revoke_after_lost_connection_drops_pending_diagnostic(self):
        self.approve('diagnostics')
        self.tick()
        w.transaction(self.db, self.action('electron'))

        def fail_result(host, report):
            if 'id' in report:
                raise TimeoutError()
            return w.transaction(self.db, 'poll', report)

        with patch.object(w, 'exchange', fail_result), patch.object(w, 'diagnose', return_value='private-cwd'), \
                self.assertRaises(TimeoutError):
            w.tick()
        self.approve()
        self.assertNotIn('private-cwd', (w.BASE / 'result.json').read_text())
        self.tick()
        self.assertEqual(self.status()['job']['state'], 'failed')
        self.assertNotIn('private-cwd', json.dumps(self.status()))

    def test_revoke_while_busy_before_sending_or_uploading(self):
        for suffix in ('ios', 'get:demo'):
            self.approve('diagnostics', 'files')
            (w.SHARE / 'demo').write_bytes(b'private')
            self.tick()
            w.transaction(self.db, self.action(suffix))

            def disable(*args):
                self.approve()
                return 'private'

            with patch.object(w, 'diagnose', disable), patch.object(w, 'read_share', disable), \
                    patch.object(w.subprocess, 'run') as transfer:
                self.tick()
                transfer.assert_not_called()
            self.assertFalse(self.grant.exists())
            self.assertEqual(self.status()['job']['state'], 'failed')
            self.assertNotIn('private', json.dumps(self.status()))

    def test_upgrade_with_legacy_host_keeps_old_wire_format(self):
        import argparse
        config = w.BASE / 'config.json'
        config.write_text(json.dumps({'host': 'linux', 'ios_enabled': False}))
        with patch.object(w.sys, 'platform', 'darwin'), patch.object(w, 'unload'), \
                patch.object(w.subprocess, 'run'), patch('builtins.print'), \
                patch.object(w.subprocess, 'check_output', return_value=b'{"targets":[],"job":null}'):
            w.setup(argparse.Namespace(host='linux'))
        with patch.object(w, 'exchange', return_value={}) as poll:
            w.tick()
        poll.assert_called_once_with('linux', {'targets': [], 'projects': {'scape': self.summary}})

    def test_changed_project_approval_hides_error_sharing(self):
        self.approve('diagnostics', 'scape-errors')
        (w.BASE / 'projects.json').write_text('{}')
        self.tick()
        self.assertEqual(self.status()['access']['scopes'], ['diagnostics'])

    def test_automatic_cleanup_of_abandoned_download(self):
        staging = w.download_path('d' * 32)
        staging.mkdir()
        (staging / 'data').write_text('abandoned')
        with patch.object(w, 'now', return_value=w.now() + 601):
            self.tick()
        self.assertFalse(staging.exists())

    def test_diagnostics_wait_for_the_right_job(self):
        self.approve('diagnostics')
        self.tick()
        with patch.object(w, 'diagnose', return_value='{"processes":[]}') as probe, \
                patch.object(w.time, 'sleep', side_effect=lambda delay: self.tick()):
            self.assertEqual(w.request_access(self.db, 'electron'), {'processes': []})
            probe.assert_called_once_with('electron', self.config)
        completed = self.status()['job']
        w.transaction(self.db, 'build')
        self.assertEqual(w.wait_for_job(self.db, completed['id'], 0), completed)
        with self.assertRaises(ValueError):
            w.wait_for_job(self.db, self.status()['job']['id'], 0)
        self.assertEqual(self.status()['job']['state'], 'queued')

    def test_legacy_or_offline_mac_does_not_get_read_requests(self):
        w.transaction(self.db, 'poll')
        with self.assertRaises(ValueError):
            w.request_access(self.db, 'ios')
        self.approve('diagnostics')
        self.tick()
        with patch.object(w, 'now', return_value=w.now() + 121), self.assertRaises(ValueError):
            w.request_access(self.db, 'ios')
        self.assertIsNone(self.status()['job'])
        w.transaction(self.db, self.action('ios'))
        with patch.object(w, 'now', return_value=w.now() + 95):
            self.tick()
            self.assertEqual(self.status()['job']['state'], 'expired')

    def test_no_paths_commands_invalid_unicode_or_unknown_policy(self):
        self.approve('files')
        for suffix in ('get', 'get:', 'get:..', 'get:.hidden', 'get:folder/file', 'get:/etc/passwd',
                       'get:../outside', 'get:bad\\name', 'get:x\x00', 'get:\udc80', 'get:ab\ncd',
                       'get:x:y', 'get:' + 'é' * 128, 'files:x', 'ios:-v', 'electron:$x', 'exec', 'shell'):
            with self.subTest(suffix=suffix), self.assertRaises(ValueError):
                w.validate({'id': '0' * 32, 'action': self.action(suffix)})
        for scopes in (['shell'], ['files'] * 2, [], 'diagnostics'):
            with self.assertRaises(ValueError):
                w.transaction(self.db, 'poll', {'targets': [], 'access': {'version': 'a' * 32, 'scopes': scopes}})

    def test_no_device_or_link_reads_and_directory_pinned(self):
        self.approve('files')
        grant = json.loads(self.grant.read_text())
        secret = self.root / 'private'
        secret.write_bytes(b'private')
        (w.SHARE / 'safe').write_bytes(b'test')
        (w.SHARE / 'link').symlink_to(secret)
        (w.SHARE / 'folder').mkdir()
        os.link(secret, w.SHARE / 'hard')
        os.mkfifo(w.SHARE / 'fifo')
        with (w.SHARE / 'big').open('wb') as f:
            f.truncate(w.FILE_LIMIT + 1)
        with w.share_directory(grant['share']) as fd:
            self.assertEqual(json.loads(w.list_share(fd))['files'], [{'name': 'safe', 'bytes': 4}])
            for name in ('link', 'hard', 'fifo', 'folder', 'big'):
                with self.subTest(name=name), self.assertRaises((ValueError, OSError)):
                    w.read_share(fd, name)
        w.SHARE.rename(self.root / 'original')
        w.SHARE.mkdir(mode=0o700)
        with self.assertRaises(ValueError), w.share_directory(grant['share']):
            pass
        w.SHARE.rmdir()
        w.SHARE.symlink_to(self.root / 'original')
        with self.assertRaises(OSError), w.share_directory():
            pass

    def test_sanitized_scape_failure_only_for_current_approved_project(self):
        job = dict(id='0' * 32, action='project:scape:build:' + self.summary['version'] + ':' + 'e' * 40)
        with patch.object(w, 'run_project', side_effect=subprocess.CalledProcessError(1, ['bash'])), \
             patch.object(w, 'scape_errors', return_value='Xcode error at Source.swift:10:2') as summary:
            self.assertNotIn('Source.swift', w.perform(self.config, job)['result'])
            self.approve('scape-errors')
            self.assertIn('Source.swift', w.perform(self.config, job)['result'])
            job['action'] = job['action'].replace('d' * 32, 'e' * 32)
            self.assertNotIn('Source.swift', w.perform(self.config, job)['result'])
            summary.assert_called_once()

    def test_transfer_requires_matching_live_job_and_exact_size(self):
        self.approve('files')
        self.tick()
        job = w.transaction(self.db, self.action('get:file'))['job']
        header = (job['id'] + ' ').encode()
        messages = [b'X\n', header + b'3\nx', header + b'0\nx', header + b'16777217\n', b'0' * 32 + b' 0\n']
        with self.assertRaises(ValueError):
            w.receive_file(self.db, io.BytesIO(header + b'3\nabc'))
        w.transaction(self.db, 'poll', {'targets': [], 'access': self.status()['access']})
        for message in messages:
            with self.assertRaises(ValueError):
                w.receive_file(self.db, io.BytesIO(message))
        w.download_path(job['id']).mkdir()
        w.receive_file(self.db, io.BytesIO(header + b'3\nabc'))
        with self.assertRaises(ValueError):
            w.receive_file(self.db, io.BytesIO(header + b'3\nxyz'))
        self.assertEqual((w.download_path(job['id']) / 'data').read_bytes(), b'abc')
        self.assertNotIn('abc', self.status()['job']['result'])

    def test_cli_round_trip_via_two_homes_and_a_fake_ssh_transport(self):
        # Real CLI, worker and subprocess boundaries; only the network hop is replaced.
        mac, linux = self.root / 'mac-home', self.root / 'linux-home'
        mac.mkdir()
        linux.mkdir()
        base = mac / 'Library/Application Support/Ply/iOS-worker'
        base.mkdir(parents=True)
        (base / 'config.json').write_text(json.dumps(self.config))
        (base / 'worker.py').write_bytes(SCRIPT.read_bytes())
        plist = mac / 'Library/LaunchAgents' / (w.LABEL + '.plist')
        plist.parent.mkdir()
        plist.touch()
        ssh = mac / 'ssh'
        ssh.write_text('''#!/bin/bash
set -eu
case "${!#}" in
  '~/.local/bin/ply-mac poll') op=poll ;;
  '~/.local/bin/ply-mac receive') op=receive ;;
  '~/.local/bin/ply-mac status') op=status ;;
  *) exit 88 ;;
esac
exec env HOME="$HOST_HOME" "$PYTHON" "$CLI" "$op"
''')
        ssh.chmod(0o700)
        env = dict(os.environ, HOME=str(mac), HOST_HOME=str(linux), CLI=str(SCRIPT),
                   PYTHON=sys.executable, PATH=str(mac) + ':' + os.environ['PATH'])
        # Simulate the Darwin platform check for the approval; don't replace any worker IO.
        enable = 'import sys,runpy; sys.platform="darwin";runpy.run_path(sys.argv.pop(1),run_name="__main__")'
        subprocess.run([sys.executable, '-c', enable, SCRIPT, 'enable', 'files'], input=b'yes\n',
                       env=env, stdout=subprocess.PIPE, check=True, timeout=10)
        cmd = [sys.executable, SCRIPT]
        here = dict(env, HOME=str(linux))

        def tick():
            subprocess.run([sys.executable, base / 'worker.py', 'tick'], env=env, check=True, timeout=10)

        def run(*args):
            with subprocess.Popen([*cmd, *args], env=here, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as client:
                try:
                    for _ in range(50):
                        status = json.loads(subprocess.check_output([*cmd, 'status'], env=here, timeout=10))
                        if (status['job'] or {}).get('state') == 'queued':
                            break
                        if client.poll() is not None:
                            self.fail(client.communicate())
                    else:
                        self.fail('request never queued')
                    tick()
                    stdout, stderr = client.communicate(timeout=10)
                    self.assertEqual(client.returncode, 0, stderr)
                    return json.loads(stdout)
                finally:
                    if client.poll() is None:
                        client.kill()

        tick()
        name = 'report $(ignored) 你好.bin'
        payload = b'\x00secret-file-payload\xff' * 32768
        (mac / 'Ply Share' / name).write_bytes(payload)
        self.assertEqual(run('files')['files'], [{'name': name, 'bytes': len(payload)}])
        output = linux / 'copy'
        self.assertEqual(run('get', name, output)['bytes'], len(payload))
        self.assertEqual(output.read_bytes(), payload)
        self.assertEqual(output.stat().st_mode & 0o777, 0o600)
        self.assertNotIn(payload[:20], (linux / '.local/state/ply-mac/ios.db').read_bytes())
        self.assertFalse(list((linux / '.local/state/ply-mac').glob('download-*')))
        with self.assertRaises(subprocess.CalledProcessError):
            subprocess.run([*cmd, 'get', name, output], env=here, check=True, stderr=subprocess.PIPE, timeout=5)
        self.assertEqual(output.read_bytes(), payload)
