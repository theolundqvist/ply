"""Run on the server over a separate connection, including for pre-updater daemons."""

import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import traceback


home = Path.home()
unit = 'ply.service'
service = ['systemctl'] + (['--user'] if os.getuid() else [])
repo = 'https://github.com/theolundqvist/ply.git'


def run(*args, timeout=30):
    return subprocess.check_output(args, timeout=timeout, text=True, stdin=subprocess.DEVNULL).strip()


def property_of_service(name):
    return run(*service, 'show', unit, '-p', name, '--value')


def service_binary(pid):
    # Atomic replacement leaves the old process running with a " (deleted)" exe link.
    link = os.readlink(f'/proc/{pid}/exe')
    binary = Path(link.removesuffix(' (deleted)'))
    if binary not in (home / '.local/bin/ply', Path('/usr/local/bin/ply')):
        raise SystemExit('Unsupported daemon install path: ' + str(binary))
    if binary.is_symlink() or not binary.is_file() or not os.access(binary, os.X_OK):
        raise SystemExit('Missing or invalid daemon binary: ' + str(binary))
    if link != str(binary) and f'path={binary} ;' not in property_of_service('ExecStart'):
        raise SystemExit(f'Daemon install path does not match {unit}')
    return binary


def request(pid, op):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        client.connect(str(state / 'server.sock'))
        peer, _, _ = struct.unpack('3i', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if peer != pid:
            raise RuntimeError('Daemon changed during update')
        client.sendall(json.dumps({'op': op}).encode() + b'\n')
        return json.loads(client.makefile('rb').readline())


def connected(pid):
    return request(pid, 'hello').get('ok', {}).get('protocol') == 1


def wait_for_turns(pid, db):
    # Renew a short lease while turns finish or pause between tool batches.
    # A stuck provider or an indefinite shell wait must not block all updates.
    deadline = time.monotonic() + 90
    previous = None
    legacy = False
    while True:
        if not legacy:
            reply = request(pid, 'prepare-update')
            legacy = reply.get('error') == 'unknown operation: prepare-update'
        if legacy:
            # The first update from an older daemon cannot park turns. Prefer
            # idle, then a gap between commands, before the same hard deadline.
            busy, tools = db.execute("""SELECT count(*), coalesce(sum((
                SELECT kind IN ('shell','output','tool_call') FROM events
                WHERE agent=i.agent ORDER BY seq DESC LIMIT 1)),0)
                FROM inbox i WHERE state='running'""").fetchone()
            if not tools and time.monotonic() >= deadline - 60:
                return
        else:
            busy = reply['ok']['busy']
        if not busy:
            return
        if time.monotonic() >= deadline:
            print('Long-running turns will resume after restart…')
            return
        if busy != previous:
            print(f'Waiting for a safe restart · {busy} busy')
            previous = busy
        time.sleep(1)


def wait_for_daemon(pid):
    # A large sessions.db can take minutes to index before the socket is ready.
    # Only give that grace period to the same process, not a crash loop.
    deadline = time.monotonic() + 600
    while pid > 0 and time.monotonic() < deadline and Path(f'/proc/{pid}/exe').exists():
        try:
            if connected(pid):
                return
        except OSError:
            pass
        time.sleep(1)
    raise RuntimeError('No response from daemon')


def mark_upgrade(db):
    db.execute("""INSERT OR IGNORE INTO settings(key,value)
                  SELECT 'update_after',coalesce(max(seq),0) FROM events""")
    db.commit()


def install(binary, built, pid, original):
    admin = []
    if not os.access(binary.parent, os.W_OK):
        if binary != Path('/usr/local/bin/ply'):
            raise SystemExit('Ply install directory is not writable')
        admin = ['sudo', '-n']
    stage = Path(run(*admin, 'mktemp', '-d', binary.parent / '.ply.XXXXXXXX'))
    try:
        run(*admin, 'install', '-m755', built, stage / 'new')
        with (state / 'import.lock').open('a') as lock, sqlite3.connect(state / 'sessions.db') as db:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print('Waiting for import to finish…')
                fcntl.flock(lock, fcntl.LOCK_EX)
            wait_for_turns(pid, db)
            if (int(property_of_service('MainPID')) != pid or service_binary(pid) != binary
                    or not os.path.samestat(original, binary.stat()) or not connected(pid)):
                raise SystemExit('Daemon changed · run Update daemon again')
            print('Restarting daemon…')
            run(*admin, 'ln', binary, stage / 'previous')
            # Don't swap binaries if we can't record the continuation marker.
            db.execute('BEGIN IMMEDIATE')
            run(*admin, 'mv', '-T', stage / 'new', binary)
            try:
                mark_upgrade(db)
            except Exception:
                run(*admin, 'mv', '-T', stage / 'previous', binary)
                raise
            try:
                run(*service, 'restart', unit, timeout=120)
                current = int(property_of_service('MainPID'))
                wait_for_daemon(current)
                if not os.path.samefile(f'/proc/{current}/exe', binary):
                    raise RuntimeError('Unexpected daemon binary')
            except Exception:
                traceback.print_exc()
                run(*admin, 'mv', '-T', stage / 'previous', binary)
                # Preserve the old marker if startup failed before recovery.
                # If recovery already ran, mark the rollback as a fresh restart.
                mark_upgrade(db)
                run(*service, 'restart', unit, timeout=120)
                restored = int(property_of_service('MainPID'))
                wait_for_daemon(restored)
                if not os.path.samefile(f'/proc/{restored}/exe', binary):
                    raise RuntimeError('Rollback failed: unexpected daemon binary')
                raise SystemExit('Update failed · restored previous daemon')
    finally:
        run(*admin, 'rm', '-f', stage / 'new', stage / 'previous')
        run(*admin, 'rmdir', stage)


def sync_mac_client(checkout):
    # The CLI is inert until the desktop user grants access. Never replace an
    # unrelated mac command, including a symlink, on an existing Linux host.
    source = checkout / 'deploy/mac'
    dest = home / '.local/bin/mac'
    dest.parent.mkdir(parents=True, exist_ok=True)
    marker = b'#!/usr/bin/env python3\n# Ply Mac Bash v1\n'
    if not source.is_file() or source.is_symlink() or not source.read_bytes().startswith(marker):
        raise SystemExit('Missing Ply mac client in the checkout')
    if dest.is_symlink() or (dest.exists() and not dest.is_file()):
        return
    if dest.exists():
        with dest.open('rb') as current:
            if current.read(len(marker)) != marker:
                return
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        built = Path(tmp) / 'mac'
        shutil.copyfile(source, built)
        built.chmod(0o700)
        built.replace(dest)


def sync_plugins(checkout):
    def ignore(path, names):
        return [name for name in names if name in ('.git', 'target') or (Path(path) / name).is_symlink()]

    source = cache / 'source'
    if source.is_symlink() or (source.exists() and (
            not (source / '.ply-snapshot').is_file() or any(source.rglob('.git')))):
        raise SystemExit(f'Refusing to replace unmanaged plugin sources at {source}')
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        staged = Path(tmp) / 'source'
        previous = Path(tmp) / 'previous'
        for name in ('plugins', 'plugin-sdk'):
            if (checkout / name).is_symlink():
                raise SystemExit(f'Expected a source directory, not a symlink: {name}')
            shutil.copytree(checkout / name, staged / name, ignore=ignore)
        (staged / '.ply-snapshot').touch()
        if source.exists():
            source.rename(previous)
        try:
            staged.rename(source)
        except OSError:
            if previous.exists():
                previous.rename(source)
            raise


def build_daemon(source):
    run('nice', '-n', '12', 'cargo', 'build', '--locked', '--release', '--bin', 'ply', '-j', '3',
        '--manifest-path', Path(source) / 'Cargo.toml', '--target-dir', cache / 'target', timeout=1200)
    return cache / 'target/release/ply'


def update():
    if property_of_service('LoadState') != 'loaded':
        raise SystemExit(f'Install {unit} before updating')
    pid = int(property_of_service('MainPID'))
    if property_of_service('KillMode') != 'process':
        raise SystemExit(f'Requires {unit} with KillMode=process')
    if pid < 1 and state == home / '.ply':
        print('Starting daemon…')
        run(*service, '--job-mode=fail', 'start', unit)
        pid = int(property_of_service('MainPID'))
        wait_for_daemon(pid)
    if pid < 1:
        raise SystemExit(f'Requires a running {unit} for a custom home')
    binary = service_binary(pid)
    original = binary.stat()
    if not connected(pid):
        raise SystemExit('Ply service does not match the connected daemon')
    os.environ.update(GIT_TERMINAL_PROMPT='0', PATH=str(home / '.cargo/bin') + ':' + os.environ['PATH'])
    print('Fetching daemon from main…')
    with tempfile.TemporaryDirectory(dir=cache) as source:
        run('git', 'clone', '--quiet', '--depth=1', '--branch=main', repo, source, timeout=90)
        rev = run('git', '-C', source, 'rev-parse', 'HEAD')
        sync_plugins(Path(source))
        sync_mac_client(Path(source))
        receipt = cache / 'installed'
        if (receipt.exists() and os.path.samefile(f'/proc/{pid}/exe', binary)
                and receipt.read_text() == rev + ':' + hashlib.sha256(binary.read_bytes()).hexdigest()):
            print('Daemon up to date · ' + rev[:7])
            return
        print('Building daemon · ' + rev[:7])
        os.environ['PLY_REVISION'] = rev
        built = build_daemon(source)
        if (os.path.samefile(f'/proc/{pid}/exe', binary)
                and hashlib.sha256(built.read_bytes()).digest() == hashlib.sha256(binary.read_bytes()).digest()):
            receipt.write_text(rev + ':' + hashlib.sha256(binary.read_bytes()).hexdigest())
            print('Daemon unchanged · ' + rev[:7])
            return
        install(binary, built, pid, original)
        receipt.write_text(rev + ':' + hashlib.sha256(binary.read_bytes()).hexdigest())
        print('Daemon updated · ' + rev[:7])


if __name__ == '__main__':
    os.umask(0o077)
    cache = home / '.cache/ply/daemon'
    state = Path(os.environ.get('PLY_HOME', home / '.ply'))
    cache.mkdir(parents=True, exist_ok=True)
    with (cache / 'lock').open('a') as guard:
        if sys.argv[1:] == ['--sync-plugins']:
            fcntl.flock(guard, fcntl.LOCK_EX)
            sync_plugins(Path.cwd())
            sync_mac_client(Path.cwd())
            raise SystemExit(0)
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
                print(f'Daemon update failed · see {cache}/update.log on host')
                raise SystemExit(2)
