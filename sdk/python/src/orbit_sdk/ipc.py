"""Cross-platform framed `ipc_v1` client (Windows Named Pipes & Unix Domain Sockets).

Supports both synchronous single-task mode and full-duplex multiplexed mode
(concurrent reader/demux thread + thread-safe writes for warm worker pools).
"""

from __future__ import annotations

import contextlib
import ctypes
import queue
import socket
import struct
import sys
import threading
import time
from typing import Any, Protocol
from uuid import UUID

from orbit_sdk.errors import OrbitError, error_from_api
from orbit_sdk.models import ApiErrorResponse, IpcEnvelope

PROTOCOL_VERSION = "v1"
MAX_IPC_FRAME_BYTES = 4 * 1024 * 1024


class _Transport(Protocol):
    def read_exact(self, size: int) -> bytes: ...
    def write_all(self, data: bytes) -> None: ...
    def close(self) -> None: ...


class _UnixSocketTransport:
    def __init__(self, sock: socket.socket) -> None:
        self._sock = sock
        self._write_lock = threading.Lock()

    def read_exact(self, size: int) -> bytes:
        chunks = bytearray()
        while len(chunks) < size:
            data = self._sock.recv(size - len(chunks))
            if not data:
                raise EOFError("IPC socket closed by peer")
            chunks.extend(data)
        return bytes(chunks)

    def write_all(self, data: bytes) -> None:
        with self._write_lock:
            self._sock.sendall(data)

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self._sock.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self._sock.close()


if sys.platform == "win32":
    from ctypes import wintypes

    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    _GENERIC_READ = 0x80000000
    _GENERIC_WRITE = 0x40000000
    _OPEN_EXISTING = 3
    _FILE_FLAG_OVERLAPPED = 0x40000000
    _INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
    _ERROR_FILE_NOT_FOUND = 2
    _ERROR_BROKEN_PIPE = 109
    _ERROR_PIPE_BUSY = 231
    _ERROR_MORE_DATA = 234
    _ERROR_PIPE_NOT_CONNECTED = 233
    _ERROR_OPERATION_ABORTED = 995
    _ERROR_IO_PENDING = 997

    class _OVERLAPPED(ctypes.Structure):
        _fields_ = [
            ("Internal", ctypes.c_size_t),
            ("InternalHigh", ctypes.c_size_t),
            ("Offset", wintypes.DWORD),
            ("OffsetHigh", wintypes.DWORD),
            ("hEvent", wintypes.HANDLE),
        ]

    _kernel32.CreateFileW.restype = wintypes.HANDLE
    _kernel32.CreateFileW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    _kernel32.CreateEventW.restype = wintypes.HANDLE
    _kernel32.CreateEventW.argtypes = [
        ctypes.c_void_p,
        wintypes.BOOL,
        wintypes.BOOL,
        wintypes.LPCWSTR,
    ]
    _kernel32.ResetEvent.restype = wintypes.BOOL
    _kernel32.ResetEvent.argtypes = [wintypes.HANDLE]
    _kernel32.ReadFile.restype = wintypes.BOOL
    _kernel32.ReadFile.argtypes = [
        wintypes.HANDLE,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(_OVERLAPPED),
    ]
    _kernel32.WriteFile.restype = wintypes.BOOL
    _kernel32.WriteFile.argtypes = [
        wintypes.HANDLE,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(_OVERLAPPED),
    ]
    _kernel32.GetOverlappedResult.restype = wintypes.BOOL
    _kernel32.GetOverlappedResult.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(_OVERLAPPED),
        ctypes.POINTER(wintypes.DWORD),
        wintypes.BOOL,
    ]
    _kernel32.CancelIoEx.restype = wintypes.BOOL
    _kernel32.CancelIoEx.argtypes = [wintypes.HANDLE, ctypes.POINTER(_OVERLAPPED)]
    _kernel32.CloseHandle.restype = wintypes.BOOL
    _kernel32.CloseHandle.argtypes = [wintypes.HANDLE]

    class _WinOverlappedPipe:
        """Full-duplex overlapped Win32 Named Pipe client (no ReadFile/WriteFile deadlock)."""

        def __init__(self, handle: int) -> None:
            self._handle: int | None = handle
            self._write_lock = threading.Lock()
            self._read_event = _kernel32.CreateEventW(None, True, False, None)
            self._write_event = _kernel32.CreateEventW(None, True, False, None)
            if not self._read_event or not self._write_event:
                raise OSError(ctypes.get_last_error(), "CreateEventW failed")

        @classmethod
        def open(cls, address: str, timeout_s: float = 5.0) -> _WinOverlappedPipe:
            deadline = time.monotonic() + timeout_s
            while True:
                handle = _kernel32.CreateFileW(
                    address,
                    _GENERIC_READ | _GENERIC_WRITE,
                    0,
                    None,
                    _OPEN_EXISTING,
                    _FILE_FLAG_OVERLAPPED,
                    None,
                )
                if handle != _INVALID_HANDLE_VALUE and handle is not None:
                    return cls(handle)
                err = ctypes.get_last_error()
                if err in (_ERROR_FILE_NOT_FOUND, _ERROR_PIPE_BUSY) and time.monotonic() < deadline:
                    time.sleep(0.025)
                    continue
                raise OSError(err, f"CreateFileW failed for {address}: win32 error {err}")

        def read_exact(self, size: int) -> bytes:
            out = bytearray()
            while len(out) < size:
                handle = self._handle
                if handle is None:
                    raise EOFError("IPC pipe closed")
                remaining = size - len(out)
                buf = ctypes.create_string_buffer(remaining)
                read_bytes = wintypes.DWORD(0)
                ov = _OVERLAPPED()
                _kernel32.ResetEvent(self._read_event)
                ov.hEvent = self._read_event

                ok = _kernel32.ReadFile(
                    handle,
                    buf,
                    remaining,
                    ctypes.byref(read_bytes),
                    ctypes.byref(ov),
                )
                if ok:
                    if read_bytes.value == 0:
                        raise EOFError("IPC pipe reached EOF")
                    out.extend(buf.raw[: read_bytes.value])
                    continue

                err = ctypes.get_last_error()
                if err == _ERROR_IO_PENDING:
                    res = _kernel32.GetOverlappedResult(
                        handle, ctypes.byref(ov), ctypes.byref(read_bytes), True
                    )
                    if not res:
                        err2 = ctypes.get_last_error()
                        if err2 in (
                            _ERROR_BROKEN_PIPE,
                            _ERROR_PIPE_NOT_CONNECTED,
                            _ERROR_OPERATION_ABORTED,
                        ):
                            raise EOFError(f"IPC pipe closed ({err2})")
                        raise OSError(err2, f"GetOverlappedResult(read) failed: {err2}")
                    if read_bytes.value == 0:
                        raise EOFError("IPC pipe reached EOF")
                    out.extend(buf.raw[: read_bytes.value])
                elif err == _ERROR_MORE_DATA:
                    out.extend(buf.raw[: read_bytes.value])
                elif err in (
                    _ERROR_BROKEN_PIPE,
                    _ERROR_PIPE_NOT_CONNECTED,
                    _ERROR_OPERATION_ABORTED,
                ):
                    raise EOFError(f"IPC pipe closed ({err})")
                else:
                    raise OSError(err, f"ReadFile failed: {err}")
            return bytes(out)

        def write_all(self, data: bytes) -> None:
            with self._write_lock:
                total = len(data)
                offset = 0
                while offset < total:
                    handle = self._handle
                    if handle is None:
                        raise ConnectionError("IPC pipe closed")
                    chunk = data[offset:]
                    buf = ctypes.create_string_buffer(chunk, len(chunk))
                    written = wintypes.DWORD(0)
                    ov = _OVERLAPPED()
                    _kernel32.ResetEvent(self._write_event)
                    ov.hEvent = self._write_event

                    ok = _kernel32.WriteFile(
                        handle,
                        buf,
                        len(chunk),
                        ctypes.byref(written),
                        ctypes.byref(ov),
                    )
                    if ok:
                        offset += written.value
                        continue

                    err = ctypes.get_last_error()
                    if err == _ERROR_IO_PENDING:
                        res = _kernel32.GetOverlappedResult(
                            handle, ctypes.byref(ov), ctypes.byref(written), True
                        )
                        if not res:
                            err2 = ctypes.get_last_error()
                            raise ConnectionError(f"GetOverlappedResult(write) failed: {err2}")
                        offset += written.value
                    else:
                        raise ConnectionError(f"WriteFile failed: {err}")

        def close(self) -> None:
            handle = self._handle
            self._handle = None
            if handle is not None:
                _kernel32.CancelIoEx(handle, None)
                _kernel32.CloseHandle(handle)
            if self._read_event:
                _kernel32.CloseHandle(self._read_event)
                self._read_event = None
            if self._write_event:
                _kernel32.CloseHandle(self._write_event)
                self._write_event = None


def _connect_unix(address: str, timeout_s: float = 5.0) -> _UnixSocketTransport:
    deadline = time.monotonic() + timeout_s
    while True:
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)  # type: ignore[attr-defined]
            sock.connect(address)
            return _UnixSocketTransport(sock)
        except OSError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.025)


class _PendingWaiter:
    def __init__(self) -> None:
        self.event = threading.Event()
        self.reply: IpcEnvelope | None = None
        self.error: BaseException | None = None


class IpcClient:
    """Length-prefixed JSON `ipc_v1` client supporting cold sync & warm muxed modes."""

    def __init__(self, address: str) -> None:
        self.address = address
        self._transport: _Transport | None = None
        self._sync_lock = threading.Lock()
        self._reader_started = False
        self._reader_thread: threading.Thread | None = None
        self._pending_lock = threading.Lock()
        self._pending: dict[UUID, _PendingWaiter] = {}
        self._inbound: queue.Queue[IpcEnvelope | None] = queue.Queue()

    def connect(self, timeout_s: float = 5.0) -> None:
        if sys.platform == "win32" and self.address.startswith("\\\\.\\pipe\\"):
            self._transport = _WinOverlappedPipe.open(self.address, timeout_s=timeout_s)
        else:
            self._transport = _connect_unix(self.address, timeout_s=timeout_s)

    def start_reader(self) -> queue.Queue[IpcEnvelope | None]:
        """Starts background reader/demux thread for full-duplex warm worker mode."""
        if self._reader_started:
            return self._inbound
        self._reader_started = True
        self._reader_thread = threading.Thread(
            target=self._reader_loop,
            name="orbit-ipc-reader",
            daemon=True,
        )
        self._reader_thread.start()
        return self._inbound

    def _reader_loop(self) -> None:
        try:
            while True:
                env = self.recv_frame()
                msg_type = env.payload.get("type")
                if msg_type in ("ack", "error"):
                    with self._pending_lock:
                        waiter = self._pending.pop(env.correlation_id, None)
                        if waiter is None and msg_type == "ack":
                            acked = env.payload.get("acked_request_id")
                            if acked is not None:
                                try:
                                    waiter = self._pending.pop(UUID(str(acked)), None)
                                except ValueError:
                                    waiter = None
                    if waiter is not None:
                        waiter.reply = env
                        waiter.event.set()
                else:
                    self._inbound.put(env)
        except BaseException as exc:
            with self._pending_lock:
                for waiter in self._pending.values():
                    waiter.error = exc
                    waiter.event.set()
                self._pending.clear()
            self._inbound.put(None)

    def send_frame(self, envelope: IpcEnvelope) -> None:
        if self._transport is None:
            raise ConnectionError("IPC client is not connected")
        raw = envelope.model_dump_json().encode("utf-8")
        if len(raw) > MAX_IPC_FRAME_BYTES:
            raise OrbitError(
                code="IPC_FRAME_TOO_LARGE",
                message=f"frame size {len(raw)} exceeds {MAX_IPC_FRAME_BYTES} bytes",
                retryable=False,
            )
        header = struct.pack(">I", len(raw))
        self._transport.write_all(header + raw)

    def recv_frame(self) -> IpcEnvelope:
        if self._transport is None:
            raise ConnectionError("IPC client is not connected")
        header = self._transport.read_exact(4)
        (length,) = struct.unpack(">I", header)
        if length > MAX_IPC_FRAME_BYTES:
            raise OrbitError(
                code="IPC_FRAME_TOO_LARGE",
                message=f"incoming frame size {length} exceeds {MAX_IPC_FRAME_BYTES} bytes",
                retryable=False,
            )
        payload = self._transport.read_exact(length)
        return IpcEnvelope.model_validate_json(payload)

    def request(self, envelope: IpcEnvelope, timeout_s: float = 30.0) -> IpcEnvelope:
        if not self._reader_started:
            with self._sync_lock:
                self.send_frame(envelope)
                reply = self.recv_frame()
        else:
            waiter = _PendingWaiter()
            with self._pending_lock:
                self._pending[envelope.correlation_id] = waiter
            try:
                self.send_frame(envelope)
            except BaseException:
                with self._pending_lock:
                    self._pending.pop(envelope.correlation_id, None)
                raise
            if not waiter.event.wait(timeout_s):
                with self._pending_lock:
                    self._pending.pop(envelope.correlation_id, None)
                raise TimeoutError(f"IPC request timed out after {timeout_s}s")
            if waiter.error is not None:
                raise ConnectionError(f"IPC reader closed: {waiter.error}") from waiter.error
            assert waiter.reply is not None
            reply = waiter.reply

        if reply.payload.get("type") == "error":
            api_err = ApiErrorResponse.model_validate(reply.payload["error"])
            raise error_from_api(api_err)
        return reply

    def close(self) -> None:
        if self._transport is not None:
            self._transport.close()
            self._transport = None

    def __enter__(self) -> IpcClient:
        self.connect()
        return self

    def __exit__(self, *_: Any) -> None:
        self.close()
