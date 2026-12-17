"""Generate Xcode's project and optionally prefill the app from a trusted SSH alias."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess

root = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--push', action='store_true', help='Require a push-enabled signing profile')
parser.add_argument('alias', nargs='?', help='Existing SSH alias, e.g. my-linux-host')
args = parser.parse_args()
if args.alias:
    if args.alias.startswith('-'):
        parser.error('Expected an SSH alias')
    ssh = ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes']
    config = subprocess.check_output([*ssh, '-G', args.alias], text=True)
    fields = dict(line.split(' ', 1) for line in config.splitlines() if ' ' in line)
    host_key = subprocess.check_output(
        [*ssh, args.alias, 'cat /etc/ssh/ssh_host_ed25519_key.pub'], text=True
    ).strip()
    if not host_key.startswith('ssh-ed25519 '):
        parser.error('Expected an Ed25519 host public key')
    preset = dict(host=fields['hostname'], user=fields['user'], port=int(fields['port']), hostKey=host_key)
    (root / 'Ply/Server.json').write_text(json.dumps(preset))

# The worker uses pre-existing profiles and cannot request new capabilities.
marker = Path.home() / 'Library/Application Support/Ply/Push.enabled'
spec = 'project-push.yml' if args.push or marker.is_file() else 'project.yml'
subprocess.run(['xcodegen', 'generate', '--spec', spec], cwd=root, check=True)
packages = root / 'Ply.xcodeproj/project.xcworkspace/xcshareddata/swiftpm'
packages.mkdir(parents=True, exist_ok=True)
shutil.copyfile(root / 'Package.resolved', packages / 'Package.resolved')
