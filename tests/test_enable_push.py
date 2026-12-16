from pathlib import Path
import plistlib
import runpy
import subprocess
import unittest
from unittest.mock import patch

entitlements = runpy.run_path(str(Path(__file__).parents[1] / 'ios/enable-push.py'))['entitlements']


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
