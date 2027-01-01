"""macOS Release measurements. Pass a daemon binary or a packaged desktop executable."""
import ctypes as c
import json
import os
import re
import select
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.request import ProxyHandler, Request, build_opener

lib = c.CDLL("/usr/lib/libproc.dylib")
clock = (c.c_uint32 * 2)()
assert c.CDLL(None).mach_timebase_info(clock) == 0
print("timebase", *clock)
http = build_opener(ProxyHandler({}))


def sample(pid):
    usage = (c.c_uint64 * 12)()
    task = (c.c_int32 * 32)()
    assert lib.proc_pid_rusage(pid, 0, usage) == 0
    assert lib.proc_pidinfo(pid, 4, 0, task, c.sizeof(task)) >= 96
    fds = c.create_string_buffer(65536)
    count = lib.proc_pidinfo(pid, 1, 0, fds, len(fds))
    assert count > 0
    return (usage[8] // 1024, usage[9] // 1024, task[21], count // 8,
            usage[4], usage[5], task[20], usage[2], usage[3])


def measure(binary, root):
    env = dict(ROOSTER_NO_BROWSER="1", HOME=root, SHELL="/bin/sh", PATH="/usr/bin:/bin:/usr/sbin:/sbin",
               ROOSTER_DATA_DIR=root, ROOSTER_LISTEN="127.0.0.1:0")
    start = time.monotonic()
    p = subprocess.Popen([binary], cwd=root, env=env, stderr=subprocess.PIPE)
    try:
        assert select.select([p.stderr], [], [], 10)[0]
        line = p.stderr.readline().decode()
        match = re.search(r"rooster ready.*(http://127\.0\.0\.1:\d+)", line)
        assert match, line
        url = match[1]

        def call(path, data=None):
            assert p.poll() is None
            req = Request(url + "/api/" + path, headers={"Content-Type": "application/json"},
                          data=None if data is None else json.dumps(data).encode())
            with http.open(req, timeout=10) as response:
                raw = response.read()
                return json.loads(raw) if response.headers.get_content_type() == "application/json" else raw

        assert call("health")["status"] == "ok"
        print("ready ms", round((time.monotonic()-start)*1000, 2), "bytes", os.stat(binary).st_size)
        print("stage rssKiB footprintKiB threads fd pkg interrupt ctx cpu% seconds")

        def report(label, action):
            a = sample(p.pid)
            t = time.monotonic()
            action()
            b = sample(p.pid)
            elapsed = time.monotonic()-t
            delta = [j-i for i, j in zip(a, b)]
            print(label, *b[:4], *delta[4:7], round(sum(delta[7:])*clock[0]/clock[1]/1e7/elapsed, 3), round(elapsed, 3), flush=True)

        if os.environ.get("START_ONLY"):
            return
        time.sleep(1)
        report("idle", lambda: time.sleep(6))
        if "Contents/MacOS" in binary or binary.endswith("go-tray"):
            return

        def create(cmd, args):
            task = call("tasks", dict(name="测量", kind="resident", commandMode="exec",
                                      command=cmd, arguments=args, overlapPolicy="parallel"))
            return "tasks/" + task["id"] + "/executions"

        def batch(path, n):
            for _ in range(n):
                call(path, {})
            for _ in range(300):
                rows = call(path+"?limit=200")["executions"]
                if all(r["status"] == "succeeded" for r in rows):
                    return rows[0]["id"]
                time.sleep(.02)
            raise RuntimeError("incomplete batch")

        if os.environ.get("WORKERS"):
            worker = create("/bin/sleep", ["30"])
            ids = [call(worker, {}) for _ in range(10)]
            report("workers", lambda: time.sleep(5))
            print("child RSS KiB", sum(sample(r["pid"])[0] for r in ids))
            for run in ids:
                call("executions/"+run["id"]+"/stop", {})
            report("stopped", lambda: time.sleep(4))
            return

        if os.environ.get("CLEAN_TASKS"):
            for n in range(1, 1001):
                call("tasks", dict(name=f"calendar{n}", kind="scheduled", enabled=True,
                                   schedule="0 0 1 1 *", command="true"))
                if n in (10, 100, 1000):
                    report(f"list{n}", lambda: call("tasks"))
                    report(f"idle{n}", lambda: time.sleep(5))
            return

        fast = create("/usr/bin/true", [])
        for i in range(3):
            report(f"fast{i}", lambda: batch(fast, 50))
        log = create("/usr/bin/head", ["-c", "90000000", "/dev/zero"])
        ids = []
        report("output", lambda: ids.append(batch(log, 1)))
        time.sleep(.5)
        path = "executions/" + ids[0]
        files = call(path+"/logfiles")["archives"]
        print("archives", len(files))
        report("tails", lambda: [call(path+"/logs?archive="+f["name"]) for f in files])
        report("recovered", lambda: time.sleep(4))
        print("ps cpu time", subprocess.check_output(["ps", "-p", str(p.pid), "-o", "time="], text=True).strip(), "usage cpu s", round(sum(sample(p.pid)[7:])*clock[0]/clock[1]/1e9, 3))
        n = 2
        for target in (10, 100, 1000):
            while n < target:
                call("tasks", dict(name=f"calendar{n}", kind="scheduled", enabled=True,
                                   schedule="0 0 1 1 *", command="true"))
                n += 1
            report(f"list{n}", lambda: call("tasks"))
            report(f"idle{n}", lambda: time.sleep(5))
        if len(sys.argv) > 2:
            for i in range(int(sys.argv[2])):
                report(f"soak{i}", lambda: time.sleep(10))
    finally:
        if p.poll() is None:
            p.terminate()
        assert p.wait(timeout=10) == 0, p.stderr.read()[:500]


with tempfile.TemporaryDirectory() as directory:
    measure(str(Path(sys.argv[1]).resolve()), directory)
