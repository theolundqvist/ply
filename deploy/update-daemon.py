"""Run on the server over a separate connection, including for pre-updater daemons."""

import fcntl
import hashlib
import json
import os
from pathlib import Path
import socket
import sqlite3
import struct
import subprocess
import tempfile
import time
import traceback


home = Path.home()
cache = home / '.cache/plywake/daemon'
service = ['systemctl'] + (['--user'] if os.getuid() else [])
repo = 'https://github.com/theolundqvist/plywake.git'


def run(*args, timeout=30):
    return subprocess.check_output(args, timeout=timeout, text=True, stdin=subprocess.DEVNULL).strip()


def property_of_service(name):
    return run(*service, 'show', 'plywake.service', '-p', name, '--value')


def connected(pid, binary):
    if not os.path.samefile(f'/proc/{pid}/exe', binary):
        return False
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        client.connect(str(state / 'server.sock'))
        peer, _, _ = struct.unpack('3i', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if peer != pid:
            return False
        client.sendall(b'{"op":"hello"}\n')
        return json.loads(client.makefile('rb').readline()).get('ok', {}).get('protocol') == 1


def wait_for_idle(db, lock):
    # Hold the same locks as live imports and turn dispatch until the old server stops.
    for _ in range(900):
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            pass
        else:
            db.execute('BEGIN IMMEDIATE')
            if not db.execute("""SELECT EXISTS(SELECT 1 FROM agents WHERE state IN ('running','killing'))
                                OR EXISTS(SELECT 1 FROM inbox WHERE state IN ('pending','running'))""").fetchone()[0]:
                return
            db.rollback()
            fcntl.flock(lock, fcntl.LOCK_UN)
        time.sleep(2)
    raise SystemExit('Daemon busy for 30 min · retry when idle')


def install(binary, built, pid):
    admin = []
    if not os.access(binary.parent, os.W_OK):
        if binary != Path('/usr/local/bin/plywake'):
            raise SystemExit('Plywake install directory is not writable')
        admin = ['sudo', '-n']
    stage = Path(run(*admin, 'mktemp', '-d', binary.parent / '.plywake.XXXXXXXX'))
    try:
        run(*admin, 'install', '-m755', built, stage / 'new')
        with (state / 'import.lock').open('a') as lock, sqlite3.connect(state / 'sessions.db') as db:
            print('Waiting for idle agents and imports…')
            wait_for_idle(db, lock)
            if not connected(pid, binary) or int(property_of_service('MainPID')) != pid:
                raise SystemExit('Daemon changed · run Update daemon again')
            print('Restarting daemon…')
            run(*admin, 'ln', binary, stage / 'previous')
            run(*admin, 'mv', '-T', stage / 'new', binary)
            try:
                run(*service, 'restart', 'plywake.service')
                db.rollback()
                for _ in range(50):
                    try:
                        if connected(int(property_of_service('MainPID')), binary):
                            return
                    except OSError:
                        pass
                    time.sleep(.2)
                raise RuntimeError('No response from new daemon')
            except Exception:
                traceback.print_exc()
                db.rollback()
                run(*admin, 'mv', '-T', stage / 'previous', binary)
                run(*service, 'restart', 'plywake.service')
                raise SystemExit('Update failed · restored previous daemon')
    finally:
        run(*admin, 'rm', '-f', stage / 'new', stage / 'previous')
        run(*admin, 'rmdir', stage)


def update():
    pid = int(property_of_service('MainPID'))
    if pid < 1 or property_of_service('KillMode') != 'process':
        raise SystemExit('Requires a running plywake.service with KillMode=process')
    binary = Path(os.readlink(f'/proc/{pid}/exe'))
    if binary not in (home / '.local/bin/plywake', Path('/usr/local/bin/plywake')) or not connected(pid, binary):
        raise SystemExit('Cannot verify Plywake service and installation path')
    os.environ.update(GIT_TERMINAL_PROMPT='0', PATH=str(home / '.cargo/bin') + ':' + os.environ['PATH'])
    print('Fetching daemon from main…')
    with tempfile.TemporaryDirectory(dir=cache) as source:
        run('git', 'clone', '--quiet', '--depth=1', '--branch=main', repo, source, timeout=90)
        rev = run('git', '-C', source, 'rev-parse', 'HEAD')
        receipt = cache / 'installed'
        if receipt.exists() and receipt.read_text() == rev + ':' + hashlib.sha256(binary.read_bytes()).hexdigest():
            print('Daemon up to date · ' + rev[:7])
            return
        print('Building daemon · ' + rev[:7])
        run('nice', '-n', '12', 'cargo', 'build', '--locked', '--release', '-j', '3',
            '--manifest-path', Path(source) / 'Cargo.toml', '--target-dir', cache / 'target', timeout=1200)
        install(binary, cache / 'target/release/plywake', pid)
        receipt.write_text(rev + ':' + hashlib.sha256(binary.read_bytes()).hexdigest())
        print('Daemon updated · ' + rev[:7])


if __name__ == '__main__':
    os.umask(0o077)
    state = Path(os.environ.get('PLYWAKE_HOME', home / '.plywake'))
    cache.mkdir(parents=True, exist_ok=True)
    with (cache / 'lock').open('a') as guard:
        try:
            fcntl.flock(guard, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print('Daemon update already running')
            raise SystemExit(0)
        with (cache / 'update.log').open('w') as log:
            os.dup2(log.fileno(), 2)
            try:
                update()
            except SystemExit as error:
                print(error)
                raise SystemExit(2)
            except Exception:
                traceback.print_exc()
                print('Daemon update failed · see ~/.cache/plywake/daemon/update.log on host')
                raise SystemExit(2)
