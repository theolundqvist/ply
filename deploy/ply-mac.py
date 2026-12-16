#!/usr/bin/env python3
"""One opt-in Mac per Ply host. Only named Ply iOS tasks cross the SSH link."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import uuid

ACTIONS = ('build', 'test', 'install')
REPO = 'https://github.com/theolundqvist/plywake.git'
LABEL = 'com.theolundqvist.ply.ios-worker'
BASE = Path.home() / 'Library/Application Support/Ply/iOS-worker'
PLIST = Path.home() / 'Library/LaunchAgents' / (LABEL + '.plist')
HOST_DIR = Path.home() / '.local/state/ply-mac'
SSH = ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
       '-oConnectTimeout=8', '-oServerAliveInterval=10', '-oServerAliveCountMax=2']


def now():
    return int(time.time())


def database():
    HOST_DIR.mkdir(parents=True, exist_ok=True, mode=0o700)
    db = sqlite3.connect(HOST_DIR / 'ios.db', timeout=5)
    db.row_factory = sqlite3.Row
    db.executescript('''
        CREATE TABLE IF NOT EXISTS worker (id INTEGER PRIMARY KEY, seen INTEGER);
        CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, action TEXT, state TEXT,
            created INTEGER, started INTEGER, finished INTEGER, result TEXT);
    ''')
    return db


def transaction(db, command, report=None):
    with db:
        db.execute('BEGIN IMMEDIATE')
        t = now()
        # Never retry an ambiguous install. Requeue explicitly after checking the phone.
        db.execute("UPDATE jobs SET state='expired', finished=? WHERE "
                   "(state='queued' AND created<?) OR (state='running' AND started<?)",
                   (t, t - 3600, t - 2700))
        if command in ACTIONS:
            if db.execute("SELECT 1 FROM jobs WHERE state IN ('queued','running')").fetchone():
                raise ValueError('Another task is pending. Check ply-mac status.')
            job = uuid.uuid4().hex
            db.execute("INSERT INTO jobs(id,action,state,created) VALUES(?,?,'queued',?)", (job, command, t))
            db.execute('DELETE FROM jobs WHERE rowid NOT IN (SELECT rowid FROM jobs ORDER BY rowid DESC LIMIT 20)')
        elif command == 'cancel':
            db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE state='queued'", (t,))
        elif command == 'poll':
            db.execute('INSERT OR REPLACE INTO worker VALUES(1,?)', (t,))
            if report is not None:
                if report['state'] not in ('failed', 'ok') or not isinstance(report['result'], str):
                    raise ValueError('Invalid result')
                db.execute("UPDATE jobs SET state=?, result=?, finished=? WHERE id=? AND state='running'",
                           (report['state'], report['result'][-4096:], t, report['id']))
                return {'ack': report['id']}
            job = db.execute("SELECT id,action FROM jobs WHERE state='queued' LIMIT 1").fetchone()
            if job:
                db.execute("UPDATE jobs SET state='running', started=? WHERE id=?", (t, job['id']))
                return dict(job)
            return {}
        seen = db.execute('SELECT seen FROM worker').fetchone()
        last = db.execute('SELECT * FROM jobs ORDER BY rowid DESC LIMIT 1').fetchone()
        return {'last_seen_seconds_ago': t - seen[0] if seen else None, 'job': dict(last) if last else None}


def exchange(host, report=None):
    result = subprocess.run([*SSH, host, '~/.local/bin/ply-mac poll'],
                            input=json.dumps(report).encode(), stdout=subprocess.PIPE,
                            timeout=25, check=True)
    if len(result.stdout) > 1024:
        raise ValueError('Oversized job')
    return json.loads(result.stdout)


def validate(job):
    if (not isinstance(job, dict) or set(job) != {'action', 'id'} or
            job['action'] not in ACTIONS or not re.fullmatch('[a-f0-9]{32}', job['id'])):
        raise ValueError('Invalid iOS job')


def build(config, action):
    # The server cannot supply a checkout URL, branch, shell, arguments, or paths.
    # The Mac trusts the same upstream main as deploy/update-mac.sh.
    if action not in ACTIONS:
        raise ValueError('Unknown task')
    log_path = BASE / 'build.log'
    with log_path.open('w') as log:
        def run(*args, cwd=BASE, timeout=180):
            subprocess.run(args, cwd=cwd, stdin=subprocess.DEVNULL, stdout=log,
                           stderr=subprocess.STDOUT, timeout=timeout, check=True)

        cache = BASE / 'source'
        if not (cache / '.git').is_dir():
            run('git', 'clone', '--depth=1', '--branch', 'main', '--single-branch', REPO, cache)
        run('git', 'fetch', '--depth=1', REPO, 'refs/heads/main', cwd=cache)
        run('git', 'checkout', '--force', '--detach', 'FETCH_HEAD', cwd=cache)
        rev = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=cache, text=True).strip()
        ios = BASE / 'ios'
        if ios.exists():
            shutil.rmtree(ios)
        shutil.copytree(cache / 'ios', ios)
        run(sys.executable, 'configure.py', config['host'], cwd=ios)
        common = ['xcodebuild', '-quiet', '-project', 'Ply.xcodeproj', '-scheme', 'Ply',
                  '-configuration', 'Debug', '-derivedDataPath', BASE / 'DerivedData',
                  '-disableAutomaticPackageResolution']
        if action == 'install':
            # Target-only signing overrides: SwiftPM resources must not inherit them.
            project = ios / 'Ply.xcodeproj/project.pbxproj'
            settings = project.read_text()
            identifier = 'PRODUCT_BUNDLE_IDENTIFIER = com.ludvig.ply;'
            if identifier not in settings:
                raise ValueError('Missing app target')
            project.write_text(settings.replace(identifier,
                'PRODUCT_BUNDLE_IDENTIFIER = %s; DEVELOPMENT_TEAM = %s; CODE_SIGN_STYLE = Automatic;'
                % (config['bundle'], config['team'])))
            run(*common, '-destination', 'platform=iOS,id=' + config['device'], 'build', cwd=ios, timeout=1800)
            app = BASE / 'DerivedData/Build/Products/Debug-iphoneos/Ply.app'
            with (app / 'Info.plist').open('rb') as f:
                if plistlib.load(f)['CFBundleIdentifier'] != config['bundle']:
                    raise ValueError('Unexpected bundle identifier')
            run('xcrun', 'devicectl', 'device', 'install', 'app', '--device', config['device'], app)
            return 'Installed ' + rev
        if action == 'test':
            run(*common, '-destination', 'platform=iOS Simulator,id=' + config['simulator'],
                '-parallel-testing-enabled', 'NO', 'test', cwd=ios, timeout=1800)
        else:
            run(*common, '-destination', 'generic/platform=iOS', 'CODE_SIGNING_ALLOWED=NO',
                'build', cwd=ios, timeout=1800)
        return action + ' succeeded: ' + rev


def perform(config, job):
    validate(job)
    try:
        return dict(id=job['id'], state='ok', result=build(config, job['action']))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        # Leave full logs on the Mac. Return bounded build diagnostics, not environment dumps.
        summary = type(error).__name__
        if isinstance(error, subprocess.CalledProcessError):
            summary = '%s failed (%d)' % (Path(error.cmd[0]).name, error.returncode)
        log = BASE / 'build.log'
        if log.exists():
            with log.open('rb') as f:
                f.seek(max(0, log.stat().st_size - 65536))
                lines = f.read().decode(errors='replace').splitlines()
            diagnostics = [line[:400] for line in lines if 'error:' in line.lower() or 'failed' in line.lower()]
            summary += '\n' + '\n'.join(diagnostics[-8:])
        return dict(id=job['id'], state='failed', result=summary.replace(str(Path.home()), '~'))


def tick():
    config = json.loads((BASE / 'config.json').read_text())
    pending = BASE / 'result.json'
    if not pending.exists():
        job = exchange(config['host'])
        if job == {}:
            return
        report = perform(config, job)
        tmp = pending.with_suffix('.tmp')
        tmp.write_text(json.dumps(report))
        tmp.replace(pending)
    report = json.loads(pending.read_text())
    if exchange(config['host'], report).get('ack') == report['id']:
        pending.unlink()


def unload():
    target = 'gui/%d/%s' % (os.getuid(), LABEL)
    if subprocess.run(['launchctl', 'print', target], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
        subprocess.run(['launchctl', 'bootout', target], check=True)
    if PLIST.exists():
        PLIST.unlink()


def setup(args):
    config = {k: getattr(args, k) for k in ('host', 'team', 'bundle', 'device', 'simulator')}
    for key, pattern in [('host', r'[\w][\w.@:-]*'), ('bundle', r'[\w][\w.-]+'), ('team', r'[A-Z0-9]{10}'),
                         ('device', r'[a-fA-F0-9-]{20,48}'), ('simulator', r'[a-fA-F0-9-]{36}')]:
        if not re.fullmatch(pattern, config[key], re.ASCII):
            raise ValueError('Invalid ' + key)
    if not shutil.which('xcodegen'):
        raise ValueError('Install XcodeGen first')
    subprocess.run([*SSH, args.host, '~/.local/bin/ply-mac status'], check=True, timeout=15)
    unload()
    BASE.mkdir(parents=True, exist_ok=True)
    PLIST.parent.mkdir(parents=True, exist_ok=True)
    worker = BASE / 'worker.py'
    shutil.copyfile(__file__, worker)
    (BASE / 'config.json').write_text(json.dumps(config))
    with PLIST.open('wb') as f:
        plistlib.dump(dict(Label=LABEL, RunAtLoad=True, StartInterval=30, ProcessType='Background',
            ProgramArguments=[sys.executable, str(worker), 'tick'], StandardErrorPath=str(BASE / 'worker.log'),
            EnvironmentVariables={'PATH': '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin',
                                  'GIT_TERMINAL_PROMPT': '0'}), f)
    subprocess.run(['launchctl', 'bootstrap', 'gui/%d' % os.getuid(), PLIST], check=True)
    print('Ply iOS worker installed. Check the queue on the server with ply-mac status.')


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    for command in (*ACTIONS, 'status', 'cancel', 'poll', 'tick', 'uninstall'):
        commands.add_parser(command)
    install = commands.add_parser('setup')
    for key in ('host', 'team', 'bundle', 'device', 'simulator'):
        install.add_argument('--' + key, required=True)
    args = parser.parse_args()
    if args.command == 'setup':
        setup(args)
    elif args.command == 'uninstall':
        unload()
    elif args.command == 'tick':
        tick()
    else:
        report = json.loads(sys.stdin.buffer.read(32768)) if args.command == 'poll' else None
        print(json.dumps(transaction(database(), args.command, report)))


if __name__ == '__main__':
    main()
