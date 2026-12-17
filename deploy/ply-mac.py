#!/usr/bin/env python3
"""One opt-in Mac per Ply host. Only named Ply iOS tasks cross the SSH link."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

ACTIONS = ('build', 'test', 'install')
REPO = 'https://github.com/theolundqvist/ply.git'
LABEL = 'com.theolundqvist.ply.ios-worker'
BASE = Path.home() / 'Library/Application Support/Ply/iOS-worker'
PLIST = Path.home() / 'Library/LaunchAgents' / (LABEL + '.plist')
HOST_DIR = Path.home() / '.local/state/ply-mac'
SSH = ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
       '-oConnectTimeout=8', '-oServerAliveInterval=10', '-oServerAliveCountMax=2']


def alias(name):
    return isinstance(name, str) and name != 'all' and re.fullmatch('[a-z][a-z0-9-]{0,23}', name)


def named_install(action):
    return isinstance(action, str) and action.startswith('install:') and (
        action[8:] == 'all' or alias(action[8:]))


def now():
    return int(time.time())


def database():
    HOST_DIR.mkdir(parents=True, exist_ok=True, mode=0o700)
    db = sqlite3.connect(HOST_DIR / 'ios.db', timeout=5)
    db.row_factory = sqlite3.Row
    db.executescript('''
        CREATE TABLE IF NOT EXISTS watch (name TEXT PRIMARY KEY, version TEXT, job TEXT, attempts INTEGER);
        CREATE TABLE IF NOT EXISTS targets (name TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS worker (id INTEGER PRIMARY KEY, seen INTEGER);
        CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, action TEXT, state TEXT,
            created INTEGER, started INTEGER, finished INTEGER, result TEXT);
    ''')
    return db


def enqueue(db, command, t):
    job = uuid.uuid4().hex
    db.execute("INSERT INTO jobs(id,action,state,created) VALUES(?,?,'queued',?)", (job, command, t))
    db.execute('DELETE FROM jobs WHERE id NOT IN (SELECT job FROM watch) AND rowid NOT IN (SELECT rowid FROM jobs ORDER BY rowid DESC LIMIT 20)')
    return job


def ios_version():
    # Separate bare cache: never check out files or alter a developer's worktree.
    cache = HOST_DIR / 'watch.git'
    env = dict(os.environ, GIT_TERMINAL_PROMPT='0')

    def git(*args):
        return subprocess.check_output(['git', *args], cwd=cache, timeout=40, env=env).strip()

    cache.mkdir(exist_ok=True)
    if not (cache / 'HEAD').exists():
        git('init', '--bare', '--quiet')
    git('config', 'remote.origin.url', REPO)
    revision = git('ls-remote', '--exit-code', REPO, 'refs/heads/main').split()[0]
    if not (cache / 'refs/heads/main').exists() or git('rev-parse', 'refs/heads/main') != revision:
        git('fetch', '--quiet', '--depth=1', '--filter=blob:none', '--no-tags', 'origin',
            '+refs/heads/main:refs/heads/main')
    # Fingerprint actual app inputs, not tests, documentation or desktop commits.
    inputs = git('rev-parse', 'refs/heads/main:ios/Ply', 'refs/heads/main:ios/project.yml',
                 'refs/heads/main:ios/project-push.yml', 'refs/heads/main:ios/Ply.entitlements',
                 'refs/heads/main:ios/configure.py', 'refs/heads/main:ios/Package.resolved')
    return hashlib.sha256(inputs).hexdigest()


def watch(db, targets):
    if not targets or not all(map(alias, targets)):
        raise ValueError('Specify individual enrolled aliases, not all')
    status = transaction(db, 'status')
    seen = status['last_seen_seconds_ago']
    if seen is None or seen > 120 or (status['job'] or {}).get('state') in ('queued', 'running'):
        return 'Waiting for an idle Mac'
    version = ios_version()
    with db:
        db.execute('BEGIN IMMEDIATE')
        if db.execute("SELECT 1 FROM jobs WHERE state IN ('queued','running')").fetchone():
            return 'Queue busy'
        enrolled = {row[0] for row in db.execute('SELECT name FROM targets')}
        # Never fan out to all devices. A newly paired phone is not a subscription.
        for name in targets:
            if name not in enrolled:
                continue
            previous = db.execute('SELECT * FROM watch WHERE name=?', (name,)).fetchone()
            attempts = 0
            if previous and previous['version'] == version:
                job = db.execute('SELECT * FROM jobs WHERE id=?', (previous['job'],)).fetchone()
                if not job or job['state'] in ('ok', 'cancelled') or (job['state'] == 'expired' and job['started']):
                    continue
                attempts = previous['attempts']
                delay = min(3600, 60 * 2**min(attempts, 6))
                if job['state'] == 'failed' and now() - job['finished'] < delay:
                    continue
            job_id = enqueue(db, 'install:' + name, now())
            db.execute('INSERT OR REPLACE INTO watch VALUES(?,?,?,?)', (name, version, job_id, attempts + 1))
            return f'Queued {name} install {job_id}'
        return 'No installs due'


def transaction(db, command, report=None):
    with db:
        db.execute('BEGIN IMMEDIATE')
        t = now()
        # Never retry an ambiguous install. Requeue explicitly after checking the phone.
        db.execute("UPDATE jobs SET state='expired', finished=? WHERE "
                   "(state='queued' AND created<?) OR (state='running' AND started<?)",
                   (t, t - 3600, t - 2700))
        names = [row[0] for row in db.execute('SELECT name FROM targets ORDER BY name')]
        if command in ACTIONS or named_install(command):
            if named_install(command) and (not names or command[8:] not in [*names, 'all']):
                raise ValueError('Not enrolled. Check ply-mac status and enroll on the Mac first.')
            if db.execute("SELECT 1 FROM jobs WHERE state IN ('queued','running')").fetchone():
                raise ValueError('Another task is pending. Check ply-mac status.')
            enqueue(db, command, t)
        elif command == 'cancel':
            db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE state='queued'", (t,))
        elif command == 'poll':
            db.execute('INSERT OR REPLACE INTO worker VALUES(1,?)', (t,))
            if report is None or 'targets' in report:
                offered = [] if report is None else report['targets']
                if not isinstance(offered, list) or len(offered) > 10 or not all(map(alias, offered)):
                    raise ValueError('Invalid target names')
                if sorted(offered) != names:
                    db.execute('DELETE FROM targets')
                    db.executemany('INSERT INTO targets VALUES(?)', [(n,) for n in offered])
                    # Do not expand an already queued install to newly enrolled phones.
                    db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE state='queued' AND action LIKE 'install:%'", (t,))
            else:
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
        watched = dict(db.execute('SELECT name, state FROM watch JOIN jobs ON watch.job=jobs.id'))
        return {'targets': names, 'last_auto_install': watched, 'last_seen_seconds_ago': t - seen[0] if seen else None, 'job': dict(last) if last else None}


def exchange(host, report=None):
    result = subprocess.run([*SSH, host, '~/.local/bin/ply-mac poll'],
                            input=json.dumps(report).encode(), stdout=subprocess.PIPE,
                            timeout=25, check=True)
    if len(result.stdout) > 1024:
        raise ValueError('Oversized job')
    return json.loads(result.stdout)


def validate(job):
    if (not isinstance(job, dict) or set(job) != {'action', 'id'} or
            (job['action'] not in ACTIONS and not named_install(job['action'])) or
            not isinstance(job['id'], str) or not re.fullmatch('[a-f0-9]{32}', job['id'])):
        raise ValueError('Invalid iOS job')


def build(config, action):
    # The server cannot supply a checkout URL, branch, shell, arguments, or paths.
    # The Mac trusts the same upstream main as deploy/update-mac.sh.
    if named_install(action):
        devices = config.get('devices', {})
        target = action[8:]
        if not devices or (target != 'all' and target not in devices):
            raise ValueError('Unknown phone')
    elif action not in ACTIONS:
        raise ValueError('Unknown task')
    deadline = time.monotonic() + 42 * 60
    log_path = BASE / 'build.log'
    with log_path.open('w') as log:
        def run(*args, cwd=BASE, timeout=180):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise subprocess.TimeoutExpired(args, timeout)
            subprocess.run(args, cwd=cwd, stdin=subprocess.DEVNULL, stdout=log,
                           stderr=subprocess.STDOUT, timeout=min(timeout, remaining), check=True)

        cache = BASE / 'source'
        if not (cache / '.git').is_dir():
            run('git', 'clone', '--depth=1', '--branch', 'main', '--single-branch', REPO, cache)
        run('git', 'fetch', '--depth=1', REPO, 'refs/heads/main', cwd=cache)
        run('git', 'checkout', '--force', '--detach', 'FETCH_HEAD', cwd=cache)
        rev = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=cache, text=True).strip()
        if not named_install(action):
            return compile_app(config, action, cache, rev, run)
        results = []
        failed = False
        for name, device in devices.items():
            if target not in (name, 'all'):
                continue
            try:
                compile_app(config, 'install', cache, rev, run, device)
                results.append(name + ': installed')
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                failed = True
                results.append(name + ': failed (' + (Path(error.cmd[0]).name if isinstance(
                    error, subprocess.CalledProcessError) else type(error).__name__) + ')')
        summary = rev + ' ' + ', '.join(results)
        if failed:
            raise InstallFailure(summary)
        return summary


class InstallFailure(ValueError):
    pass


def compile_app(config, action, cache, rev, run, device=None):
    guest = device is not None and device != config['device']
    derived = BASE / ('GuestDerivedData' if guest else 'DerivedData')
    ios = BASE / 'ios'
    if ios.exists():
        shutil.rmtree(ios)
    shutil.copytree(cache / 'ios', ios)
    if guest:
        (ios / 'Ply/Server.json').unlink(missing_ok=True)
        run(sys.executable, 'configure.py', cwd=ios)
    else:
        run(sys.executable, 'configure.py', config['host'], cwd=ios)
    common = ['xcodebuild', '-quiet', '-project', 'Ply.xcodeproj', '-scheme', 'Ply',
              '-configuration', 'Debug', '-derivedDataPath', derived,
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
        run(*common, '-destination', 'platform=iOS,id=' + (device or config['device']), 'build', cwd=ios, timeout=1800)
        app = derived / 'Build/Products/Debug-iphoneos/Ply.app'
        if guest and any(app.rglob('Server.json')):
            raise ValueError('Refusing to share a server preset')
        with (app / 'Info.plist').open('rb') as f:
            if plistlib.load(f)['CFBundleIdentifier'] != config['bundle']:
                raise ValueError('Unexpected bundle identifier')
        run('xcrun', 'devicectl', 'device', 'install', 'app', '--device', device or config['device'], app)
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
        summary = str(error) if isinstance(error, InstallFailure) else type(error).__name__
        if isinstance(error, subprocess.CalledProcessError):
            summary = '%s failed (%d)' % (Path(error.cmd[0]).name, error.returncode)
        log = BASE / 'build.log'
        if log.exists():
            with log.open('rb') as f:
                f.seek(max(0, log.stat().st_size - 65536))
                lines = f.read().decode(errors='replace').splitlines()
            diagnostics = [line[:400] for line in lines if 'error:' in line.lower() or 'failed' in line.lower()]
            summary += '\n' + '\n'.join(diagnostics[-8:])
        for udid in config.get('devices', {}).values():
            summary = summary.replace(udid, '<device>')
        return dict(id=job['id'], state='failed', result=summary.replace(str(Path.home()), '~'))


def tick():
    config = json.loads((BASE / 'config.json').read_text())
    pending = BASE / 'result.json'
    if not pending.exists():
        names = list(config.get('devices', {}))
        job = exchange(config['host'], {'targets': names} if names else None)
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


def enroll(names):
    if not 1 <= len(names) <= 10 or not all(map(alias, names)) or len(set(names)) != len(names):
        raise ValueError('Use distinct lowercase names. The first is your existing phone.')
    config = json.loads((BASE / 'config.json').read_text())
    devices = {names[0]: config['device']}
    for name in names[1:]:
        input(f'Connect and unlock {name}’s paired iPhone, then press Enter: ')
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'devices.json'
            subprocess.run(['xcrun', 'devicectl', 'list', 'devices', '--json-output', path],
                           check=True, stdout=subprocess.DEVNULL)
            rows = json.loads(path.read_text())['result']['devices']
        choices = []
        for row in rows:
            hardware = row.get('hardwareProperties', {})
            udid = hardware.get('udid', '')
            if (hardware.get('deviceType', '').lower() != 'iphone' or udid in devices.values()
                    or not re.fullmatch('[a-fA-F0-9-]{20,48}', udid)
                    or row.get('connectionProperties', {}).get('pairingState') != 'paired'):
                continue
            choices.append(udid)
            print(len(choices), repr(row['deviceProperties']['name']), 'ending in', udid[-6:])
        if not choices:
            raise ValueError('No paired iPhone available. Check Xcode → Devices and Simulators.')
        choice = int(input(f'Which number is {name}’s iPhone? '))
        if not 1 <= choice <= len(choices):
            raise ValueError('Invalid selection')
        devices[name] = choices[choice - 1]
    print('Replace approved install targets with:', ', '.join(f'{k} (…{v[-6:]})' for k, v in devices.items()))
    print('Your Ply host can request development installs on these phones. No automatic registration.')
    if input('Confirm you have permission from each owner and signing team (type yes): ') != 'yes':
        return
    setup(argparse.Namespace(**config), devices)


def setup(args, devices=None):
    config = {k: getattr(args, k) for k in ('host', 'team', 'bundle', 'device', 'simulator')}
    for key, pattern in [('host', r'[\w][\w.@:-]*'), ('bundle', r'[\w][\w.-]+'), ('team', r'[A-Z0-9]{10}'),
                         ('device', r'[a-fA-F0-9-]{20,48}'), ('simulator', r'[a-fA-F0-9-]{36}')]:
        if not re.fullmatch(pattern, config[key], re.ASCII):
            raise ValueError('Invalid ' + key)
    if devices:
        config['devices'] = devices
    if not shutil.which('xcodegen'):
        raise ValueError('Install XcodeGen first')
    status = json.loads(subprocess.check_output([*SSH, args.host, '~/.local/bin/ply-mac status'], timeout=15))
    if devices and 'targets' not in status:
        raise ValueError('Update ply-mac on the host first')
    if (status.get('job') or {}).get('state') in ('running', 'queued'):
        raise ValueError('Wait for the current job before changing the worker')
    unload()
    BASE.mkdir(parents=True, exist_ok=True)
    PLIST.parent.mkdir(parents=True, exist_ok=True)
    worker = BASE / 'worker.py'
    if Path(__file__).resolve() != worker.resolve():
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
    for command in (*ACTIONS, 'watch', 'status', 'cancel', 'poll', 'tick', 'uninstall'):
        sub = commands.add_parser(command)
        if command == 'watch':
            sub.add_argument('targets', nargs='+', help='specific enrolled aliases to update')
        if command == 'install':
            sub.add_argument('target', nargs='?', help='Mac-approved name or all; default: owner only')
    commands.add_parser('enroll').add_argument('names', nargs='+', help='owner first, then guests')
    install = commands.add_parser('setup')
    for key in ('host', 'team', 'bundle', 'device', 'simulator'):
        install.add_argument('--' + key, required=True)
    args = parser.parse_args()
    if args.command == 'watch':
        print(watch(database(), args.targets))
    elif args.command == 'enroll':
        enroll(args.names)
    elif args.command == 'setup':
        setup(args)
    elif args.command == 'uninstall':
        unload()
    elif args.command == 'tick':
        tick()
    else:
        report = json.loads(sys.stdin.buffer.read(32768)) if args.command == 'poll' else None
        command = args.command
        if command == 'install' and args.target is not None:
            command += ':' + args.target
            if not named_install(command):
                parser.error('Invalid target alias')
        print(json.dumps(transaction(database(), command, report)))


if __name__ == '__main__':
    main()
