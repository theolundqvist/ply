"""Mac-only child of the consenting Ply window; never installed as a service.

The parent owns stdin. Closing it revokes this session, even on a desktop crash.
SSH is a separate outbound, pinned channel, not the desktop ControlMaster.
"""
import base64
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess as sp
import sys
import tempfile
import time

MAX_LINE = 128 * 1024


def ssh_command(grant, known_hosts):
    server = grant['server']
    # Use the approved account, endpoint and public key on the *actual* connection.
    # An edited SSH alias or a different valid key in known_hosts is not enough.
    return ['/usr/bin/ssh', '-T', '-S', 'none', '-oBatchMode=yes', '-oControlMaster=no',
            '-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no', '-oCheckHostIP=no',
            '-oVerifyHostKeyDNS=no', '-oKnownHostsCommand=none', '-oHostKeyAlias=ply-approved',
            '-oHostKeyAlgorithms=ssh-ed25519', '-oGlobalKnownHostsFile=/dev/null',
            f'-oUserKnownHostsFile="{known_hosts}"', '-oClearAllForwardings=yes',
            '-oForwardAgent=no', '-oForwardX11=no', '-oPermitLocalCommand=no',
            '-oConnectTimeout=6', '-oServerAliveInterval=5', '-oServerAliveCountMax=2',
            '-oHostname=' + server['host'], '-l', server['user'], '-p', str(server['port']),
            grant['alias'],
            # Never invoke a different user's pre-existing command called mac.
            'client="$HOME/.local/bin/mac"; test -f "$client" && test ! -L "$client" && '
            'test "$(sed -n 2p "$client")" = "# Ply Mac Bash v1" || exit 127; '
            'exec python3 -I -u "$client" --serve']


def encode(**fields):
    return json.dumps(fields, separators=(',', ':')).encode() + b'\n'


def kill_group(child):
    # Keep the group leader unreaped until after signalling, avoiding PID reuse.
    if child is not None and child.returncode is None:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()


def launch(request):
    command, seconds = request.get('command'), request.get('timeout')
    if (not isinstance(command, str) or not command or '\0' in command or
            len(command.encode()) > 32768 or type(seconds) is not int or not 1 <= seconds <= 3600):
        raise ValueError('invalid Bash request')
    # No forwarded agent, shell startup hooks, provider configuration or desktop
    # environment. This is full access as the login user, NOT a sandbox.
    home = Path.home()
    env = {key: os.environ[key] for key in ('HOME', 'USER', 'LOGNAME', 'TMPDIR', 'LANG') if key in os.environ}
    env['PATH'] = ':'.join([str(home / path) for path in ('.local/bin', '.cargo/bin', '.bun/bin')] +
                           ['/opt/homebrew/bin', '/usr/local/bin', '/usr/bin', '/bin', '/usr/sbin', '/sbin'])
    return sp.Popen(['/bin/bash', '--noprofile', '--norc', '-eo', 'pipefail', '-c', command],
                    cwd=home, env=env, start_new_session=True, stdin=sp.DEVNULL,
                    stdout=sp.PIPE, stderr=sp.PIPE, bufsize=0)


def serve(ssh, owner, report):
    """One foreground process group. All pipes stay interruptible on revoke."""
    os.set_blocking(ssh.stdin.fileno(), False)
    incoming, outgoing = bytearray(), bytearray()
    running = None
    job, pipes = None, {}
    connected = False
    deadline = time.monotonic() + 20
    try:
        while True:
            # Backpressure stops reading Bash, not listening for close/cancel.
            streams = list(pipes) if len(outgoing) < MAX_LINE else []
            ready, writable, _ = select.select([owner, ssh.stdout, *streams],
                                               [ssh.stdin] if outgoing else [], [],
                                               0.1 if running else (None if connected else 1))
            if owner in ready:
                return
            if writable:
                del outgoing[:os.write(ssh.stdin.fileno(), outgoing)]
            if ssh.stdout in ready:
                data = os.read(ssh.stdout.fileno(), 16384)
                if not data:
                    return
                incoming.extend(data)
                while b'\n' in incoming:
                    line, _, incoming = incoming.partition(b'\n')
                    if len(line) >= MAX_LINE or len(outgoing) > MAX_LINE * 2:
                        raise ValueError('protocol limit')
                    msg = json.loads(line)
                    if not isinstance(msg, dict):
                        raise ValueError('invalid frame')
                    if not connected:
                        if msg != {'op': 'hello', 'v': 1}:
                            raise ValueError('incompatible Linux helper')
                        name = socket.gethostname()
                        outgoing.extend(encode(ready=1, name=name[:255] if name.isprintable() else 'Mac'))
                        connected = True
                        report('online')
                    elif msg == {'op': 'ping'}:
                        outgoing.extend(encode(pong=1))
                    elif msg.get('op') == 'cancel':
                        # A cancellation can cross a completed job's final frame.
                        if running and msg.get('id') == job:
                            kill_group(running)
                            pipes.clear()
                    elif msg.get('op') == 'run' and not running:
                        job = msg.get('id')
                        if not isinstance(job, str) or not re.fullmatch('[0-9a-f]{32}', job):
                            raise ValueError('invalid job id')
                        if select.select([owner], [], [], 0)[0]:
                            return
                        running = launch(msg)
                        deadline = time.monotonic() + msg['timeout']
                        pipes = {running.stdout: 'stdout', running.stderr: 'stderr'}
                        report('running')
                    else:
                        raise ValueError('unexpected frame')
                if len(incoming) >= MAX_LINE:
                    raise ValueError('protocol limit')
            if not connected and time.monotonic() >= deadline:
                return
            if not running:
                continue
            for pipe in streams:
                if pipe in ready and pipe in pipes:
                    chunk = os.read(pipe.fileno(), 16384)
                    if chunk:
                        outgoing.extend(encode(id=job, **{pipes[pipe]: base64.b64encode(chunk).decode()}))
                    else:
                        del pipes[pipe]
            if time.monotonic() >= deadline:
                kill_group(running)
                code = 124
            elif pipes or running.poll() is None:
                continue
            else:
                code = running.returncode
            outgoing.extend(encode(id=job, exit=code if code >= 0 else 128 - code))
            running.stdout.close()
            running.stderr.close()
            running, pipes = None, {}
            report('online')
    finally:
        kill_group(running)


def main(grant):
    def report(event):
        print(event, flush=True)

    owner = sys.stdin.buffer
    with tempfile.TemporaryDirectory(prefix='ply-host-', dir='/tmp') as tmp:
        pin = Path(tmp) / 'known_hosts'
        pin.write_text('ply-approved ' + grant['server']['hostKey'] + '\n')
        argv = ssh_command(grant, pin)
        while not select.select([owner], [], [], 0)[0]:
            ssh = sp.Popen(argv, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.DEVNULL, bufsize=0)
            try:
                serve(ssh, owner, report)
            except (OSError, ValueError, RecursionError):
                pass
            finally:
                ssh.stdin.close()
                ssh.stdout.close()
                try:
                    ssh.wait(timeout=0.5)
                except sp.TimeoutExpired:
                    ssh.kill()
                    ssh.wait()
            if ssh.returncode == 127:
                report('missing')
                return
            report('offline')
            if select.select([owner], [], [], 10)[0]:
                return


if __name__ == '__main__':
    if sys.platform != 'darwin':
        sys.exit('Requires the Mac desktop')
    main(json.loads(sys.argv[1]))
