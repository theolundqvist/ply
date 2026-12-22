#!/usr/bin/env python3
"""One opt-in Mac per Ply host. Mac-approved tasks, diagnostics and file pickup via outbound SSH."""
import argparse
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import signal
import sqlite3
import stat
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


def project_action(action):
    if not isinstance(action, str):
        return None
    match = re.fullmatch(r'project:([a-z][a-z0-9-]{0,23}):([a-z][a-z0-9-]{0,23}):([a-f0-9]{32}):([a-f0-9]{40}|local)', action)
    if match and alias(match[1]) and alias(match[2]):
        return match.groups()
    return None


def project_profiles():
    path = BASE / 'projects.json'
    if not path.exists():
        return {}
    if path.stat().st_size > 262144:
        raise ValueError('Oversized project configuration')
    profiles = json.loads(path.read_text())
    if not isinstance(profiles, dict) or len(profiles) > 20:
        raise ValueError('Invalid project configuration')
    return profiles


def project_capabilities(profiles):
    return validate_projects({name: {'version': profile['version'], 'tasks': list(profile['tasks'])}
                              for name, profile in profiles.items()})


def validate_projects(projects):
    if not isinstance(projects, dict) or len(projects) > 20:
        raise ValueError('Invalid projects')
    for name, capability in projects.items():
        if (not alias(name) or not isinstance(capability, dict) or
                set(capability) != {'version', 'tasks'} or
                not isinstance(capability['version'], str) or
                not re.fullmatch('[a-f0-9]{32}', capability['version']) or
                not isinstance(capability['tasks'], list) or not 1 <= len(capability['tasks']) <= 10 or
                not all(map(alias, capability['tasks'])) or
                len(set(capability['tasks'])) != len(capability['tasks'])):
            raise ValueError('Invalid project capability')
    return projects


def project_allowed(action, projects):
    parsed = project_action(action)
    if not parsed:
        return False
    name, task, version, _ = parsed
    profile = projects.get(name, {})
    return profile.get('version') == version and task in profile.get('tasks', [])


def save_profiles(profiles):
    BASE.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = BASE / 'projects.json'
    with tempfile.NamedTemporaryFile(mode='w', dir=BASE, delete=False) as output:
        temporary = Path(output.name)
        json.dump(profiles, output)
        output.flush()
        os.fsync(output.fileno())
    temporary.replace(path)


def approve_project(args):
    if sys.platform != 'darwin':
        raise ValueError('Project approval must run locally on the Mac')
    if not alias(args.name):
        raise ValueError('Invalid project name')
    directory = Path(args.directory).expanduser().resolve(strict=True)
    if not directory.is_dir():
        raise ValueError('Project directory must be a directory')
    profiles = project_profiles()
    if args.name not in profiles and len(profiles) >= 20:
        raise ValueError('At most 20 projects may be approved')
    if not 1 <= len(args.task) <= 10:
        raise ValueError('Approve between 1 and 10 tasks')
    scripts = {}
    for name, source in args.task:
        if not alias(name) or name in scripts:
            raise ValueError('Invalid or duplicate task name')
        path = Path(source).expanduser().resolve(strict=True)
        if not path.is_file() or not 1 <= path.stat().st_size <= 1048576:
            raise ValueError('Task script must be a file of at most 1 MiB')
        scripts[name] = path.read_bytes()
    print('Approve project', args.name, 'in', directory)
    print('Tasks:', ', '.join(scripts))
    print('These reviewed scripts run as your Mac user. Any process running as the host user')
    print('can request these tasks and selected repository revisions;')
    print('building or testing those revisions executes repository code with your Mac permissions.')
    print('Review each script and its source/revision, signing and install behavior before approval.')
    if input('Approve these scripts and this trust boundary (type yes): ') != 'yes':
        return
    version = uuid.uuid4().hex
    root = BASE / 'projects' / args.name / version
    root.mkdir(parents=True, mode=0o700)
    tasks = {}
    for name, contents in scripts.items():
        path = root / (name + '.sh')
        path.write_bytes(contents)
        path.chmod(0o600)
        tasks[name] = {'script': str(path.resolve()), 'sha256': hashlib.sha256(contents).hexdigest()}
    profiles[args.name] = dict(version=version, cwd=str(directory), path=os.environ.get('PATH', '/usr/bin:/bin'), tasks=tasks)
    save_profiles(profiles)
    print('Approved', args.name, version)


def revoke_project(name):
    if sys.platform != 'darwin':
        raise ValueError('Project revocation must run locally on the Mac')
    if not alias(name):
        raise ValueError('Invalid project name')
    profiles = project_profiles()
    profiles.pop(name, None)
    save_profiles(profiles)
    print('Revoked', name, '(an already running task is not interrupted)')


def run_project(action):
    profiles = project_profiles()
    if not project_allowed(action, project_capabilities(profiles)):
        raise ValueError('Project approval is no longer valid')
    name, task, version, revision = project_action(action)
    profile = profiles[name]
    approved = profile['tasks'][task]
    root = BASE / 'projects' / name / version
    script = Path(approved['script'])
    if not script.is_absolute() or script.resolve() != (root / (task + '.sh')).resolve():
        raise ValueError('Invalid approved script location')
    contents = script.read_bytes()
    if len(contents) > 1048576 or hashlib.sha256(contents).hexdigest() != approved['sha256']:
        raise ValueError('Approved script has changed')
    cwd = Path(profile['cwd'])
    if not cwd.is_absolute() or not cwd.is_dir() or not isinstance(profile['path'], str):
        raise ValueError('Invalid project execution configuration')
    task_root = BASE / 'projects' / name / 'cache'
    task_root.mkdir(parents=True, exist_ok=True, mode=0o700)
    env = {key: os.environ[key] for key in ('HOME', 'USER', 'LOGNAME', 'TMPDIR', 'LANG') if key in os.environ}
    env.update(PATH=profile['path'], GIT_TERMINAL_PROMPT='0',
               PLY_SOURCE_SHA='' if revision == 'local' else revision,
               PLY_TASK_ROOT=str(task_root), PLY_MAC_CONFIG=str(BASE / 'config.json'), PLY_TASK_NAME=task)
    # Snapshot verified bytes so source changes and task stdin cannot alter execution.
    with tempfile.TemporaryDirectory(dir=root) as temporary, (root / 'build.log').open('wb') as log:
        snapshot = Path(temporary) / 'task.sh'
        snapshot.write_bytes(contents)
        snapshot.chmod(0o600)
        process = subprocess.Popen(['/bin/bash', str(snapshot)], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = process.wait(timeout=42 * 60)
            if code:
                raise subprocess.CalledProcessError(code, ['/bin/bash'])
        finally:
            # Clean up descendants too, including children left after a successful parent exit.
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            else:
                time.sleep(0.2)
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            process.wait()
    return 'Project task succeeded: ' + name + '/' + task + ' (' + revision + ')'


# Additional read access is independent of task approval. Only the Mac can grant it.
ACCESS = ('diagnostics', 'files', 'scape-errors')
SHARE = Path.home() / 'Ply Share'
FILE_LIMIT = 16 * 1024 * 1024


def access_action(action):
    if not isinstance(action, str):
        return None
    match = re.fullmatch(r'access:([a-f0-9]{32}):(electron|ios|files|get)(?::([^:]+))?', action)
    if not match:
        return None
    version, kind, name = match.groups()
    if (kind == 'get' and not share_name(name)) or (kind != 'get' and name is not None):
        return None
    return version, kind, name


def validate_access(policy):
    if policy is None:
        return None
    if (not isinstance(policy, dict) or set(policy) != {'version', 'scopes'} or
            not isinstance(policy['version'], str) or not re.fullmatch('[a-f0-9]{32}', policy['version']) or
            not isinstance(policy['scopes'], list) or not 1 <= len(policy['scopes']) <= len(ACCESS) or
            any(scope not in ACCESS for scope in policy['scopes']) or
            len(set(policy['scopes'])) != len(policy['scopes'])):
        raise ValueError('Invalid Mac access capabilities')
    return policy


def access_allowed(action, policy):
    parsed = access_action(action)
    if not parsed or not policy or parsed[0] != policy['version']:
        return False
    return ('files' if parsed[1] in ('files', 'get') else 'diagnostics') in policy['scopes']


def access_grant(config):
    try:
        grant = json.loads((BASE / 'access.json').read_text())
    except FileNotFoundError:
        return {}
    if grant['host'] != config.get('host'):
        return {}
    validate_access(grant['policy'])
    return grant


def atomic_write(path, data):
    with tempfile.TemporaryDirectory(dir=path.parent) as directory:
        tmp = Path(directory) / 'new'
        with tmp.open('xb') as output:
            os.fchmod(output.fileno(), 0o600)
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        tmp.replace(path)


def revoked(report):
    return dict(id=report['id'], state='failed', result='Mac access revoked')


def configure_access(scopes):
    if sys.platform != 'darwin':
        raise ValueError('Configure access locally in Mac Terminal')
    path = BASE / 'access.json'
    pending = BASE / 'result.json'
    if not scopes:
        # Don't wait behind a long Xcode build. A busy tick checks the grant again before sending.
        path.unlink(missing_ok=True)
        with worker_lock(required=False) as idle:
            if idle and pending.exists():
                report = json.loads(pending.read_text())
                if 'access_version' in report:
                    atomic_write(pending, json.dumps(revoked(report)).encode())
        print('Optional access disabled. Approved builds and transfers already in flight are unaffected.')
        return
    with worker_lock():
        if pending.exists():
            raise ValueError('Wait for the pending result before changing access')
        config = json.loads((BASE / 'config.json').read_text())
        host = config['host']
        policy = validate_access({'version': uuid.uuid4().hex, 'scopes': scopes})
        grant = {'host': host, 'policy': policy}
        installed = BASE / 'worker.py'
        if not installed.is_file() or not PLIST.is_file():
            raise ValueError('Set up the Mac worker first')
        status = json.loads(subprocess.check_output([*SSH, host, '~/.local/bin/ply-mac status'], timeout=15))
        if 'access' not in status:
            raise ValueError('Upgrade ply-mac on the Linux host first')
        if (status.get('job') or {}).get('state') in ('running', 'queued'):
            raise ValueError('Wait for the current job before changing access')
        print(f'Update the worker and replace optional access for {host}. All processes as that Linux user,')
        print('including agents, can request these items without more prompts and keep copies:')
        if 'diagnostics' in scopes:
            print('• Your Electron processes, work folders and parent names; Xcode and phone/simulator availability.')
        if 'scape-errors' in scopes:
            grant['scape'] = project_profiles().get('scape', {}).get('version')
            if not grant['scape']:
                raise ValueError('Approve the Scape project first or omit scape-errors')
            print('• Selected Scape build errors, which may contain source filenames or project details.')
        if 'files' in scopes:
            print(f'• Names and contents of files placed directly in {SHARE} (16 MiB per file, no links).')
        print('No new shell access. Existing approvals, including running project code as you, stay in place.')
        if input('Enable these permissions (type yes): ').strip() != 'yes':
            print('Cancelled.')
            return
        if 'files' in scopes:
            SHARE.mkdir(mode=0o700, exist_ok=True)
            with share_directory() as fd:
                directory = os.fstat(fd)
                grant['share'] = [directory.st_dev, directory.st_ino]
        # launchd starts a fresh Python process at this exact path on every tick.
        atomic_write(installed, Path(__file__).read_bytes())
        atomic_write(path, json.dumps(grant).encode())
        print('Enabled. The Mac will check in within 30 seconds. To disable optional access:')
        print('python3 "$HOME/Library/Application Support/Ply/iOS-worker/worker.py" disable')


def share_name(name):
    return (isinstance(name, str) and name.isprintable() and name == name.strip() and
            not name.startswith('.') and not any(c in name for c in '/:\\') and
            0 < len(name.encode('utf-8')) <= 255)


@contextmanager
def share_directory(identity=None):
    fd = os.open(SHARE, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if (info.st_uid != os.getuid() or info.st_mode & 0o022 or
                (identity is not None and [info.st_dev, info.st_ino] != identity)):
            raise ValueError('Invalid or replaced Mac share directory')
        yield fd
    finally:
        os.close(fd)


def shared_file(info):
    return (stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid() and
            info.st_nlink == 1 and info.st_size <= FILE_LIMIT)


def list_share(fd):
    result = {'files': [], 'truncated': False}
    with os.scandir(fd) as entries:
        for count, entry in enumerate(entries):
            if count >= 1024:
                result['truncated'] = True
                break
            if not share_name(entry.name):
                continue
            try:
                info = entry.stat(follow_symlinks=False)
            except OSError:
                continue
            if not shared_file(info):
                continue
            result['files'].append({'name': entry.name, 'bytes': info.st_size})
            if len(json.dumps(result)) > 4000:
                result['files'].pop()
                result['truncated'] = True
                break
    return json.dumps(result)


def read_share(fd, name):
    if not share_name(name):
        raise ValueError('Expected one visible filename')
    # Reject devices and FIFOs before opening. Recheck the opened descriptor after a possible swap.
    if not shared_file(os.stat(name, dir_fd=fd, follow_symlinks=False)):
        raise ValueError('Not a shared file')
    source = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
    with os.fdopen(source, 'rb') as f:
        before = os.fstat(source)
        if not shared_file(before):
            raise ValueError('Not a shared file')
        data = f.read(FILE_LIMIT + 1)
        after = os.fstat(source)
        if (len(data) != before.st_size or not shared_file(after) or
                before.st_ctime_ns != after.st_ctime_ns or before.st_mtime_ns != after.st_mtime_ns):
            raise ValueError('File changed during transfer')
    return data


def perform_access(config, job):
    grant = access_grant(config)
    if not access_allowed(job['action'], grant.get('policy')):
        raise ValueError('Mac access is no longer approved')
    version, kind, name = access_action(job['action'])
    if kind in ('electron', 'ios'):
        result = diagnose(kind, config)
    else:
        with share_directory(grant['share']) as fd:
            if kind == 'files':
                result = list_share(fd)
            else:
                data = read_share(fd, name)
                # No server-controlled command arguments. Binary data never enters the JSON result queue.
                if not access_allowed(job['action'], access_grant(config).get('policy')):
                    return revoked(job)
                header = f"{job['id']} {len(data)}\n".encode()
                subprocess.run([*SSH, config['host'], '~/.local/bin/ply-mac receive'], input=header + data,
                               stdout=subprocess.DEVNULL, check=True, timeout=90)
                result = 'File transferred'
    return dict(id=job['id'], state='ok', result=result, access_version=version)


def _diagnostic_output(*args):
    # Never relay stderr, command failures or unbounded process/device listings.
    try:
        with tempfile.TemporaryFile() as output:
            subprocess.run(args, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.DEVNULL,
                           check=True, timeout=8)
            output.seek(0)
            data = output.read(1048577)
            if len(data) <= 1048576:
                return data.decode('utf-8', 'replace')
    except (OSError, subprocess.SubprocessError):
        pass
    return None


def _electron_cwds(uid, pids):
    # Check owner and executable again in case a PID changed after ps. NUL fields
    # keep newlines in filenames from being interpreted as another process.
    raw = _diagnostic_output('/usr/sbin/lsof', '-nP', '-a', '-u', uid, '-p', ','.join(pids),
                             '-d', 'cwd', '-F0pcun')
    home = str(Path.home())
    paths, fields = {}, {}
    for field in (raw or '').split('\0'):
        field = field.lstrip('\n')
        if field.startswith('p'):
            fields = {}
        fields[field[:1]] = field[1:]
        if (field.startswith('n/') and fields.get('p') in pids and fields.get('u') == uid
                and fields.get('c') == 'Electron' and field.isprintable()):
            path = field[1:]
            if path == home or path.startswith(home + '/'):
                path = '~' + path[len(home):]
            paths[fields['p']] = path if len(path) <= 512 else '…' + path[-511:]
    return paths


def _electron_diagnostic():
    # Darwin ucomm is the short kernel process name, not argv or a command line.
    uid = str(os.getuid())
    raw = _diagnostic_output('/bin/ps', '-x', '-U', uid, '-o', 'uid=,pid=,ppid=,etime=,ucomm=')
    if raw is None:
        return {'processes': None}
    table = {}
    for line in raw.split('\n'):
        row = re.fullmatch(r'\s*([0-9]+)\s+([1-9][0-9]{0,6})\s+([0-9]{1,7})\s+([0-9:-]{4,16})\s+(.{1,64})', line)
        if row and row[1] == uid and row[5].isprintable():
            table[row[2]] = (row[3], row[4], row[5].rstrip())
    mains = [pid for pid, (_, _, name) in table.items() if name == 'Electron']
    pids = mains[:12]
    paths = _electron_cwds(uid, pids) if pids else {}
    processes = []
    for pid in pids:
        parent, uptime, _ = table[pid]
        launchers, seen = [], {pid}
        while parent in table and parent not in seen and len(launchers) < 8:
            seen.add(parent)
            launchers.append({'pid': int(parent), 'name': table[parent][2]})
            parent = table[parent][0]
        processes.append(dict(pid=int(pid), uptime=uptime, cwd=paths.get(pid), launchers=launchers))
    return {'processes': processes, 'truncated': len(mains) > len(pids)}


def _ios_diagnostic(config):
    version = _diagnostic_output('/usr/bin/xcodebuild', '-version')
    match = re.match(r'Xcode ([0-9]{1,3}(?:\.[0-9]{1,3}){0,2})(?:\n|$)', version or '')
    result = dict(xcode_version=match[1] if match else None, xcodegen=bool(shutil.which('xcodegen')),
                  git=bool(shutil.which('git')), devicectl=bool(_diagnostic_output('/usr/bin/xcrun', '--find', 'devicectl')))
    # xcdevice lists both physical and simulated devices with Xcode's availability
    # verdict. Compare identifiers locally; do not report names, IDs or errors.
    raw = _diagnostic_output('/usr/bin/xcrun', 'xcdevice', 'list', '--timeout', '5')
    try:
        devices = json.loads(raw or '')
    except (ValueError, RecursionError):
        devices = None
    for name, key, platform in [('owner', 'device', 'iphoneos'), ('simulator', 'simulator', 'iphonesimulator')]:
        target = config.get(key)
        configured = isinstance(target, str) and bool(target)
        available = None
        if configured and isinstance(devices, list):
            available = any(isinstance(row, dict) and row.get('platform') == 'com.apple.platform.' + platform
                            and row.get('available') is True and isinstance(row.get('identifier'), str)
                            and row['identifier'].lower() == target.lower() for row in devices)
        result[name + '_configured'] = configured
        result[name + '_available'] = available
    return result


def diagnose(kind, config):
    if sys.platform != 'darwin' or kind not in ('electron', 'ios'):
        raise ValueError('Invalid Mac diagnostic')
    report = _electron_diagnostic() if kind == 'electron' else _ios_diagnostic(config)
    # Preserve whole JSON records, including for non-ASCII working directories.
    while True:
        encoded = json.dumps(report, ensure_ascii=False, separators=(',', ':'))
        if len(encoded.encode('utf-8')) <= 4096:
            return encoded
        report['processes'].pop()
        report['truncated'] = True


@contextmanager
def _scape_open(path, directory=None, flags=0):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | flags, dir_fd=directory)
    try:
        yield fd
    finally:
        os.close(fd)


def _scape_tail(path, directory=None):
    with _scape_open(path, directory) as fd:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            return []
        start = max(0, info.st_size - 262144)
        data = os.pread(fd, info.st_size - start, start)
        # Require a complete wrapper footer. Ignore partial compiler lines.
        if directory is None and not data.endswith(b'\n'):
            return []
        return data.decode(errors='replace').split('\n')[1 if start else 0:-1]


def _scape_xcode_errors(lines):
    # The opt-in covers source basenames and coordinates, not raw diagnostic text.
    categories = {
        'no such module': 'no such module', 'missing required module': 'missing required module',
        'cannot find ': 'name or type not found', 'has no member': 'missing member',
        'cannot convert value': 'type mismatch', 'missing argument': 'missing argument',
        'does not conform': 'protocol conformance', 'file not found': 'file not found',
        'build input file cannot be found': 'missing build input',
        'could not resolve package dependencies': 'package resolution failed',
        'no profiles for': 'missing provisioning profile', 'provisioning profile': 'provisioning profile',
        'signing for': 'target signing', 'signing certificate': 'signing certificate',
        'phasescriptexecution failed': 'build script failed', 'linker command failed': 'linker failed',
        'no space left on device': 'disk full',
    }
    errors = []
    for line in lines:
        if len(line) > 4096 or 'error: ' not in line:
            continue
        match = re.fullmatch(r'(?:(?:(.*\.(?:swift|mm?|c|cpp|h)):([0-9]{1,6}):([0-9]{1,5})|'
                             r'.*\.xcodeproj|clang|xcodebuild|ld): )?(?:fatal )?error: (.+)', line)
        if not match:
            continue
        source, row, column, message = match.groups()
        message = message.lower()
        reason = next((category for text, category in categories.items() if text in message), None)
        if reason or row:
            where = ''
            if source:
                name = source.rpartition('/')[2]
                if (len(name) > 48 or not re.fullmatch(r'(?:[A-Z][a-z]+){1,8}\.[a-z]+', name)
                        or re.search('secret|token|key|password|credential|private|udid', name, re.I)):
                    where = f' at line {row}:{column}'
                else:
                    where = f' at {name}:{row}:{column}'
            detail = 'Xcode error' + where + ': ' + (reason or 'compilation failed')
            if detail not in errors:
                errors.append(detail)
                if len(errors) == 6:
                    break
    return errors


def scape_errors(log: Path, cache: Path, revision: str) -> str:
    # Emit known prefixes, never the input line (e.g. the branch name is private).
    reasons = (
        'Request a full, lowercase 40-character commit SHA', 'Missing absolute task cache directory',
        'Missing Mac worker configuration', 'PR preview configuration is simulator-only',
        *('Missing ' + tool for tool in ('git', 'python3', 'node', 'bun', 'xcodebuild', 'xcrun', 'codesign')),
        'Configure Node.js 22 locally before retrying', 'Enroll the Scape checkout root',
        'Origin must be the fixed scape-app/scape GitHub repository', 'Checkout is detached',
        'Another Scape task is active', 'Tracked local edits found', 'Checkout changed during this task',
        'enroll an owner phone locally', 'This checkout has no ScapeMobile Xcode project',
        'configure the existing Scape signing team locally in Xcode', 'Could not fetch requested SHA',
        'Requested SHA is not a commit', 'Requested SHA is not a forward update',
        'Checkout changed while preparing the build', 'Fast-forward refused',
        'Provisioned SQLite dependencies are missing', 'Provisioned Hermes is missing',
        'Owner phone unavailable; connect, trust and unlock it on the Mac',
        'Built app is not com.scape.app.dev', 'App signature verification failed',
        'Built app signing team differs from the original local Scape team',
        'Installation did not confirm success',
    )
    try:
        lines = _scape_tail(log)
    except OSError:
        return ''
    stop = 'Scape Dev stopped; inspect Mac logs: '
    marker = lines.pop().removeprefix(stop) if lines and lines[-1].startswith(stop) else ''
    if not lines or not lines[-1].startswith('Scape Dev: '):
        return ''
    failure = lines[-1].removeprefix('Scape Dev: ')
    if failure != 'Build failed; inspect build.log on the Mac. Signing and dependencies were not changed.':
        return next(('Scape Dev: ' + reason for reason in reasons if failure.startswith(reason)), '')

    summary = ['Scape Dev: Build failed']
    # No glob or latest-run fallback: a retry can have the same SHA as an older build.
    run = marker.removeprefix(str(cache) + '/')
    if (marker == run or not cache.is_absolute() or not re.fullmatch('[a-f0-9]{40}', revision) or
            not re.fullmatch(r'scape-' + revision + r'\.[A-Za-z0-9]{6}', run)):
        return summary[0]
    try:
        with _scape_open(cache, flags=os.O_DIRECTORY) as cache_fd, \
             _scape_open(run, cache_fd, os.O_DIRECTORY) as run_fd:
            summary.extend(_scape_xcode_errors(_scape_tail('build.log', run_fd)))
    except OSError:
        pass
    return '\n'.join(summary)


# The Linux requester owns the destination. The Mac only supplies an ID and bytes.
def download_path(job_id):
    return HOST_DIR / ('download-' + job_id)


def receive_file(db, stream):
    header = re.fullmatch(rb'([a-f0-9]{32}) ([0-9]{1,8})\n', stream.readline(64))
    if not header or int(header[2]) > FILE_LIMIT:
        raise ValueError('Invalid file transfer')
    job_id, size = header[1].decode(), int(header[2])
    data = stream.read(size + 1)
    if len(data) != size:
        raise ValueError('Incomplete or oversized file')
    with db:
        db.execute('BEGIN IMMEDIATE')
        job = db.execute("SELECT action FROM jobs WHERE id=? AND state='running' AND started>=?",
                         (job_id, now() - 150)).fetchone()
        parsed = access_action(job['action']) if job else None
        if not parsed or parsed[1] != 'get':
            raise ValueError('No matching active download')
        # The waiting client made this private directory before enqueue. Never recreate it on a late upload.
        with (download_path(job_id) / 'data').open('xb') as f:
            f.write(data)
        db.execute("UPDATE jobs SET state='ok',result=?,finished=? WHERE id=?",
                   (f'Received {size} bytes', now(), job_id))


def wait_for_job(db, job_id, timeout):
    if not re.fullmatch('[a-f0-9]{32}', job_id):
        raise ValueError('Expected a 32-character job ID')
    deadline = time.monotonic() + timeout
    while True:
        transaction(db, 'status')
        row = db.execute('SELECT * FROM jobs WHERE id=?', (job_id,)).fetchone()
        if not row:
            raise ValueError('Unknown job or no longer in recent history')
        if row['state'] not in ('running', 'queued'):
            return dict(row)
        if time.monotonic() >= deadline:
            raise ValueError(f'Timed out waiting for {job_id}; check ply-mac status before retrying')
        time.sleep(1)


def request_access(db, kind, name=None, output=None):
    status = transaction(db, 'status')
    policy = status['access']
    if kind == 'get' and not share_name(name):
        raise ValueError('Use one visible filename from ply-mac files, not a path')
    action = f"access:{policy['version']}:{kind}" if policy else ''
    if name is not None:
        action += ':' + name
    if not access_allowed(action, policy):
        raise ValueError('Not enabled on this Mac. Check ply-mac status and local worker permissions.')
    if status['last_seen_seconds_ago'] is None or status['last_seen_seconds_ago'] > 120:
        raise ValueError('Mac worker offline or busy; check ply-mac status')
    if output is not None and (not output.parent.is_dir() or os.path.lexists(output)):
        raise ValueError('Choose a new Linux path in an existing directory')
    job_id = uuid.uuid4().hex
    if output is not None:
        download_path(job_id).mkdir(mode=0o700)
    try:
        transaction(db, action, request_id=job_id)
        row = wait_for_job(db, job_id, 245)
        if row['state'] != 'ok':
            raise ValueError(row['result'] or 'Mac request ' + row['state'])
        if output is not None:
            # Publish atomically, on the destination filesystem, without replacing an existing path.
            with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
                ready = Path(tmp) / 'file'
                shutil.copyfile(download_path(job_id) / 'data', ready)
                ready.chmod(0o600)
                os.link(ready, output)
            return {'path': str(output), 'bytes': output.stat().st_size}
        return json.loads(row['result'])
    finally:
        if output is not None:
            shutil.rmtree(download_path(job_id), ignore_errors=True)


def print_job(db, job_id):
    job = wait_for_job(db, job_id, 6400)
    print(json.dumps(job))
    if job['state'] != 'ok':
        raise SystemExit(1)


def submit(db, action, wait):
    status = transaction(db, action)
    if not wait:
        print(json.dumps(status))
        return
    job_id = status['job']['id']
    print('Queued ' + job_id, file=sys.stderr, flush=True)
    print_job(db, job_id)


def now():
    return int(time.time())


def database():
    HOST_DIR.mkdir(parents=True, exist_ok=True, mode=0o700)
    db = sqlite3.connect(HOST_DIR / 'ios.db', timeout=5)
    db.row_factory = sqlite3.Row
    db.executescript('''
        CREATE TABLE IF NOT EXISTS watch (name TEXT PRIMARY KEY, version TEXT, job TEXT, attempts INTEGER);
        CREATE TABLE IF NOT EXISTS targets (name TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS projects (name TEXT PRIMARY KEY, capability TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS worker (id INTEGER PRIMARY KEY, seen INTEGER);
        CREATE TABLE IF NOT EXISTS capabilities (id INTEGER PRIMARY KEY, report TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, action TEXT, state TEXT,
            created INTEGER, started INTEGER, finished INTEGER, result TEXT);
    ''')
    return db


def enqueue(db, command, t, request_id=None):
    job = request_id or uuid.uuid4().hex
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


def transaction(db, command, report=None, request_id=None):
    if command == 'poll':
        # Remove private staging abandoned by a killed download client.
        for path in HOST_DIR.glob('download-*'):
            if re.fullmatch('download-[a-f0-9]{32}', path.name):
                try:
                    if now() - path.lstat().st_mtime > 600:
                        shutil.rmtree(path, ignore_errors=True)
                except FileNotFoundError:
                    pass
    with db:
        db.execute('BEGIN IMMEDIATE')
        t = now()
        # Never retry an ambiguous install. Requeue explicitly after checking the phone.
        db.execute("UPDATE jobs SET state='expired', finished=? WHERE "
                   "(state='queued' AND created<?) OR (state='running' AND started<?)",
                   (t, t - 3600, t - 2700))
        db.execute("UPDATE jobs SET state='expired', finished=? WHERE action LIKE 'access:%' AND "
                   "((state='queued' AND created<?) OR (state='running' AND started<?))", (t, t - 90, t - 150))
        saved = db.execute('SELECT report FROM capabilities WHERE id=1').fetchone()
        caps = json.loads(saved[0]) if saved else {}
        names = [row[0] for row in db.execute('SELECT name FROM targets ORDER BY name')]
        projects = {row[0]: json.loads(row[1]) for row in db.execute('SELECT name, capability FROM projects')}
        if command in ACTIONS or named_install(command) or project_action(command) or access_action(command):
            if (command in ACTIONS or named_install(command)) and caps.get('ios_enabled') is False:
                raise ValueError('Ply iOS tasks are not configured on this Mac')
            if access_action(command) and not access_allowed(command, caps.get('access')):
                raise ValueError('This request has not been approved by the Mac')
            if project_action(command) and not project_allowed(command, projects):
                raise ValueError('Project task is not approved by the Mac')
            if named_install(command) and (not names or command[8:] not in [*names, 'all']):
                raise ValueError('Not enrolled. Check ply-mac status and enroll on the Mac first.')
            if db.execute("SELECT 1 FROM jobs WHERE state IN ('queued','running')").fetchone():
                raise ValueError('Another task is pending. Check ply-mac status.')
            enqueue(db, command, t, request_id)
        elif command == 'cancel':
            db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE state='queued'", (t,))
        elif command == 'poll':
            db.execute('INSERT OR REPLACE INTO worker VALUES(1,?)', (t,))
            if report is not None and not isinstance(report, dict):
                raise ValueError('Invalid poll report')
            if report is None or 'targets' in report or 'projects' in report:
                if report is not None and set(report) - {'targets', 'projects', 'access', 'ios_enabled'}:
                    raise ValueError('Invalid capability report')
                policy = validate_access(report.get('access') if report else None)
                if report and 'ios_enabled' in report and not isinstance(report['ios_enabled'], bool):
                    raise ValueError('Invalid iOS capability')
                db.execute('INSERT OR REPLACE INTO capabilities VALUES(1,?)',
                           (json.dumps({'access': policy, 'ios_enabled': (report or {}).get('ios_enabled')}),))
                for queued in db.execute("SELECT id, action FROM jobs WHERE state='queued' AND action LIKE 'access:%'").fetchall():
                    if not access_allowed(queued['action'], policy):
                        db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE id=?", (t, queued['id']))
                advertised = validate_projects({} if report is None else report.get('projects', {}))
                db.execute('DELETE FROM projects')
                db.executemany('INSERT INTO projects VALUES(?,?)', [(n, json.dumps(c)) for n, c in advertised.items()])
                for queued in db.execute("SELECT id, action FROM jobs WHERE state='queued' AND action LIKE 'project:%'").fetchall():
                    if not project_allowed(queued['action'], advertised):
                        db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE id=?", (t, queued['id']))
                offered = [] if report is None else report.get('targets', [])
                if not isinstance(offered, list) or len(offered) > 10 or not all(map(alias, offered)):
                    raise ValueError('Invalid target names')
                if sorted(offered) != names:
                    db.execute('DELETE FROM targets')
                    db.executemany('INSERT INTO targets VALUES(?)', [(n,) for n in offered])
                    # Do not expand an already queued install to newly enrolled phones.
                    db.execute("UPDATE jobs SET state='cancelled', finished=? WHERE state='queued' AND action LIKE 'install:%'", (t,))
            else:
                if (set(report) != {'id', 'state', 'result'} or
                        not isinstance(report['id'], str) or not re.fullmatch('[a-f0-9]{32}', report['id']) or
                        report['state'] not in ('failed', 'ok') or not isinstance(report['result'], str)):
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
        return {'projects': projects, 'targets': names, 'last_auto_install': watched,
                'access': caps.get('access'), 'ios_enabled': caps.get('ios_enabled'),
                'last_seen_seconds_ago': t - seen[0] if seen else None, 'job': dict(last) if last else None}


def exchange(host, report=None):
    result = subprocess.run([*SSH, host, '~/.local/bin/ply-mac poll'],
                            input=json.dumps(report).encode(), stdout=subprocess.PIPE,
                            timeout=25, check=True)
    if len(result.stdout) > 2048:
        raise ValueError('Oversized job')
    return json.loads(result.stdout)


def validate(job):
    if (not isinstance(job, dict) or set(job) != {'action', 'id'} or
            (job['action'] not in ACTIONS and not named_install(job['action']) and not project_action(job['action'])
             and not access_action(job['action'])) or
            not isinstance(job['id'], str) or not re.fullmatch('[a-f0-9]{32}', job['id'])):
        raise ValueError('Invalid Mac worker job')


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
    if access_action(job['action']):
        try:
            return perform_access(config, job)
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
            if isinstance(error, FileNotFoundError):
                message = 'Shared file or folder not found; check ply-mac files'
            elif isinstance(error, PermissionError):
                message = 'macOS denied access'
            else:
                message = 'Mac request failed: ' + type(error).__name__
            return dict(id=job['id'], state='failed', result=message)
    if project_action(job['action']):
        try:
            return dict(id=job['id'], state='ok', result=run_project(job['action']))
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
            reply = dict(id=job['id'], state='failed', result='Project task failed: ' + type(error).__name__)
            name, task, version, revision = project_action(job['action'])
            if name == 'scape' and task in ('build', 'install') and isinstance(error, subprocess.CalledProcessError):
                grant = access_grant(config)
                if grant.get('scape') == version and 'scape-errors' in grant['policy']['scopes']:
                    root = BASE / 'projects' / name
                    summary = scape_errors(root / version / 'build.log', root / 'cache', revision)
                    if summary:
                        reply.update(result=reply['result'] + ': ' + summary, access_version=grant['policy']['version'])
            return reply
    if config.get('ios_enabled') is False:
        return dict(id=job['id'], state='failed', result='Ply iOS tasks are not configured on this Mac')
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


@contextmanager
def worker_lock(required=True):
    BASE.mkdir(parents=True, exist_ok=True, mode=0o700)
    with (BASE / 'worker.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            if not required:
                yield False
                return
            raise ValueError('Mac worker is busy; wait before changing or polling it') from None
        try:
            yield True
        finally:
            fcntl.flock(lock, fcntl.LOCK_UN)


def tick():
    with worker_lock():
        return tick_locked()


def tick_locked():
    config = json.loads((BASE / 'config.json').read_text())
    pending = BASE / 'result.json'
    if not pending.exists():
        names = list(config.get('devices', {}))
        projects = project_capabilities(project_profiles())
        grant = access_grant(config)
        capabilities = {'targets': names, 'projects': projects}
        if config.get('report_capabilities') or grant:
            policy = grant.get('policy')
            if policy and grant.get('scape') != projects.get('scape', {}).get('version'):
                policy['scopes'] = [s for s in policy['scopes'] if s != 'scape-errors']
                if not policy['scopes']:
                    policy = None
            capabilities.update(ios_enabled=config.get('ios_enabled', True), access=policy)
        elif not (projects or names):
            capabilities = None  # Legacy Ply-only worker.
        job = exchange(config['host'], capabilities)
        if job == {}:
            return
        report = perform(config, job)
        atomic_write(pending, json.dumps(report).encode())
    report = json.loads(pending.read_text())
    version = report.pop('access_version', None)
    if version and version != access_grant(config).get('policy', {}).get('version'):
        report = revoked(report)
        atomic_write(pending, json.dumps(report).encode())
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
    if sys.platform != 'darwin':
        raise ValueError('Worker setup must run locally on the Mac')
    with worker_lock():
        return setup_locked(args, devices)


def setup_locked(args, devices=None):
    if sys.platform != 'darwin':
        raise ValueError('Worker setup must run locally on the Mac')
    if (BASE / 'result.json').exists():
        raise ValueError('Wait for the pending result to be acknowledged before changing the worker')
    config_file = BASE / 'config.json'
    config = json.loads(config_file.read_text()) if config_file.exists() else {}
    fields = ('team', 'bundle', 'device', 'simulator')
    supplied = {key: getattr(args, key, None) for key in fields}
    if any(supplied.values()) and not all(supplied.values()):
        raise ValueError('Supply all iOS fields or none')
    changed_host = config.get('host') != args.host
    config['host'] = args.host
    if all(supplied.values()):
        config.update(supplied)
    config['ios_enabled'] = all(config.get(key) for key in fields)
    patterns = [('host', r'[\w][\w.@:-]*')]
    if config['ios_enabled']:
        patterns += [('bundle', r'[\w][\w.-]+'), ('team', r'[A-Z0-9]{10}'),
                     ('device', r'[a-fA-F0-9-]{20,48}'), ('simulator', r'[a-fA-F0-9-]{36}')]
    for key, pattern in patterns:
        if not isinstance(config[key], str) or not re.fullmatch(pattern, config[key], re.ASCII):
            raise ValueError('Invalid ' + key)
    if devices is not None:
        config['devices'] = devices
    if config['ios_enabled'] and not shutil.which('xcodegen'):
        raise ValueError('Install XcodeGen first')
    status = json.loads(subprocess.check_output([*SSH, args.host, '~/.local/bin/ply-mac status'], timeout=15))
    config['report_capabilities'] = 'access' in status
    keep_grant = not changed_host and (BASE / 'access.json').exists()
    if (devices and 'targets' not in status) or (keep_grant and not config['report_capabilities']):
        raise ValueError('Update ply-mac on the host first')
    if (status.get('job') or {}).get('state') in ('running', 'queued'):
        raise ValueError('Wait for the current job before changing the worker')
    unload()
    BASE.mkdir(parents=True, exist_ok=True)
    PLIST.parent.mkdir(parents=True, exist_ok=True)
    worker = BASE / 'worker.py'
    if Path(__file__).resolve() != worker.resolve():
        atomic_write(worker, Path(__file__).read_bytes())
    if changed_host:
        (BASE / 'access.json').unlink(missing_ok=True)
    (BASE / 'config.json').write_text(json.dumps(config))
    with PLIST.open('wb') as f:
        plistlib.dump(dict(Label=LABEL, RunAtLoad=True, StartInterval=30, ProcessType='Background',
            ProgramArguments=[sys.executable, str(worker), 'tick'], StandardErrorPath=str(BASE / 'worker.log'),
            EnvironmentVariables={'PATH': '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin',
                                  'GIT_TERMINAL_PROMPT': '0'}), f)
    subprocess.run(['launchctl', 'bootstrap', 'gui/%d' % os.getuid(), PLIST], check=True)
    print('Mac task worker installed. Check the queue on the server with ply-mac status.')


def upgrade():
    if sys.platform != 'darwin':
        raise ValueError('Worker upgrade must run locally on the Mac')
    config = json.loads((BASE / 'config.json').read_text())
    setup(argparse.Namespace(**config), config.get('devices'))


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    for command in (*ACTIONS, 'watch', 'status', 'cancel', 'poll', 'tick', 'uninstall', 'upgrade'):
        sub = commands.add_parser(command)
        if command == 'watch':
            sub.add_argument('targets', nargs='+', help='specific enrolled aliases to update')
        if command == 'install':
            sub.add_argument('target', nargs='?', help='Mac-approved name or all; default: owner only')
        if command in ACTIONS:
            sub.add_argument('--wait', action='store_true', help='wait for this exact task and exit nonzero on failure')
    commands.add_parser('wait', help='wait for one existing job').add_argument('id')
    commands.add_parser('enable', help='Mac: update installed worker and replace optional access').add_argument(
        'scopes', nargs='+', choices=ACCESS)
    commands.add_parser('disable', help='Mac: revoke optional access without affecting approved tasks')
    commands.add_parser('diagnose', help='ask Mac for a fixed report').add_argument('kind', choices=('electron', 'ios'))
    commands.add_parser('files', help='list available files in the Mac share')
    get = commands.add_parser('get', help='copy a shared file to a new Linux path')
    get.add_argument('name')
    get.add_argument('output', type=Path)
    commands.add_parser('receive', help='internal SSH file transfer')
    project = commands.add_parser('approve-project')
    project.add_argument('name')
    project.add_argument('--directory', required=True)
    project.add_argument('--task', nargs=2, action='append', required=True, metavar=('TASK', 'SCRIPT'))
    commands.add_parser('revoke-project').add_argument('name')
    run = commands.add_parser('run')
    run.add_argument('project')
    run.add_argument('task')
    run.add_argument('--sha', default='local')
    run.add_argument('--wait', action='store_true', help='wait for this exact task and exit nonzero on failure')
    commands.add_parser('enroll').add_argument('names', nargs='+', help='owner first, then guests')
    install = commands.add_parser('setup')
    for key in ('host', 'team', 'bundle', 'device', 'simulator'):
        install.add_argument('--' + key, required=key == 'host')
    args = parser.parse_args()
    if args.command in ('enable', 'disable'):
        configure_access(args.scopes if args.command == 'enable' else [])
    elif args.command == 'receive':
        receive_file(database(), sys.stdin.buffer)
    elif args.command == 'wait':
        print_job(database(), args.id)
    elif args.command in ('diagnose', 'files', 'get'):
        print(json.dumps(request_access(database(), getattr(args, 'kind', args.command),
                                        getattr(args, 'name', None), getattr(args, 'output', None))))
    elif args.command == 'approve-project':
        approve_project(args)
    elif args.command == 'revoke-project':
        revoke_project(args.name)
    elif args.command == 'run':
        if not alias(args.project) or not alias(args.task) or not re.fullmatch('[a-f0-9]{40}|local', args.sha):
            parser.error('Invalid project, task or revision')
        db = database()
        capability = transaction(db, 'status')['projects'].get(args.project)
        if not capability or args.task not in capability['tasks']:
            parser.error('Project task is not approved by the Mac')
        action = ':'.join(('project', args.project, args.task, capability['version'], args.sha))
        submit(db, action, args.wait)
    elif args.command == 'watch':
        print(watch(database(), args.targets))
    elif args.command == 'enroll':
        enroll(args.names)
    elif args.command == 'setup':
        setup(args)
    elif args.command == 'upgrade':
        upgrade()
    elif args.command == 'uninstall':
        unload()
    elif args.command == 'tick':
        tick()
    else:
        report = None
        if args.command == 'poll':
            raw = sys.stdin.buffer.read(32769)
            if len(raw) > 32768:
                parser.error('Oversized poll report')
            report = json.loads(raw)
        command = args.command
        if command == 'install' and args.target is not None:
            command += ':' + args.target
            if not named_install(command):
                parser.error('Invalid target alias')
        if command in ACTIONS or named_install(command):
            submit(database(), command, args.wait)
        else:
            print(json.dumps(transaction(database(), command, report)))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        sys.exit(f'ply-mac: {error}')
