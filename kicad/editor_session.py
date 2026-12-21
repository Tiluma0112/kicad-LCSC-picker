"""Pin KiCad 11 toolbar connections to the originating Windows process."""
from contextlib import contextmanager
from pathlib import Path
import os
import time

from kipy import KiCad
from kipy.errors import ApiError
from kipy.proto.common import ApiStatusCode
from kipy.proto.common.types import DocumentType
import pynng


CONFLICT = ("KiCad 11 IPC 实例冲突，已停止操作。请保存后关闭冲突实例，"
            "用 kicad/start-isolated.ps1 -File <工程或图纸路径> 分别启动。")


class TemporaryKiCad(KiCad):
    """Close the two capture streams kipy 0.10 leaves open on server stop."""
    def close(self):
        server = getattr(self, "_server", None)
        proc = getattr(server, "_process", None)
        try:
            super().close()
        finally:
            if proc and proc.poll() is not None:
                for stream in (proc.stdout, proc.stderr):
                    if stream:
                        stream.close()


def peer(k):
    # kipy exposes neither the Windows peer PID nor the NNG pipe identity.
    # Query the actual connected pipe, never a second connection to the address.
    pipes = list(k._client._conn.pipes)
    if len(pipes) != 1:
        raise RuntimeError(CONFLICT)
    pipe, = pipes
    pid = pynng.ffi.new("uint64_t *")
    if pynng.lib.nng_pipe_get_uint64(pipe.pipe, b"ipc:peer-pid", pid) or not pid[0]:
        raise RuntimeError("无法确认 KiCad IPC 服务进程，已停止操作")
    return int(pid[0]), pipe.id


def verify_peer(k):
    if not k._client.connected or peer(k) != k.lcsc_peer:
        raise RuntimeError(CONFLICT)


@contextmanager
def editor_connection(socket, token, window):
    if not token or not socket or not socket.startswith("ipc://"):
        raise RuntimeError("缺少工具栏提供的 KiCad IPC 连接信息，请从原窗口重新启动")
    try:
        with KiCad(socket_path=socket, kicad_token=token, timeout_ms=5000) as k:
            # KiPy normally dials on the first API call. Check the peer before
            # that request, so even the version probe cannot send our token
            # to a different KiCad process sharing the default endpoint.
            k._client._connect()
            deadline = time.monotonic() + .25
            while not k._client._conn.pipes and time.monotonic() < deadline:
                time.sleep(.003)
            k.lcsc_peer = peer(k)
            if k.lcsc_peer[0] != window[1]:
                raise RuntimeError(CONFLICT)
            if k.get_version().major != 11:
                raise RuntimeError("此入口仅支持 KiCad 11")
            verify_peer(k)
            yield k
    except ApiError as exc:
        if exc.code == ApiStatusCode.AS_TOKEN_MISMATCH:
            raise RuntimeError(CONFLICT) from None
        raise


def sheet_key(doc):
    return (doc.project.path, doc.project.name, tuple(i.value for i in doc.sheet_path.path))


def active_sheet(k, expected):
    verify_peer(k)
    docs = k.get_open_documents(DocumentType.DOCTYPE_SCHEMATIC)
    verify_peer(k)
    if len(docs) != 1 or sheet_key(docs[0]) != sheet_key(expected.document):
        raise RuntimeError("工程或图页实例已切换，已取消放置")


def active_board(k, board):
    verify_peer(k)
    docs = k.get_open_documents(DocumentType.DOCTYPE_PCB)
    verify_peer(k)
    if len(docs) != 1 or docs[0] != board.document:
        raise RuntimeError("PCB 工程或文档已切换，已取消操作")
    writable(board.document, board.document.board_filename)


def writable(doc, filename):
    root = Path(doc.project.path)
    path = root / filename
    if (not root.is_absolute() or not doc.project.name or not filename or not path.is_file()
            or not os.access(path, os.W_OK)):
        raise RuntimeError("目标文档未保存或只读，请先保存到可写目录")
