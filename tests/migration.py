"""Run with paths to the 96c86ae roosterd and Rust rooster binaries."""
import json
import os
import re
import select
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, ProxyHandler, build_opener

http = build_opener(ProxyHandler({}))
go, rust = [str(Path(p).resolve()) for p in sys.argv[1:]]


@contextmanager
def server(binary, directory):
    env = dict(HOME=directory, SHELL="/bin/sh", PATH="/usr/bin:/bin:/usr/sbin:/sbin",
               ROOSTER_DATA_DIR=directory, ROOSTER_LISTEN="127.0.0.1:0")
    p = subprocess.Popen([binary], cwd=directory, env=env, stderr=subprocess.PIPE)
    try:
        assert select.select([p.stderr], [], [], 10)[0]
        line = p.stderr.readline().decode()
        url = re.search(r"rooster ready.*(http://127\.0\.0\.1:\d+)", line)[1]

        def call(path, data=None, method=None):
            assert p.poll() is None
            try:
                response = http.open(Request(url+"/api/"+path, method=method,
                                             headers={"Content-Type": "application/json"},
                                             data=None if data is None else json.dumps(data).encode()), timeout=8)
            except HTTPError as exc:
                response = exc
            with response:
                raw = response.read()
                return response.code, json.loads(raw) if raw and response.headers.get_content_type() == "application/json" else raw

        other = rust if binary == go else go
        check = subprocess.run([other], cwd=directory, env=env, capture_output=True, timeout=5)
        assert check.returncode and b"in use" in check.stderr
        yield call
    finally:
        p.terminate()
        assert p.wait(timeout=8) == 0


def probe(binary):
    task = dict(name="甲", kind="resident", command="true")
    with tempfile.TemporaryDirectory() as root, server(binary, root) as call:
        result = {}
        for key, extra in [
            ("unknown", dict(typo=1)), ("link", dict(link="http://")),
            ("trim", dict(link="  https://example.org  ")),
            ("null", dict(environment=None, arguments=None)),
            ("large", dict(description="x"*70000)),
            ("cron", dict(kind="scheduled", schedule="TZ=Asia/Shanghai 0 9 * * MON-FRI")),
            ("invalid", dict(kind="scheduled", schedule="0 0 * * 7")),
        ]:
            result[key] = call("tasks", dict(task, **extra))[0]
        code, created = call("tasks", dict(task, commandMode="exec", command="/missing-rooster-test"))
        result["defaults"] = {k: created[k] for k in ("maxRetries", "minRunSeconds", "overlapPolicy", "restartPolicy")}
        path = "tasks/"+created["id"]
        result["missing"] = call(path+"/executions", {})[0]
        result["history"] = sorted(call(path+"/executions")[1]["executions"][0])
        result["update"] = call(path, dict(created, runtime={}, nextRuns=[]), "PUT")[0]
        result["delete"] = call(path, method="DELETE")[0]
        return result


with tempfile.TemporaryDirectory() as root:
    with server(go, root) as call:
        _, task = call("tasks", dict(name="历史", kind="resident", command="printf legacy"))
        history = "tasks/"+task["id"]+"/executions"
        _, run = call(history, {})
        for _ in range(100):
            if call(history)[1]["executions"][0]["status"] == "succeeded":
                break
            time.sleep(.05)
        archive = run["id"]+"-old.log"
        Path(run["logPath"]).with_name(archive).write_text("old")
        backup = Path(root)/"snapshot.db"
        backup.write_bytes(call("backup")[1])
    with server(rust, root) as call:
        assert call("export")[1]["tasks"] == [task]
        assert call(history)[1]["executions"][0]["status"] == "succeeded"
        base = "executions/"+run["id"]+"/logs"
        legacy = call(base)
        archived = call(base+"?archive="+archive)
        print("legacy log and archive", legacy[0], archived[0])
        assert call("tasks/"+task["id"], dict(task, name="回退"), "PUT")[0] == 200
    with server(go, root) as call:
        assert call("tasks")[1]["tasks"][0]["name"] == "回退"
    dest = Path(root)/"restored"
    subprocess.run([rust, "restore", backup, dest], check=True)
    with closing(sqlite3.connect(backup)) as db:
        db.execute("INSERT INTO schema_migrations VALUES (99,'future')")
        db.commit()
    future = subprocess.run([rust, "restore", backup, Path(root)/"future"], capture_output=True)
    assert b"unsupported backup" in future.stderr
    print("future rejected", bool(future.returncode))
    a, b = probe(go), probe(rust)
    print("Go", a, "Rust", b)
    assert a == b and future.returncode and legacy == (200, b"legacy") and archived == (200, b"old")
