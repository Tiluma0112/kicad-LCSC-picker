"""A single sequential match pipe scoped to one toolbar host and data root."""
from contextvars import ContextVar
import json
import queue
import subprocess
import threading
import time

active_worker = ContextVar("active_worker", default=None)


class MatchWorker:
    def __init__(self, data):
        self.data = data
        self.proc = None
        self.cancelled = None
        self.installs = {}

    def __enter__(self):
        self.token = active_worker.set(self)
        return self

    def __exit__(self, *_):
        active_worker.reset(self.token)
        self.installs.clear()
        self.close()

    def close(self):
        proc, self.proc = self.proc, None
        if proc is not None:
            try:
                proc.stdin.close()
            except OSError:
                pass
            try:
                proc.wait(timeout=.4)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            proc.stdout.close()

    @staticmethod
    def _read(stream, replies):
        try:
            for line in stream:
                replies.put(line)
        finally:
            replies.put(None)

    def match(self, cli, env, offline, args):
        if self.proc is not None and self.proc.poll() is not None:
            self.close()
        if self.proc is None:
            self.proc = subprocess.Popen(
                [cli, "--data-dir", self.data, "match-worker"], env=env,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            self.replies = queue.Queue()
            threading.Thread(target=self._read, args=(self.proc.stdout, self.replies),
                             daemon=True).start()
        argv = (["--offline"] if offline else []) + list(map(str, args))
        try:
            self.proc.stdin.write((json.dumps(argv) + "\n").encode())
            self.proc.stdin.flush()
            deadline = time.monotonic() + 90
            while True:
                try:
                    line = self.replies.get(timeout=.2)
                    break
                except queue.Empty:
                    if time.monotonic() >= deadline or (self.cancelled and self.cancelled()):
                        raise
            if not line:
                raise EOFError()
            reply = json.loads(line)
            if not isinstance(reply, dict):
                raise ValueError("invalid match response")
        except (OSError, EOFError, queue.Empty, ValueError) as exc:
            self.close()
            raise RuntimeError("匹配服务中断或超时，请重新选用") from exc
        if "error" in reply:
            raise RuntimeError(reply["error"][-900:])
        return line.decode()
