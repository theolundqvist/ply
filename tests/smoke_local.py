"""Exercise the local host CLI with a disposable home and no provider login."""

import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
import tempfile
import time


binary = Path(sys.argv[1]).resolve(strict=True)
# Keep both daemon and job Unix socket paths below Darwin's 104-byte limit.
with tempfile.TemporaryDirectory(dir="/tmp", prefix="ply-") as tmp:
    home = Path(tmp).resolve()
    root = home / ".ply-local"
    env = {"HOME": str(home), "PLY_HOME": str(root), "PATH": "/usr/bin:/bin",
           "PLY_TITLE_MODEL": "", "PLY_QUOTA": "0"}

    def ply(*args, stdin=None):
        return subprocess.check_output(
            [binary, *args], env=env, cwd=home, input=stdin, text=True, timeout=20
        )

    def bridge(op):
        reply = json.loads(ply("bridge", "--local", stdin=json.dumps({"op": op}) + "\n"))
        assert "ok" in reply, reply
        return reply["ok"]

    pid = bridge("local-daemon")["pid"]
    socket = root / "server.sock"
    if not socket.is_socket() or pid <= 1:
        raise RuntimeError("expected a private local daemon")
    try:
        hello = bridge("hello")
        assert hello["protocol"] == 1 and hello["cwd"] == str(home), hello
        assert root.stat().st_mode & 0o077 == 0
        for kind in ("run", "pty"):
            job = json.loads(ply("job", kind, "--no-wake", 'printf %s "$PLY_HOME"'))["id"]
            status = json.loads(ply("job", "wait", job))
            assert status["code"] == 0, status
            assert ply("job", "logs", job).strip() == str(root)

        # A title alone creates a chat without scheduling a model turn.
        env["PLY_AGENT"] = json.loads(ply("agent", "spawn", "--title", "Smoke"))["id"]
        batch = {"commands": [{"command": "ply where"}, {"command": "false | cat"}]}
        target, pipeline = json.loads(ply("shell", json.dumps(batch)))["results"]
        assert target["exit"] == 0 and pipeline["exit"] == 1, (target, pipeline)
        where = json.loads(target["stdout"])
        assert where["os"] == ("macos" if sys.platform == "darwin" else "linux"), where
        assert where["arch"] == platform.machine().replace("arm64", "aarch64"), where
        assert where["cwd"] == str(home), where
        if sys.platform == "darwin":
            # Drive a complete Mac-only agent turn, including provider selection,
            # native tool dispatch and follow-up. No credentials or network.
            omp = root / "bin/omp"
            omp.write_text(f"#!{sys.executable}\n" + r'''
import json, sys
if sys.argv[1:] == ["--version"]:
    print("omp/19.8.7")
    sys.exit(0)
assert sys.argv[1:] == ["auth-gateway", "stdio"]
print('{"ready":true}', flush=True)
for step, line in enumerate(sys.stdin):
    frame = json.loads(line)
    assert frame["path"] == "/v1/pi/stream" and not frame["body"]["stream"]
    context = frame["body"]["context"]
    assert "Bash runs here: This Mac" in context["systemPrompt"][0]
    if step == 0:
        part = dict(type="toolCall", name="shell", id="run",
                    arguments=dict(parallel=False, commands=[dict(command="ply where > location", timeout=4)]))
    elif step == 1:
        assert context["messages"][-1]["role"] == "toolResult"
        part = dict(type="text", text="<reply>\nready\n</reply>\n<stop/>")
    else:
        # Ply can request a private stop confirmation after a tool call.
        assert step == 2 and context["messages"][-1]["role"] == "user"
        part = dict(type="text", text="<stop/>")
    message = dict(role="assistant", stopReason="toolUse" if step == 0 else "stop", content=[part])
    print(json.dumps(dict(id=frame["id"], status=200, body=dict(message=message))), flush=True)
''')
            omp.chmod(0o700)
            assert json.loads(ply("setup-omp", "--check"))["installed"]
            agent = env.pop("PLY_AGENT")
            ply("agent", "send", agent, "Check the execution host.")
            assert json.loads(ply("agent", "wait", agent))["state"] == "idle"
            assert json.loads((home / "location").read_text()) == where
            assert any(event["kind"] == "assistant" and event["body"] == "ready"
                       for event in json.loads(ply("agent", "logs", agent)))
        assert bridge("local-daemon")["pid"] == pid
    finally:
        os.kill(pid, signal.SIGTERM)
        deadline = time.monotonic() + 5
        while socket.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        assert not socket.exists(), "local daemon did not stop"
