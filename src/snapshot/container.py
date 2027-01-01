import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

def digest(raw):
    return "sha256:" + hashlib.sha256(raw.encode()).hexdigest()

def cancel(sig, frame):
    global cancelled
    cancelled = 128 + sig

code = 1
cancelled = 0
for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
    signal.signal(sig, cancel)

stage = "recipe"
try:
    inner, expected, raw, *task = sys.argv[1:]
    recipe = json.loads(raw)
    image = recipe["image"]
    if (digest(raw) != expected or recipe["runtime"] != "container"
            or recipe["version"] != 1 or recipe["platform"] != "linux/amd64"
            or recipe["agent"] is not None or recipe["services"] != []
            or len(image) > 327
            or not re.fullmatch(r"([a-z0-9][a-z0-9._:-]*/)*[a-z0-9][a-z0-9._-]*@sha256:[a-f0-9]{64}", image)
            or not task or not task[0] or task[0].startswith("-")):
        raise ValueError()

    stage = "container"
    root = os.getcwd()
    if (sys.platform != "linux" or os.uname().machine != "x86_64"
            or root == "/" or re.search('[,"\r\n]', root)):
        raise ValueError()

    # Docker supplies the runtime. Everything else runs unchanged inside.
    recipe.update(runtime="native", image=None)
    raw = json.dumps(recipe, ensure_ascii=False, separators=(",", ":"))
    with tempfile.TemporaryDirectory(dir="/tmp") as home:
        cid = Path(home, "cid")
        env = dict(PATH=os.environ["PATH"], HOME=home, DOCKER_CONFIG=home)
        args = [
            "docker", "run", "--rm", "--init", "--cidfile", str(cid),
            "--platform", "linux/amd64", "--user", f"{os.getuid()}:{os.getgid()}",
            "--mount", f"type=bind,src={root},dst=/work,bind-recursive=disabled",
            "--workdir", "/work", "--env", "CI=true", "--env", "HOME=/tmp",
            "--entrypoint", "python3", image, "-I", "-c", inner, digest(raw), raw, *task,
        ]
        if cancelled:
            sys.exit(cancelled)
        with subprocess.Popen(args, env=env, start_new_session=True) as child:
            while not cancelled and child.poll() is None:
                try:
                    child.wait(0.2)
                except subprocess.TimeoutExpired:
                    pass
            if cancelled:
                child.kill()
            code = child.wait()
        stage = "container cleanup"
        if (cancelled or code) and cid.exists():
            ident = cid.read_text().strip()
            if re.fullmatch("[a-f0-9]{64}", ident):
                subprocess.run(["docker", "rm", "-f", ident], env=env, timeout=5,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
except Exception:
    print("Snapshot failed during " + stage, file=sys.stderr)
    code = code or 1
sys.exit(cancelled or (code if code >= 0 else 128 - code))
