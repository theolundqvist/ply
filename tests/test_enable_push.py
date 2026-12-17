import json
from pathlib import Path
import tempfile
import plistlib
import runpy
import subprocess
import unittest
from unittest.mock import patch

setup = runpy.run_path(str(Path(__file__).parents[1] / 'ios/enable-push.py'))
entitlements = setup['entitlements']


class PushSigning(unittest.TestCase):
    def test_explicitly_requests_machine_readable_entitlements(self):
        signed = {'aps-environment': 'development', 'com.apple.developer.team-identifier': 'ABC1234567'}
        with patch.object(subprocess, 'check_output', return_value=plistlib.dumps(signed)) as run:
            self.assertEqual(entitlements('Ply.app'), signed)
            run.assert_called_once_with(['codesign', '-d', '--entitlements', '-', '--xml', 'Ply.app'])

    def test_unreadable_or_unexpected_output_stops_install(self):
        for raw in (b'', b'[Dict]\n [Key] aps-environment', b'<?xml version="1.0"?><plist>', plistlib.dumps([])):
            with self.subTest(raw=raw), patch.object(subprocess, 'check_output', return_value=raw):
                with self.assertRaisesRegex(SystemExit, 'Nothing installed'):
                    entitlements('Ply.app')

    def test_bundle_change_preserves_enrollment_and_refuses_stale_config(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'config.json'
            original = {'bundle': 'com.example.old', 'devices': {'owner': 'a', 'guest': 'b'}}
            path.write_text(json.dumps(original))
            setup['save_bundle'](path, original, 'com.scape.ply')
            with self.assertRaises(SystemExit):
                setup['save_bundle'](path, original, 'com.example.stale')
            self.assertEqual(json.loads(path.read_text()), dict(original, bundle='com.scape.ply'))
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
