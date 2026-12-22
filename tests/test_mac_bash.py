"""Exercise the Mac session with in-process fixtures, never a real SSH target."""
import os
from pathlib import Path
import runpy
import select
import subprocess as sp
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
CLIENT = ROOT / 'deploy/mac'
SESSION = ROOT / 'ui/src/cloud_bash/session.py'
# Replace only the encrypted channel. The worker, lifetime pipe, Bash child,
# protocol and (on Linux) Unix socket relay and client are production code.
WORKER = '''
import runpy, sys
session = runpy.run_path(sys.argv[1])
session['main'].__globals__['ssh_command'] = lambda grant,pin: sys.argv[2:]
session['main']({'server': {'hostKey': 'fixture'}})
'''


class MacBash(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.env = dict(os.environ, HOME=tmp.name, PLY_AGENT='test-host', BASH_ENV=str(self.home/'bad'))
        (self.home/'bad').write_text('touch unsafe-startup')

    def launch(self, *cmd):
        p = sp.Popen([sys.executable, '-I', '-u', *cmd], stdin=sp.PIPE, stdout=sp.PIPE,
                     stderr=sp.PIPE, cwd=self.home, env=self.env, bufsize=0)

        def cleanup():
            p.stdin.close()
            try:
                p.wait(timeout=3)
            except sp.TimeoutExpired:
                p.kill()
                p.wait()
                self.fail('worker hung after the window closed')
            finally:
                p.stdout.close()
                p.stderr.close()

        self.addCleanup(cleanup)
        return p

    def read(self, task):
        self.assertTrue(select.select([task.stdout], [], [], 8)[0], 'status did not arrive')
        return task.stdout.readline()

    def test_pinned_ssh_has_no_forwarding_or_controlmaster(self):
        argv = runpy.run_path(SESSION)['ssh_command'](
            dict(alias='fixture', server=dict(host='approved.invalid', user='owner', port=2345)), '/tmp/test pin')
        # -G only prints the local configuration. Do not load the user's SSH config.
        opts = sp.check_output([argv[0], '-G', '-F', '/dev/null', *argv[1:]], text=True, env=self.env)
        resolved = dict(line.split(' ', 1) for line in opts.splitlines() if ' ' in line)
        for field, value in {'hostname': 'approved.invalid', 'port': '2345', 'user': 'owner',
                             'hostkeyalias': 'ply-approved', 'hostkeyalgorithms': 'ssh-ed25519',
                             'userknownhostsfile': '/tmp/test pin', 'globalknownhostsfile': '/dev/null'}.items():
            self.assertEqual(resolved[field], value)
        self.assertNotIn('controlpath', resolved)
        self.assertIn(resolved['stricthostkeychecking'], ('yes', 'true'))
        self.assertIn(resolved['clearallforwardings'], ('yes', 'true'))
        self.assertIn('# Ply Mac Bash v1', argv[-1])
        self.assertTrue(argv[-1].endswith(' --serve'))

    def test_native_bash_uses_fresh_home_and_preserves_binary_output(self):
        command = r'''printf '%s\0' "$PWD"; printf 'stderr!' >&2; test -z "${PLY_AGENT:-}"; false | true'''
        provider = '''
import base64, json,sys
from pathlib import Path
print(json.dumps({'op':'hello','v':1}),flush=True)
assert json.loads(input())['ready']==1
print(json.dumps({'op':'run','id':'a'*32,'command':sys.argv[1],'timeout':5}),flush=True)
result={'stdout':b'','stderr':b''}
while True:
    data=json.loads(input());assert data.pop('id')=='a'*32
    if 'exit' in data:
        Path('exit').write_text(str(data['exit']))
        break
    for k,v in data.items():result[k]+=base64.b64decode(v)
for k,v in result.items():Path(k).write_bytes(v)
'''
        proc = self.launch('-c', WORKER, SESSION, sys.executable, '-I', '-c', provider, command)
        self.assertEqual(self.read(proc), b'online\n')
        self.assertEqual(self.read(proc), b'running\n')
        self.assertEqual(self.read(proc), b'online\n')
        self.assertEqual(self.read(proc), b'offline\n')
        self.assertEqual((self.home/'stdout').read_bytes(), os.fsencode(self.home.resolve())+b'\0')
        self.assertEqual((self.home/'stderr').read_bytes(), b'stderr!')
        self.assertEqual((self.home/'exit').read_text(), '1')
        self.assertFalse((self.home/'unsafe-startup').exists())

    def test_revoke_unblocks_a_backpressured_channel(self):
        provider = '''
import json,time
print(json.dumps({'op':'hello','v':1}),flush=True)
input()
print(json.dumps({'op':'run','id':'b'*32,'command':'echo $$ > pid; exec yes', 'timeout':60}),flush=True)
time.sleep(10)
'''
        proc = self.launch('-c', WORKER, SESSION, sys.executable, '-I', '-c', provider)
        self.assertEqual(self.read(proc), b'online\n')
        self.assertEqual(self.read(proc), b'running\n')
        self.wait_for(self.home/'pid')
        time.sleep(.15)
        proc.stdin.close()
        self.assertEqual(proc.wait(timeout=3), 0)
        with self.assertRaises(ProcessLookupError):
            os.kill(int((self.home/'pid').read_text()), 0)

    def wait_for(self, path):
        deadline = time.monotonic() + 5
        while not path.exists():
            self.assertLess(time.monotonic(), deadline, str(path))
            time.sleep(.01)

    @unittest.skipUnless(sys.platform == 'linux', 'real Linux IPC')
    def test_end_to_end_timeout_cancel_and_revoke(self):
        sock = self.home/'.local/state/ply-mac/bash.sock'
        def cli(*args, expected=0):
            result = sp.run([sys.executable, CLIENT, *args], env=self.env, timeout=8, capture_output=True)
            self.assertEqual(result.returncode, expected, result.stderr)
            return result
        cli('--status', expected=255)
        # Exercise the exact server command without setting up a real SSH server.
        argv = runpy.run_path(SESSION)['ssh_command'](
            dict(alias='fixture', server=dict(host='approved.invalid', user='owner', port=2345)), '/tmp/test pin')
        installed = self.home / '.local/bin/mac'
        installed.parent.mkdir(parents=True)
        installed.write_text('touch do-not-run\n')
        rejected = self.launch('-c', WORKER, SESSION, '/bin/sh', '-c', argv[-1])
        self.assertEqual(self.read(rejected), b'missing\n')
        self.assertFalse((self.home / 'do-not-run').exists())
        installed.write_bytes(CLIENT.read_bytes())
        proc = self.launch('-c', WORKER, SESSION, '/bin/sh', '-c', argv[-1])
        self.wait_for(sock)
        self.assertIn(b'Connected', cli('--status').stdout)
        result = cli('printf "hello"; printf "world" >&2; exit 17', expected=17)
        self.assertEqual((result.stdout, result.stderr), (b'hello', b'world'))
        self.assertEqual(cli('printf', '%s', 'one $(false) two').stdout, b'one $(false) two')
        self.assertEqual(len(cli('head -c 1000000 /dev/zero').stdout), 1000000)
        cli('--timeout', '1', 'sleep 15', expected=124)
        job = self.launch(CLIENT, 'echo $$ > active; exec sleep 15')
        self.wait_for(self.home/'active')
        cli('--status')
        cli('touch should-not-queue', expected=255)
        job.kill()
        job.wait()
        pid = int((self.home/'active').read_text())
        deadline = time.monotonic() + 3
        while Path(f'/proc/{pid}').exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.02)
        job = self.launch(CLIENT, 'echo $$ > another; exec sleep 15')
        self.wait_for(self.home/'another')
        proc.stdin.close()
        self.assertEqual(proc.wait(timeout=3), 0)
        self.assertEqual(job.wait(timeout=3), 255)
        self.assertFalse(self.home.joinpath('should-not-queue').exists())
        self.assertFalse(sock.exists())
        cli('--status', expected=255)


if __name__ == '__main__':
    unittest.main()
