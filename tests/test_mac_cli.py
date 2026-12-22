"""Exercise the Linux CLI over real pipes and a temporary socket, with a fake Mac."""
import base64
import json
import os
from pathlib import Path
import select
import shlex
import socket
import subprocess
import sys
import tempfile
import time
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / 'deploy/mac'


@unittest.skipUnless(sys.platform == 'linux', 'Linux relay')
class MacCLI(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.env = dict(os.environ, HOME=home.name)
        self.socket = Path(home.name) / '.local/state/ply-mac/bash.sock'

    def start(self, *args):
        proc = subprocess.Popen([sys.executable, SCRIPT, *args], env=self.env,
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

        def cleanup():
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=5)
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                stream.close()

        self.addCleanup(cleanup)
        return proc

    def result(self, proc, code):
        out, err = proc.communicate(timeout=8)
        self.assertEqual(proc.returncode, code, (out[:500], err[:500]))
        self.assertNotIn(b'Traceback', err)
        return out, err

    def receive(self):
        self.assertTrue(select.select([self.relay.stdout], [], [], 5)[0], 'relay did not respond')
        line = self.relay.stdout.readline()
        self.assertTrue(line, 'relay exited early')
        self.assertLessEqual(len(line), 128 * 1024)
        return json.loads(line)

    def send(self, **message):
        self.relay.stdin.write(json.dumps(message).encode() + b'\n')
        self.relay.stdin.flush()

    def connect(self):
        self.relay = self.start('--serve')
        self.assertEqual(self.receive(), {'op': 'hello', 'v': 1})
        self.send(ready=1, name='Office Mac – 2')
        deadline = time.monotonic() + 5
        while not self.socket.is_socket():
            self.assertLess(time.monotonic(), deadline, 'missing local socket')
            time.sleep(.01)

    def status(self):
        check = self.start('--status')
        self.assertEqual(self.receive(), {'op': 'ping'})
        self.assertIsNone(check.poll())
        self.send(pong=1)
        self.assertEqual(self.result(check, 0), ('Connected to Office Mac – 2\n'.encode(), b''))

    def test_private_single_relay_and_live_status(self):
        self.assertEqual(SCRIPT.read_text().splitlines()[1], '# Ply Mac Bash v1')
        for args in (('--status',), ('whoami',)):
            self.assertIn(b'not connected', self.result(self.start(*args), 255)[1])
        self.assertFalse(self.socket.parent.exists())
        self.connect()
        for path in (self.socket.parent, self.socket):
            self.assertEqual(path.stat().st_mode & 0o077, 0)
        self.status()
        self.assertIn(b'already connected', self.result(self.start('--serve'), 255)[1])
        self.status()
        self.result(self.relay, 255)  # close the fake SSH connection
        self.assertFalse(self.socket.exists())
        self.assertIn(b'not connected', self.result(self.start('--status'), 255)[1])

    def test_streams_binary_data_before_exit_and_preserves_argv(self):
        self.connect()
        args = ['zsh', '-lc', 'printf "%s" "$HOME"; echo \'x y\'', '', '--status']
        proc = self.start('--timeout', '3600', *args)
        run = self.receive()
        job = run['id']
        self.assertRegex(job, '^[a-f0-9]{32}$')
        self.assertEqual(run, dict(op='run', id=job, command=shlex.join(args), timeout=3600))
        self.send(id=job, stdout=base64.b64encode(b'\x00\xff\n').decode())
        self.assertTrue(select.select([proc.stdout], [], [], 5)[0])
        self.assertEqual(proc.stdout.read(3), b'\x00\xff\n')
        chunk = bytes(range(256)) * 300  # larger than asyncio's default line limit
        self.send(id=job, stderr=base64.b64encode(chunk).decode())
        self.send(id=job, stdout='dHdv')
        self.send(id=job, exit=42)
        self.assertEqual(self.result(proc, 42), (b'two', chunk))

    def test_raw_bash_and_live_status_while_busy_no_queue(self):
        self.connect()
        raw = 'cd "$HOME" && echo \'abc\'\nls | grep def'
        proc = self.start(raw)
        run = self.receive()
        self.assertEqual(run, dict(op='run', id=run['id'], command=raw, timeout=300))
        self.assertIn(b'busy', self.result(self.start('another command'), 255)[1])
        self.status()
        self.send(id=run['id'], exit=124)
        self.result(proc, 124)
        self.status()

    def test_killing_client_cancels_once_and_waits_for_terminal_exit(self):
        self.connect()
        proc = self.start('sleep 30')
        job = self.receive()['id']
        proc.kill()
        proc.wait(timeout=5)
        self.assertEqual(self.receive(), {'op': 'cancel', 'id': job})
        self.assertIn(b'busy', self.result(self.start('another command'), 255)[1])
        self.send(id=job, stdout='bGF0ZQ==')
        self.send(id=job, exit=130)
        proc = self.start('--timeout', '1', '--', '--literal')
        run = self.receive()
        self.assertNotEqual(run['id'], job)
        self.assertEqual(run['command'], '--literal')
        self.assertEqual(run['timeout'], 1)
        self.send(id=run['id'], exit=0)
        self.assertEqual(self.result(proc, 0), (b'', b''))

    def test_no_replay_after_abrupt_relay_loss(self):
        self.connect()
        proc = self.start('do not repeat')
        self.assertEqual(self.receive()['op'], 'run')
        self.relay.kill()
        self.relay.wait(timeout=5)
        self.result(proc, 255)
        self.assertIn(b'not connected', self.result(self.start('offline'), 255)[1])
        self.connect()  # replace stale socket
        self.status()

    def test_stalled_local_reader_is_cancelled(self):
        self.connect()
        with socket.socket(socket.AF_UNIX) as sock:
            sock.connect(str(self.socket))
            sock.sendall(b'{"op":"run","command":"lots of output","timeout":60}\n')
            job = self.receive()['id']
            for _ in range(16):
                self.send(id=job, stdout='a' * 100000)
            self.assertEqual(self.receive(), {'op': 'cancel', 'id': job})
            self.send(id=job, exit=137)
            self.status()

    def test_stale_session_releases_lock_after_missed_pong(self):
        self.connect()
        proc = self.start('--status')
        self.assertEqual(self.receive(), {'op': 'ping'})
        self.result(proc, 255)
        self.result(self.relay, 255)
        self.assertFalse(self.socket.exists())
        self.connect()
        self.status()

    def test_invalid_cli_usage_and_command_size(self):
        for args in ((), ('',), ('--timeout', '0', 'x'), ('--timeout', '3601', 'x'),
                     ('--status', 'x'), ('--timeout', '2', '--status'), ('é' * 16385,), ('\x01' * 32768,)):
            with self.subTest(args=args[0][:16] if args else ''):
                self.result(self.start(*args), 2)
        self.connect()
        command = 'é' * 16384
        proc = self.start(command)
        run = self.receive()
        self.assertEqual(run['command'], command)
        self.send(id=run['id'], exit=0)
        self.result(proc, 0)

    def test_invalid_local_requests_never_reach_mac(self):
        self.connect()
        for request in [b'[]', b'not-json', b'X' * (128 * 1024),
                        b'{"op":"run","command":"x","timeout":true}',
                        b'{"op":"run","command":"x","timeout":3601}',
                        b'{"op":"run","command":"\\u0000","timeout":1}',
                        b'{"op":"cancel"}']:
            with socket.socket(socket.AF_UNIX) as sock:
                sock.settimeout(3)
                sock.connect(str(self.socket))
                sock.sendall(request + b'\n')
                self.assertEqual(sock.recv(100), b'')
        self.status()

    def test_reject_unsafe_state_or_bad_handshake(self):
        self.socket.parent.mkdir(parents=True)
        self.socket.parent.chmod(0o755)
        self.assertIn(b'private directory', self.result(self.start('--serve'), 255)[1])
        self.socket.parent.chmod(0o700)
        self.relay = self.start('--serve')
        self.receive()
        self.send(ready=1, name='not\nprintable')
        self.result(self.relay, 255)
        self.assertFalse(self.socket.exists())

    def test_mismatched_response_fails_closed(self):
        self.connect()
        proc = self.start('whoami')
        self.receive()
        self.send(id='unrelated', stdout='bGF0ZQ==')
        self.assertEqual(self.result(proc, 255)[0], b'')
        self.result(self.relay, 255)
        self.assertFalse(self.socket.exists())


if __name__ == '__main__':
    unittest.main()
