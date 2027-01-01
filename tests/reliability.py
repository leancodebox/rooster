"""Exercise isolated release builds using only self-created tasks and databases."""
import concurrent.futures
from contextlib import closing
import os
import signal
import socket
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request

from smoke import RUST, daemon, http, wait_for


def gone(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def exercise():
    with tempfile.TemporaryDirectory(prefix="rooster 空 格 ") as root, socket.socket() as busy:
        busy.bind(("127.0.0.1", 0))
        busy.listen()
        port = busy.getsockname()[1]
        with daemon(RUST, root, ROOSTER_MAX_PER_TASK="2", ROOSTER_LISTEN=f"127.0.0.1:{port}") as (_, call):
            assert int(call.addr.split(":")[1]) > port
            for headers in ({"Origin": "https://example.org"}, {"Host": "example.org"},
                            {"Sec-Fetch-Site": "cross-site"}):
                try:
                    http.open(Request("http://"+call.addr+"/api/tasks", headers=headers), timeout=2)
                    raise AssertionError("expected rejection")
                except HTTPError as e:
                    assert e.code == 403
            assets = call("/")
            assert b"/assets/" in assets
            import re
            for asset in re.findall(rb'(?:src|href)="(/[^"]+)"', assets):
                assert call(asset.decode())
            assert (Path(root)/"rooster.db").stat().st_mode & 0o077 == 0
            for item in (RUST.parents[2]/"webdist").rglob("*"):
                if item.is_file():
                    assert call("/"+str(item.relative_to(RUST.parents[2]/"webdist"))) == item.read_bytes()

            def create(command, **kw):
                task = call("/api/tasks", "POST", dict(name="probe", kind=kw.pop("kind", "resident"),
                            workingDir=root, command=command, **kw))
                return "/api/tasks/"+task["id"]

            def status(path):
                return next(t for t in call("/api/tasks")["tasks"] if path.endswith(t["id"]))

            def rows(path):
                return call(path+"/executions")["executions"]

            def start(path):
                try:
                    return call(path+"/executions", "POST")
                except HTTPError as e:
                    assert e.code == 409
                    return None

            for overlap, expected in (("skip", 1), ("parallel", 2)):
                path = create("sleep 20", overlapPolicy=overlap)
                with concurrent.futures.ThreadPoolExecutor(12) as pool:
                    runs = list(filter(None, pool.map(start, [path]*24)))
                assert len(runs) == expected
                for run in runs:
                    call("/api/executions/"+run["id"]+"/stop", "POST")
                wait_for(lambda: [r["status"] for r in rows(path)], ["canceled"]*expected)

            path = create("sleep 15 & echo $!; exit 3")
            run = start(path)
            wait_for(lambda: rows(path)[0]["status"], "failed")
            assert rows(path)[0]["exitCode"] == 3 and rows(path)[0]["error"]
            child = int(call("/api/executions/"+run["id"]+"/logs"))
            wait_for(lambda: gone(child), True)

            path = create("sleep 15", enabled=True)
            for _ in range(8):
                wait_for(lambda: status(path)["runtime"]["state"], "running")
                prev = status(path)["runtime"]["pid"]
                call(path+"/disable", "POST")
                call(path+"/enable", "POST")
                wait_for(lambda: gone(prev), True)
            wait_for(lambda: status(path)["runtime"]["state"], "running")
            assert sum(r["status"] == "running" for r in rows(path)) == 1
            call(path+"/disable", "POST")

            fail = create("exit 7", enabled=True, maxRetries=2)
            wait_for(lambda: status(fail)["runtime"]["state"], "backoff")
            for _ in range(5):
                call(fail+"/enable", "POST")
            time.sleep(.3)
            assert len(rows(fail)) == 1
            wait_for(lambda: status(fail)["runtime"]["state"], "failed")
            state = status(fail)
            assert not state["enabled"] and state["runtime"]["retryCount"] == 2 and state["runtime"]["error"]

            cron = create("true", enabled=True, kind="scheduled", schedule="@every 1s")
            wait_for(lambda: len(rows(cron)) >= 2, True)
            call(cron+"/disable", "POST")
            count = len(rows(cron))
            time.sleep(1.2)
            assert len(rows(cron)) == count and all(r["trigger"] == "schedule" for r in rows(cron))

            # A busy backup source must never be published or modified.
            snapshot = Path(root)/"snapshot.db"
            snapshot.write_bytes(call("/api/backup"))
            wal = Path(str(snapshot)+"-wal")
            wal.write_bytes(b"pending")
            dest = Path(root)/"wal-copy"
            assert subprocess.run([RUST, "restore", snapshot, dest], capture_output=True).returncode
            assert not dest.exists()
            wal.unlink()
            with closing(sqlite3.connect(snapshot)) as db:
                db.execute("UPDATE executions SET id='bad-id' WHERE rowid=(select min(rowid) from executions)")
                db.commit()
            assert subprocess.run([RUST, "restore", snapshot, dest], capture_output=True).returncode
            assert not dest.exists()

            blocked = create("touch unexpected")
            with closing(sqlite3.connect(Path(root)/"rooster.db")) as db:
                db.execute("CREATE TRIGGER simulate_full BEFORE INSERT ON executions BEGIN SELECT RAISE(FAIL,'disk full'); END")
                try:
                    call(blocked+"/executions", "POST")
                    raise AssertionError("write failure ignored")
                except HTTPError as e:
                    assert e.code == 422
                db.execute("DROP TRIGGER simulate_full")
            assert not (Path(root)/"unexpected").exists()
            # The command was spawned, but the transition to running failed.
            rejected = create("exec sleep 20")
            with closing(sqlite3.connect(Path(root)/"rooster.db")) as db:
                db.execute("CREATE TRIGGER reject_running BEFORE UPDATE ON executions "
                           "WHEN NEW.status='running' BEGIN SELECT RAISE(FAIL,'running rejected'); END")
                try:
                    call(rejected+"/executions", "POST")
                    raise AssertionError("running write failure ignored")
                except HTTPError as e:
                    assert e.code == 422
                wait_for(lambda: rows(rejected)[0]["status"], "failed")
                failed = rows(rejected)[0]
                assert failed["finishedAt"] and "running rejected" in failed["error"]
                assert gone(failed["pid"])
                db.execute("DROP TRIGGER reject_running")
            path = create("trap '' TERM; echo ready; exec sleep 20")
            run = start(path)
            wait_for(lambda: bool(call("/api/executions/"+run["id"]+"/logs")), True)
        wait_for(lambda: gone(run["pid"]), True)
        with closing(sqlite3.connect(Path(root)/"rooster.db")) as db:
            assert db.execute("pragma integrity_check").fetchone() == ("ok",)
            assert not db.execute("pragma foreign_key_check").fetchall()
            assert db.execute("select status from executions where id=?", (run["id"],)).fetchone() == ("canceled",)


def recovery():
    with tempfile.TemporaryDirectory() as root:
        dbfile = Path(root)/"rooster.db"
        with closing(sqlite3.connect(dbfile)) as db:
            db.executescript((RUST.parents[2]/"src/schema.sql").read_text())
        with daemon(RUST, root, expected_exit=-signal.SIGKILL) as (pid, call):
            task = call("/api/tasks", "POST", dict(name="crash", kind="resident", command="exec sleep 2"))
            path = "/api/tasks/"+task["id"]+"/executions"
            run = call(path, "POST")
            resident = call("/api/tasks", "POST", dict(name="supervised", kind="resident", enabled=True,
                            command="exec sleep 3", restartPolicy="never"))
            supervised = "/api/tasks/"+resident["id"]+"/executions"
            wait_for(lambda: len(call(supervised)["executions"]), 1)
            os.kill(pid, signal.SIGKILL)
        with daemon(RUST, root) as (_, call):
            interrupted = call(path)["executions"][0]
            assert interrupted["status"] == "failed" and interrupted["finishedAt"]
            print("child alive after manager SIGKILL:", not gone(run["pid"]))
            assert len(call(supervised)["executions"]) == 1
            assert call(supervised)["executions"][0]["status"] == "stopping"
            wait_for(lambda: gone(run["pid"]), True)
        with daemon(RUST, root) as (_, call):
            assert len(call(supervised)["executions"]) == 1
            wait_for(lambda: len(call(supervised)["executions"]), 2)
            assert call(supervised)["executions"][1]["status"] == "failed"
        with closing(sqlite3.connect(dbfile)) as db:
            assert db.execute("select max(version) from schema_migrations").fetchone() == (2,)
    with tempfile.TemporaryDirectory() as root:
        dbfile = Path(root)/"rooster.db"
        env = dict(HOME=root, PATH="/usr/bin:/bin", SHELL="/bin/sh", ROOSTER_LISTEN="127.0.0.1:0",
                   ROOSTER_DATA_DIR=root)
        for contents in (b"invalid sqlite", b"X"*4096):
            dbfile.write_bytes(contents)
            assert subprocess.run([RUST], env=env, capture_output=True, timeout=5).returncode
            assert dbfile.read_bytes() == contents


exercise()
recovery()
print("reliability OK")
