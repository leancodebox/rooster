"""macOS smoke test and memory comparison. Run after cargo build --release."""
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from contextlib import ExitStack, contextmanager
from pathlib import Path

RUST = Path(__file__).resolve().parent.parent / "target/release/rooster"
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))


@contextmanager
def daemon(binary, directory, *, expected_exit=0, **settings):
    env = dict(HOME=directory, PATH="/usr/bin:/bin:/usr/sbin:/sbin", SHELL="/bin/sh",
               ROOSTER_DATA_DIR=directory, ROOSTER_LISTEN="127.0.0.1:0")
    env.update(settings)
    proc = subprocess.Popen([binary], cwd=directory, env=env, stderr=subprocess.PIPE)

    def call(path, method="GET", data=None):
        assert proc.poll() is None
        req = urllib.request.Request("http://" + addr + path, method=method,
                                     headers={"Content-Type": "application/json"},
                                     data=json.dumps(data).encode() if data is not None else None)
        try:
            response = http.open(req, timeout=5)
        except urllib.error.HTTPError as err:
            if err.code != 409:
                print(path, err.read(), file=sys.stderr)
            raise
        with response:
            raw = response.read()
            return json.loads(raw) if raw and response.headers.get_content_type() == "application/json" else raw

    try:
        # Let the OS choose the port. Never issue requests to a guessed port.
        import select
        assert select.select([proc.stderr], [], [], 15)[0], "startup timeout"
        ready = proc.stderr.readline().decode().strip()
        match = re.fullmatch(r"rooster ready http://127[.]0[.]0[.]1:([0-9]+)", ready)
        assert match, ready
        port = int(match.group(1))
        addr = f"127.0.0.1:{port}"
        for _ in range(100):
            try:
                if call("/api/health")["status"] == "ok":
                    break
            except OSError:
                time.sleep(.05)
        else:
            raise RuntimeError("startup timeout")
        assert str(proc.pid) in subprocess.check_output(
            ["lsof", "-nP", "-a", "-p", str(proc.pid), f"-iTCP:{port}", "-sTCP:LISTEN"], text=True)
        call.addr = addr
        yield proc.pid, call
    finally:
        if proc.poll() is None:
            if expected_exit == 0:
                proc.terminate()
            else:
                proc.kill()
        if proc.wait(timeout=8) != expected_exit:
            print(proc.stderr.read().decode(), file=sys.stderr)
            raise RuntimeError("daemon failed")


def sample(label, instances):
    args = ["top", "-l", "3", "-s", "1", "-stats", "pid,command,mem,rsize,threads"]
    for pid, call in instances:
        for _ in range(5):
            call("/api/tasks")
        args += ["-pid", str(pid)]
    print(label)
    for line in subprocess.check_output(args, text=True).splitlines():
        if line.split() and line.split()[0] in {str(p) for p, _ in instances}:
            print(line)


def wait_for(read, expected):
    for _ in range(50):
        if read() == expected:
            return
        time.sleep(.1)
    raise AssertionError(expected)


def compare():
    with ExitStack() as stack:
        instances = []
        for binary in [RUST]:
            directory = stack.enter_context(tempfile.TemporaryDirectory())
            pid, call = stack.enter_context(daemon(binary, directory))
            instances.append((pid, call))
            assert call("/api/tasks")["tasks"] == []
            for asset in re.findall(rb'"/assets/([^"]+)"', call("/")):
                assert call("/assets/" + asset.decode())
        sample("empty", instances)
        for _, call in instances:
            for n in range(2):
                call("/api/tasks", "POST", dict(name=f"worker{n}", kind="resident",
                     enabled=True, commandMode="exec", command="/bin/sleep", arguments=["60"]))
            wait_for(lambda: [t["runtime"]["state"] for t in call("/api/tasks")["tasks"]], ["running"] * 2)
        sample("2 workers", instances)
        for _, call in instances:
            for t in call("/api/tasks")["tasks"]:
                call("/api/executions/" + t["runtime"]["executionId"] + "/stop", "POST")
            wait_for(lambda: [t["enabled"] or t["runtime"]["state"] != "idle"
                              for t in call("/api/tasks")["tasks"]], [False, False])


def smoke():
    with tempfile.TemporaryDirectory() as directory:
        with daemon(RUST, directory) as (_, call):
            t = call("/api/tasks", "POST", dict(name="probe", kind="resident",
                     command='echo "$MESSAGE"', environment={"MESSAGE": "hello"}))
            path = "/api/tasks/" + t["id"]
            run = call(path + "/executions", "POST")
            wait_for(lambda: call(path + "/executions")["executions"][0]["status"], "succeeded")
            assert call("/api/executions/" + run["id"] + "/logs") == b"hello\n"
            call(path, "PUT", dict(t, name="edited"))
            cron = call("/api/tasks", "POST", dict(name="cron", kind="scheduled",
                        command="true", schedule="0 9 * * MON-FRI"))
            assert any(len(v.get("nextRuns", [])) == 5 for v in call("/api/tasks")["tasks"])
            call("/api/tasks/" + cron["id"], "DELETE")
        with daemon(RUST, directory) as (_, call):
            assert call("/api/tasks")["tasks"][0]["name"] == "edited"
            assert call(path + "/executions")["executions"][0]["exitCode"] == 0
            call(path, "DELETE")
            assert call("/api/tasks")["tasks"] == []
            assert not list(Path(directory).rglob("*.log"))
            fail = call("/api/tasks", "POST", dict(name="retry", kind="resident",
                        enabled=True, command="exit 1", maxRetries=2))
            wait_for(lambda: call("/api/tasks")["tasks"][0]["enabled"], False)
            failures = call("/api/tasks/" + fail["id"] + "/executions")["executions"]
            assert [r["status"] for r in failures] == ["failed", "failed"]
            group = call("/api/tasks", "POST", dict(name="group", kind="resident",
                         command="sleep 30 & echo $!; wait"))
            run = call("/api/tasks/" + group["id"] + "/executions", "POST")
            execution = "/api/executions/" + run["id"]
            wait_for(lambda: bool(call(execution + "/logs")), True)
            pid = int(call(execution + "/logs?download=1"))
            call(execution + "/stop", "POST")

            def gone():
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    return True
                return False
            wait_for(gone, True)
    print("smoke OK")


def maintenance():
    import sqlite3
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        login = root / "login"
        login.write_text("#!/bin/sh\nexport FROM_LOGIN=loaded\nexec /bin/sh \"$@\"\n")
        login.chmod(0o700)
        backup = root / "snapshot.db"
        with daemon(RUST, directory, SHELL=str(login), ROOSTER_MAX_CONCURRENT="1",
                    ROOSTER_EXECUTION_TIMEOUT="2s") as (_, call):
            other = subprocess.run([RUST], env=dict(os.environ, ROOSTER_DATA_DIR=directory,
                                   ROOSTER_LISTEN="127.0.0.1:0"), capture_output=True, timeout=4)
            assert other.returncode and b"in use" in other.stderr
            assert call("/api/docs") and call("/api/skill")
            task = call("/api/tasks", "POST", dict(name="exec", kind="resident",
                        commandMode="exec", command="sh", workingDir=directory,
                        arguments=["-c", 'printf "%s:%s" "$FROM_LOGIN" "$CUSTOM"; touch marker'],
                        environment={"CUSTOM": "a=b"}))
            path = "/api/tasks/" + task["id"]
            history = path + "/executions"
            run = call(history, "POST")
            wait_for(lambda: call(history)["executions"][0]["status"], "succeeded")
            assert (root / "marker").exists()
            assert call("/api/executions/" + run["id"] + "/logs") == b"loaded:a=b"
            task["arguments"] = ["-c", "head -c 22000000 /dev/zero"]
            call(path, "PUT", task)
            run = call(history, "POST")
            wait_for(lambda: call(history)["executions"][0]["status"], "succeeded")
            base = "/api/executions/" + run["id"]
            archive = call(base + "/logfiles")["archives"][0]["name"]
            assert call(base + "/logs?archive=" + archive) == bytes(65536)
            assert call(base + "/logs?archive=" + archive + "&download=1")[:2] == bytes([31,139])
            task.update(arguments=["-c", "sleep 30"], overlapPolicy="parallel")
            call(path, "PUT", task)
            call(history, "POST")
            try:
                call(history, "POST")
                raise AssertionError("limit not enforced")
            except urllib.error.HTTPError as err:
                assert err.code == 409
            wait_for(lambda: call(history)["executions"][0]["status"], "failed")
            assert call(history)["executions"][0]["error"] == "context deadline exceeded"
            assert call("/api/maintenance/retention", "POST", {})["dryRun"]
            assert len(call("/api/export")["tasks"]) == 1
            backup.write_bytes(call("/api/backup"))
        with sqlite3.connect(backup) as db:
            db.execute("update tasks set enabled=1")
            db.execute("update executions set finished_at='2000-01-01T00:00:00Z'")
        dest = root / "restored"
        subprocess.run([RUST, "restore", backup, dest], check=True)
        assert subprocess.run([RUST, "restore", backup, dest], capture_output=True).returncode
        with daemon(RUST, dest) as (_, call):
            assert not call("/api/tasks")["tasks"][0]["enabled"]
            url = "/api/maintenance/retention"
            assert call(url, "POST", dict(keepPerTask=1))["candidates"] == 2
            assert call(url, "POST", dict(keepPerTask=1, dryRun=False))["deleted"] == 2
            assert len(call(history)["executions"]) == 1
    print("maintenance OK")


def supervision():
    with tempfile.TemporaryDirectory() as directory:
        with daemon(RUST, directory, ROOSTER_EXECUTION_TIMEOUT="100ms") as (_, call):
            fast = call("/api/tasks", "POST", dict(name="fast", kind="resident",
                        commandMode="exec", command="true", enabled=True,
                        restartPolicy="never"))
            path = "/api/tasks/" + fast["id"]
            def history():
                return call(path + "/executions")["executions"]
            wait_for(lambda: bool(history()) and history()[0]["status"], "succeeded")
            time.sleep(.5)
            assert len(history()) == 1 and call("/api/tasks")["tasks"][0]["enabled"]
            call(path + "/enable", "POST")
            wait_for(lambda: len(history()), 2)
        with daemon(RUST, directory) as (_, call):
            wait_for(lambda: len(call(path + "/executions")["executions"]), 3)
            worker = call("/api/tasks", "POST", dict(name="worker", kind="resident",
                          commandMode="exec", command="/bin/sleep", arguments=["30"], enabled=True))
            def state(task):
                return next(t for t in call("/api/tasks")["tasks"] if t["id"] == task["id"])
            wait_for(lambda: state(worker)["runtime"]["state"], "running")
            pid = state(worker)["runtime"]["pid"]
            broken = call("/api/tasks", "POST", dict(name="broken", kind="resident",
                          command="true", maxRetries=1))
            (Path(directory) / "logs" / broken["id"]).symlink_to(directory)
            call("/api/tasks/" + broken["id"] + "/enable", "POST")
            wait_for(lambda: state(broken)["enabled"], False)
            assert state(worker)["runtime"]["pid"] == pid
            os.kill(pid, 0)
    print("supervision OK")


if __name__ == "__main__":
    smoke()
    maintenance()
    supervision()
    if "--memory" in sys.argv:
        compare()
