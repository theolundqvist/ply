"""One-time, interactive Mac setup. Not a task the Linux build queue can run."""
import argparse
import json
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from xml.parsers.expat import ExpatError


BASE = Path.home() / 'Library/Application Support/Ply'


def entitlements(app):
    # Recent codesign versions default to a human-readable representation.
    raw = subprocess.check_output(['codesign', '-d', '--entitlements', '-', '--xml', app])
    try:
        data = plistlib.loads(raw)
    except (plistlib.InvalidFileException, ExpatError, ValueError):
        data = None
    if not isinstance(data, dict):
        sys.exit('Could not read the signed app entitlements from codesign. Nothing installed.')
    return data


def save_bundle(path, config, bundle):
    if config['bundle'] == bundle:
        return
    if json.loads(path.read_text()) != config:
        sys.exit('Installed, but worker settings changed. Run again to save the bundle ID.')
    with tempfile.TemporaryDirectory(dir=path.parent) as temp:
        updated = Path(temp) / 'config.json'
        updated.write_text(json.dumps(dict(config, bundle=bundle)))
        updated.chmod(0o600)
        updated.replace(path)


def main():
    if sys.platform != 'darwin' or not sys.stdin.isatty():
        sys.exit('Run interactively in Terminal on your build Mac.')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle', help='Change the bundle ID for this install and future worker builds')
    args = parser.parse_args()
    path = BASE / 'iOS-worker/config.json'
    config = json.loads(path.read_text())
    bundle, team, device = (config[key] for key in ('bundle', 'team', 'device'))
    if args.bundle is not None:
        if not re.fullmatch(r'[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+', args.bundle) or len(args.bundle) > 255:
            parser.error('Invalid bundle identifier')
        if args.bundle != bundle:
            print(f'Change {bundle} to {args.bundle} for future builds on ALL enrolled phones?')
            print('This installs a separate app requiring pairing. Existing apps are not removed.')
        bundle = args.bundle
    if not (re.fullmatch(r'[\w][\w.-]+', bundle, re.ASCII) and re.fullmatch('[A-Z0-9]{10}', team)
            and re.fullmatch('[a-fA-F0-9-]{20,48}', device)):
        sys.exit('Invalid iOS worker configuration.')
    print(f'Allow Xcode to update signing for {bundle} (team {team}) and install Ply on …{device[-6:]}?')
    print('This also enables push signing for future Ply worker builds on this Mac.')
    if input('Type yes to continue: ').strip() != 'yes':
        sys.exit('Cancelled.')
    # Leave the worker checkout and its DerivedData alone during a build.
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        ios = root / 'ios'
        shutil.copytree(Path(__file__).resolve().parent, ios, ignore=shutil.ignore_patterns(
            '*.xcodeproj', 'DerivedData', 'Server.json', 'Generated', 'build', '.build'))
        subprocess.run([sys.executable, 'configure.py', '--push', config['host']], cwd=ios, check=True)
        project = ios / 'Ply.xcodeproj/project.pbxproj'
        settings = project.read_text()
        original = 'PRODUCT_BUNDLE_IDENTIFIER = com.ludvig.ply;'
        if original not in settings:
            sys.exit('Missing Ply app target.')
        project.write_text(settings.replace(original, f'PRODUCT_BUNDLE_IDENTIFIER = {bundle}; '
                                            f'DEVELOPMENT_TEAM = {team}; CODE_SIGN_STYLE = Automatic;'))
        derived = root / 'DerivedData'
        subprocess.run(['xcodebuild', '-quiet', '-project', 'Ply.xcodeproj', '-scheme', 'Ply',
                        '-configuration', 'Debug', '-derivedDataPath', derived, '-disableAutomaticPackageResolution',
                        '-allowProvisioningUpdates', '-destination', 'platform=iOS,id=' + device, 'build'],
                       cwd=ios, check=True)
        app = derived / 'Build/Products/Debug-iphoneos/Ply.app'
        signed = entitlements(app)
        if (signed.get('aps-environment') != 'development' or
                signed.get('com.apple.developer.team-identifier') != team or
                plistlib.loads((app / 'Info.plist').read_bytes())['CFBundleIdentifier'] != bundle):
            sys.exit('Missing or mismatched push signing. Nothing installed.')
        subprocess.run(['xcrun', 'devicectl', 'device', 'install', 'app', '--device', device, app], check=True)
        save_bundle(path, config, bundle)
        (BASE / 'Push.enabled').touch()
    print(f'Installed. Use the Apple Push Notification service SSL certificate for {bundle}.')


if __name__ == '__main__':
    main()
