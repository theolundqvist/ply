import importlib.util
import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('worker', Path(__file__).parents[1] / 'deploy/ply-mac.py')
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class MacDiagnostics(unittest.TestCase):
    def setUp(self):
        self.outputs = {}
        self.calls = []
        for obj, name, value in [(worker.sys, 'platform', 'darwin'), (worker.os, 'getuid', lambda: 501),
                                 (worker.shutil, 'which', lambda tool: '/private/bin/git' if tool == 'git' else None),
                                 (worker.subprocess, 'run', self.probe)]:
            mock = patch.object(obj, name, value)
            mock.start()
            self.addCleanup(mock.stop)

    def probe(self, args, *, stdin, stdout, stderr, check, timeout):
        self.calls.append(args)
        self.assertEqual((stdin, stderr), (subprocess.DEVNULL, subprocess.DEVNULL))
        self.assertTrue(check and 0 < timeout <= 10)
        self.assertTrue(Path(args[0]).is_absolute())
        data = self.outputs[args[1] if args[0] == '/usr/bin/xcrun' else args[0]]
        if isinstance(data, Exception):
            raise data
        stdout.write(data.encode())

    def report(self, kind, **config):
        text = worker.diagnose(kind, config)
        self.assertLessEqual(len(text.encode()), 4096)
        return json.loads(text)

    def test_only_supported_mac_probes(self):
        with self.assertRaises(ValueError):
            worker.diagnose('electron --args', {})
        with patch.object(worker.sys, 'platform', 'linux'), self.assertRaises(ValueError):
            worker.diagnose('ios', {})
        self.assertEqual(self.calls, [])

    def test_electron_only_main_and_same_user_launcher_chain(self):
        self.outputs['/bin/ps'] = '''
          0    1    0  17-11:23:59 launchd
        501  101    1     11:23:59 Terminal
        501  102  101     11:23:58 zsh
        501  103  102        02:15 node
        501  104  103        02:13 Electron
        501  105  104        02:12 Electron Helper
        502  106    1        02:10 Electron
        501  107    1        02:00 NotElectron
        501  108    1        01:10 Another App
'''
        self.outputs['/usr/sbin/lsof'] = f'p104\0cElectron\0u501\0\nfcwd\0n{Path.home()}/dev/My App\0\n'
        self.assertEqual(self.report('electron'), dict(truncated=False, processes=[
            dict(pid=104, uptime='02:13', cwd='~/dev/My App', launchers=[
                dict(pid=103, name='node'), dict(pid=102, name='zsh'), dict(pid=101, name='Terminal')])]))
        self.assertEqual(self.calls[0], ('/bin/ps', '-x', '-U', '501', '-o', 'uid=,pid=,ppid=,etime=,ucomm='))
        self.assertEqual(self.calls[1], ('/usr/sbin/lsof', '-nP', '-a', '-u', '501', '-p', '104', '-d', 'cwd', '-F0pcun'))

    def test_cwd_requires_same_owner_and_executable_and_no_controls(self):
        self.outputs['/bin/ps'] = ''.join(f'501 {i} 1 04:32 Electron\n' for i in (2, 3, 4))
        self.outputs['/usr/sbin/lsof'] = ('p2\0cElectron\0u502\0\nfcwd\0n/private\0\n'
                                         'p3\0cOther\0u501\0\nfcwd\0n/private\0\n'
                                         'p4\0cElectron\0u501\0\nfcwd\0n/path\nn/private\0\n')
        self.assertEqual([p['cwd'] for p in self.report('electron')['processes']], [None, None, None])

    def test_multibyte_paths_trim_whole_records_and_bound_cycles(self):
        self.outputs['/bin/ps'] = '501 2 2 02:12 node\n' + ''.join(
            f'501 {i} 2 01:12 Electron\n' for i in range(3, 33))
        self.outputs['/usr/sbin/lsof'] = ''.join(
            f'p{i}\0cElectron\0u501\0\nfcwd\0n/' + '水' * 310 + '\0\n' for i in range(3, 33))
        result = self.report('electron')
        self.assertTrue(result['truncated'])
        self.assertTrue(result['processes'])
        for row in result['processes']:
            self.assertEqual(row['launchers'], [dict(pid=2, name='node')])
            self.assertEqual(row['cwd'], '/' + '水' * 310)
        self.assertEqual(len(self.calls), 2)

    def test_unavailable_process_probe_is_not_no_processes(self):
        for output in (subprocess.TimeoutExpired('private', 8), 'x' * 1048577):
            self.outputs['/bin/ps'] = output
            self.assertIsNone(self.report('electron')['processes'])
        self.outputs['/bin/ps'] = '501 202 1 03:11 Electron Helper\n'
        self.assertEqual(self.report('electron')['processes'], [])
        self.assertTrue(all(call[0] == '/bin/ps' for call in self.calls))

    def test_ios_summary_has_no_identifiers_or_raw_output(self):
        self.outputs = {'/usr/bin/xcodebuild': 'Xcode 16.4\nBuild version PRIVATE\n',
                        '--find': '/private/bin/devicectl\n', 'xcdevice': json.dumps([
                            dict(identifier='OWNER', platform='com.apple.platform.iphoneos', available=False),
                            dict(identifier='guest', platform='com.apple.platform.iphoneos', available=True),
                            dict(identifier='owner', platform='com.apple.platform.iphonesimulator', available=True),
                            dict(identifier='SIM-ID', name='PRIVATE', platform='com.apple.platform.iphonesimulator',
                                 available=True)])}
        self.assertEqual(self.report('ios', device='owner', simulator='sim-id', team='SECRET'),
                         dict(xcode_version='16.4', git=True, xcodegen=False, devicectl=True,
                              owner_configured=True, owner_available=False,
                              simulator_configured=True, simulator_available=True))
        self.assertEqual(self.calls, [('/usr/bin/xcodebuild', '-version'), ('/usr/bin/xcrun', '--find', 'devicectl'),
                                      ('/usr/bin/xcrun', 'xcdevice', 'list', '--timeout', '5')])

    def test_ios_failure_does_not_relay_errors_or_guess_availability(self):
        self.outputs = {'/usr/bin/xcodebuild': 'Xcode PRIVATE', '--find': OSError('private'),
                        'xcdevice': 'not JSON: PRIVATE'}
        self.assertEqual(self.report('ios', device='owner'),
                         dict(xcode_version=None, git=True, xcodegen=False, devicectl=False,
                              owner_configured=True, owner_available=None,
                              simulator_configured=False, simulator_available=None))
