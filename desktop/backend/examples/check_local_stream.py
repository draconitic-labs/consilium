"""Exercise the real Local backend against a private, deliberately fragmented SSE peer."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from time import sleep

parser = argparse.ArgumentParser()
parser.add_argument("--send", type=Path, default=Path("target/debug/examples/send"))
args = parser.parse_args()
model = "Qwen4-local-fixture"
answer = "Crème € 🌏"
requests = []


class Peer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path in ("/v1/models", "/loading/v1/models"):
            obj = {"data": [{"id": model}]}
        elif self.path == "/v1/engine":
            obj = {"context_tokens": 8192, "reasoning_levels": ["off", "low", "high", "xhigh"]}
        else:
            return self.send_error(404)
        self.send_response(503 if self.path.startswith("/loading/") else 200)
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(json.dumps(obj).encode())

    def do_POST(self):
        if self.path == "/loading/v1/chat/completions":
            return self.send_error(503, "Engine is still loading")
        assert self.path == "/v1/chat/completions"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        mode = body["messages"][-1]["content"]
        if mode == "window" and body["max_tokens"] >= 8192:
            self.send_error(400, "No room for prompt in model context")
            return
        text = answer if mode in ("unicode", "window", "auto") else "partial"
        event = json.dumps({"choices": [{"delta": {"content": text}}]}, ensure_ascii=False)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

        def chunk(data):
            try:
                self.wfile.write(b"%x\r\n" % len(data) + data + b"\r\n")
            except (BrokenPipeError, ConnectionResetError):
                pass  # A complete marker or error releases the client immediately.

        frame = ("data: " + event + "\r\n\r\n").encode()
        if mode == "unicode":
            split = frame.index("🌏".encode()) + 2
            chunk(frame[:split])
            sleep(0.05)
            chunk(frame[split:])
        else:
            chunk(frame)
        if mode == "malformed":
            chunk(b"data: {broken\n\n")
        if mode == "worker-error":
            chunk(b'data: {"error":{"message":"worker exited"}}\n\n')
        elif mode != "truncated":
            chunk(b'data: {"choices":[{"finish_reason":"stop","delta":{}}]}\n\n')
            if mode != "finish-only":
                chunk(b"data: [DONE]\n\n")
        chunk(b"")


with TemporaryDirectory() as home, ThreadingHTTPServer(("127.0.0.1", 0), Peer) as server:
    base = f"http://127.0.0.1:{server.server_port}"
    env = dict(HOME=home, XDG_CONFIG_HOME=home, XDG_DATA_HOME=home, XDG_CACHE_HOME=home,
               PATH="/usr/bin:/bin", LANG="C.UTF-8", CONSILIUM_MODEL_DIRS=home,
               CONSILIUM_LOCAL_ENDPOINTS=f"{base}/loading/v1,{base}/v1/",
               CONSILIUM_LOCAL_ENGINE="/usr/bin/false")
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        observed = {}
        for mode in ("unicode", "window", "auto", "finish-only", "truncated", "malformed", "worker-error"):
            selection = "auto" if mode == "auto" else f"{base}#{model}"
            proc = subprocess.run([args.send.resolve(), "local", selection, mode],
                                  cwd=home, env=env, capture_output=True, text=True,
                                  timeout=30)
            observed[mode] = {"finished": "\nfinished\n" in proc.stdout,
                              "error": proc.returncode != 0 and "error: " in proc.stdout,
                              "answer": proc.stdout.partition("\nanswer: ")[2].strip()}
        print(json.dumps(observed, ensure_ascii=False, indent=2))
        assert observed["unicode"] == dict(finished=True, error=False, answer=answer)
        assert observed["window"] == observed["unicode"]
        # A served model is used when it is chosen, never by default.
        assert observed["auto"] == dict(finished=False, error=True, answer="")
        assert all(r["reasoning_budget_tokens"] + 2 <= r["max_tokens"] < 8192 for r in requests)
        assert observed["finish-only"] == dict(finished=True, error=False, answer="partial")
        for mode in ("truncated", "malformed", "worker-error"):
            assert observed[mode]["error"] and not observed[mode]["finished"]
        assert len(requests) == len(observed) - 1
        assert all(r["model"] == model and r["stream"] and r["stream_options"]["include_usage"]
                   for r in requests)
        assert not (Path(home) / ".cache/consilium/local-server.json").exists()
    finally:
        server.shutdown()
        thread.join()
