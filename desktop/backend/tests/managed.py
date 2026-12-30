"""Subprocess fixture for managed.rs. Only the synthetic worker binds a port."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
from time import monotonic, sleep


def wait(predicate, timeout=30):
    deadline = monotonic() + timeout
    while not predicate():
        assert monotonic() < deadline, "fixture timed out"
        sleep(0.01)


class Worker(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/v1/models":
            Path("probe").touch()
            wait(lambda: not Path("stall").exists())
            if Path("ready").exists():
                with Path("probes").open("a") as f:
                    f.write(".")
            self.send_response(200 if Path("ready").exists() else 503)
            data = {"data": [{"id": "private"}]}
        else:
            self.send_response(200)
            data = {"context_tokens": 65536}
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())

    def do_POST(self):
        assert self.path == "/v1/chat/completions"
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        client = message["messages"][-1]["content"]
        Path(f"chat-{client}").touch()
        wait(lambda: not Path(f"hold-{client}").exists())
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b'data: {"choices":[{"delta":{"content":"OK"},"finish_reason":"stop"}]}\n\n'
                         b'data: [DONE]\n\n')


if sys.argv[1] == "worker":
    signal.alarm(20)
    with ThreadingHTTPServer(("127.0.0.1", int(sys.argv[2])), Worker) as server:
        Path(f"launch-{os.getpid()}").touch()
        server.timeout = 0.05
        while not Path("end").exists():
            server.handle_request()
            if Path("fail").exists():
                Path("fail").unlink()
                sys.exit(1)
    sys.exit()


def start(client, model="a", keep=False, error=None, program=sys.executable):
    env = dict(HOME=home, PATH=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               XDG_DATA_HOME=home, CONSILIUM_MODEL_DIRS=home, CONSILIUM_ROUTING_PROFILE="manual",
               CONSILIUM_DEFAULT_PROVIDER="local", CONSILIUM_LOCAL_NO_SCOPE="1",
               CONSILIUM_LOCAL_FORMATS="bin",
               CONSILIUM_LOCAL_ENGINE=shlex.join([program, "-I", __file__, "worker",
                                                 "{port}", "{model}"]),
               CONSILIUM_TEST_CLIENT=client, FILE_ID=f"file:{home}/{model}.bin")
    if keep:
        env["CONSILIUM_LOCAL_KEEP_SERVER"] = "1"
    if client == "scope-start":
        del env["CONSILIUM_LOCAL_NO_SCOPE"]
    if error:
        env["EXPECTED_ERROR"] = error
    process = subprocess.Popen([sys.argv[1], "--exact", "managed_clients", "--nocapture"],
                               env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    clients.append(process)
    return process


def finish(process, timeout=30):
    assert process.wait(timeout=timeout) == 0


def live(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


def released(record):
    assert not state.exists() and not live(record["pid"])
    assert not list(state.parent.glob("local-*.stop"))
    with socket.socket() as probe:
        probe.settimeout(10)
        assert probe.connect_ex(("127.0.0.1", record["port"])) != 0


@contextmanager
def private_child(pid):
    # A failing test may strand a child before the worker installs its alarm.
    # Keep a handle so cleanup can only stop this test process.
    handle = os.pidfd_open(int(pid))
    try:
        yield
    finally:
        try:
            signal.pidfd_send_signal(handle, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.close(handle)


def lose_writer_before_publication():
    # No reader opens this private FIFO. Wait until the writer has
    # opened its record, with the child already forked but not allowed to exec.
    state.parent.mkdir(parents=True)
    pending = state.with_suffix(".json.tmp")
    os.mkfifo(pending, 0o600)
    owner = start("writer")
    tasks = Path(f"/proc/{owner.pid}/task")

    def blocked():
        for task in tasks.iterdir():
            try:
                if (task / "wchan").read_text().startswith(("wait_for_partner", "fifo_open")):
                    return True
            except FileNotFoundError:
                continue
        return False

    wait(blocked)
    child, = [pid for task in tasks.iterdir() for pid in (task / "children").read_text().split()]
    with private_child(child):
        log, = state.parent.glob("engine-*.log")
        gated = Path(f"/proc/{child}/exe").samefile(sys.argv[1])
        assert not state.exists()
        owner.kill()
        assert owner.wait(timeout=30) == -signal.SIGKILL
        pending.unlink()
        wait(lambda: not live(child) or Path(f"launch-{child}").exists())
        assert gated and not live(child), "engine ran before publication or survived its writer"
        assert not list(Path().glob("launch-*"))
        released({"pid": child, "port": int(log.stem[7:])})
    # Retry with one argument containing both whitespace and quotes.
    model = "a 'quoted' model"
    Path("ready").touch()
    Path("hold-published").touch()
    retry = start("published", model)
    wait(Path("chat-published").exists)
    record = json.loads(state.read_text())
    expected = [sys.executable, "-I", __file__, "worker", str(record["port"]), f"{home}/{model}.bin"]
    assert record["command"] == expected
    expected[0] = str(Path(sys.executable).resolve())
    actual = Path(f'/proc/{record["pid"]}/cmdline').read_bytes()
    assert actual == b"".join(os.fsencode(arg) + b"\0" for arg in expected)
    Path("hold-published").unlink()
    finish(retry)
    released(record)
    Path("ready").unlink()
    Path("probe").unlink()


def stop_before_scope_exists():
    # The launcher's PID is valid even when the manager cannot yet see the unit.
    for name, body in [
        ("systemd-run", "import time\nPath('registering').touch()\ntime.sleep(20)"),
        ("systemctl", "Path('missing-unit').touch()\nraise SystemExit(5)"),
    ]:
        cmd = Path(name)
        cmd.write_text(f"#!{sys.executable} -I\nfrom pathlib import Path\n{body}\n")
        cmd.chmod(0o700)
    client = start("scope-start")
    wait(Path("registering").exists)
    record = json.loads(state.read_text())
    assert record["unit"] == f'consilium-engine-{record["port"]}.scope'
    with private_child(record["pid"]):
        Path("stop-scope-start").touch()
        finish(client, 4)
        assert Path("missing-unit").exists()
        released(record)


def cancel_warm_probe(tag, keep=False, race=False):
    # A finishes while B waits for the same worker's readiness response.
    # B's cancelled request has to honor A's release or retention decision.
    hold = Path(f"hold-owner-{tag}")
    hold.touch()
    owner = start(f"owner-{tag}", keep=keep)
    wait(Path(f"chat-owner-{tag}").exists)
    original = json.loads(state.read_text())
    Path("probe").unlink()
    Path("stall").touch()
    waiter = start(f"waiter-{tag}")
    wait(Path("probe").exists)
    hold.unlink()
    if not race:
        finish(owner)
        assert live(original["pid"]) and json.loads(state.read_text()) == original
    Path(f"stop-waiter-{tag}").touch()
    finish(waiter, 2)
    finish(owner)
    Path("stall").unlink()
    if keep:
        finish(start("unused"))
        assert live(original["pid"]) and json.loads(state.read_text()) == original
        launches = set(Path().glob("launch-*"))
        finish(start("retained"))
        assert set(Path().glob("launch-*")) == launches
    released(original)


state = Path(".cache/consilium/local-server.json")
clients = []
Path(sys.argv[2]).mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=sys.argv[2]) as home:
    os.chdir(home)
    for name in ("a", "b", "a 'quoted' model"):
        with open(name + ".bin", "wb") as f:
            f.truncate(64 << 20)  # Sparse, just enough to pass the real catalog.
    try:
        lose_writer_before_publication()
        stop_before_scope_exists()
        Path("stall").touch()
        for action in ("loader", "close"):
            loader = start(action)
            wait(Path("probe").exists)
            loading = json.loads(state.read_text())
            Path(f"stop-{action}").touch()
            finish(loader, 2)
            released(loading)
            Path("probe").unlink()
        Path("stall").unlink()

        # A cancelled waiter and an unrelated app exit can't evict the loader.
        first = start("first")
        wait(Path("probe").exists)
        original = json.loads(state.read_text())
        assert original["unit"] is None
        waiting = start("wait")
        wait(Path("waiting-wait").exists)
        Path("stop-wait").touch()
        finish(waiting, 2)
        finish(start("unused"))
        assert json.loads(state.read_text()) == original and live(original["pid"])

        second = start("second")
        wait(Path("waiting-second").exists)
        Path("hold-first").touch()
        Path("defer-first").touch()
        Path("ready").touch()
        wait(Path("chat-first").exists)
        finish(second)
        assert json.loads(state.read_text()) == original and live(original["pid"])
        assert len(list(Path().glob("launch-*"))) == 4

        # Wait for the first chat to finish, then switch once. A late exit
        # from the previous client must not stop its replacement.
        switch = start("switch", "b", keep=True)
        wait(Path("waiting-switch").exists)
        assert live(original["pid"])
        Path("hold-first").unlink()
        finish(switch)
        replacement = json.loads(state.read_text())
        assert replacement["model_path"] == f"{home}/b.bin"
        assert not live(original["pid"])
        Path("defer-first").unlink()
        finish(first)
        finish(start("unused"))
        assert json.loads(state.read_text()) == replacement and live(replacement["pid"])
        finish(start("reuse", "b"))
        released(replacement)
        assert len(list(Path().glob("launch-*"))) == 5

        # A failed starter must release its slot, leave the next record alone
        # and allow a deliberate retry even if the failed app exits last.
        Path("ready").unlink()
        Path("probe").unlink()
        Path("defer-error").touch()
        failed = start("error", error="stopped while loading")
        wait(Path("probe").exists)
        survivor = start("survivor", keep=True)
        wait(Path("waiting-survivor").exists)
        Path("fail").touch()
        wait(Path("done-error").exists)
        Path("ready").touch()
        finish(survivor)
        current = json.loads(state.read_text())
        Path("defer-error").unlink()
        finish(failed)
        assert json.loads(state.read_text()) == current and live(current["pid"])
        finish(start("retry"))
        released(current)

        # The window can close without first pressing Stop during a reply.
        Path("hold-close-active").touch()
        Path("probes").unlink()
        active = start("close-active")
        wait(Path("chat-close-active").exists)
        assert Path("probes").read_text() == "."
        serving = json.loads(state.read_text())
        Path("stop-close-active").touch()
        finish(active, 2)
        released(serving)

        cancel_warm_probe("release")
        cancel_warm_probe("keep", keep=True)
        for attempt in range(3):
            cancel_warm_probe(attempt, race=True)

        # Two successful clients can also exit at once.
        pair = []
        for name in ("left", "right"):
            Path(f"hold-{name}").touch()
            pair.append(start(name))
            wait(Path(f"chat-{name}").exists)
        shared = json.loads(state.read_text())
        Path("hold-left").unlink()
        Path("hold-right").unlink()
        for client in pair:
            finish(client)
        released(shared)

        finish(start("absent", "missing", error="unavailable"))
        pending = state.with_suffix(".json.tmp")
        pending.mkdir()
        finish(start("denied", error="Cannot save local-server.json"))
        pending.rmdir()
        assert not state.exists()
        # A missing executable fails after the record has been written.
        finish(start("exec-error", error="Could not start", program=f"{home}/absent"))
        assert not state.exists() and not pending.exists()

        # A live PID with a different /proc start time belongs to a stranger.
        stranger = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(10)"])
        clients.append(stranger)
        ticks = Path(f"/proc/{stranger.pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
        state.write_text(json.dumps(dict(current, pid=stranger.pid, started=int(ticks) + 1)))
        finish(start("stale"))
        assert stranger.poll() is None and not state.exists()
    finally:
        Path("end").touch()
        for client in clients:
            if client.poll() is None:
                client.kill()
                client.wait()
        wait(lambda: not any(live(p.name[7:]) for p in Path().glob("launch-*")))
