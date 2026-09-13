"""Private ABI 1.1 declarations; never expose raw pointers as the public API."""

import ctypes as C
import os
from pathlib import Path
import platform
import sys
import threading
from enum import IntEnum


class Status(IntEnum):
    OK = 0
    ARGUMENT = 1
    HANDLE = 2
    OWNER = 3
    LIMIT = 4
    COMPILE = 5
    LINK = 6
    TRAP = 7
    FUEL = 8
    UNSUPPORTED = 9
    BUFFER = 10
    BUSY = 11
    PANIC = 12
    POISONED = 13


class WasmdError(RuntimeError):
    """Native failure, with stable numeric status and bounded diagnostic."""

    def __init__(self, status, message):
        self.status = Status(status) if status in Status._value2member_map_ else status
        super().__init__(f"wasmd status {int(status)}: {message}")


class UsageError(RuntimeError):
    """Closed, foreign-thread, forked, reentrant or mixed-library resource use."""


U8, U32, U64, SIZE = C.c_uint8, C.c_uint32, C.c_uint64, C.c_size_t
P8, P32, P64, PSIZE = C.POINTER(U8), C.POINTER(U32), C.POINTER(U64), C.POINTER(SIZE)


class CValue(C.Structure):
    _fields_ = [("tag", U32), ("reserved", U32), ("bits", U64)]


PV = C.POINTER(CValue)
CALLBACK = C.CFUNCTYPE(U32, U64, PV, SIZE, PV, SIZE)
# Explicit prototypes, including all size_t and uint64_t arguments. Cdecl on Windows.
PROTOTYPES = {
    "abi_version": [],
    "engine_new": [U32, P64],
    "engine_new_limits": [U32, U32, U32, U32, P64],
    "handle_delete": [U64],
    "instance_call": [U64, U64, P8, SIZE, PV, SIZE, PV, SIZE, PSIZE],
    "instance_new": [U64, U64, P64],
    "instance_new_linked": [U64, U64, P64],
    "instance_signature": [U64, U64, P8, SIZE, P32, SIZE, PSIZE, P32, SIZE, PSIZE],
    "last_error_code": [],
    "last_error_message": [P8, SIZE, PSIZE],
    "memory_grow": [U64, U64, P8, SIZE, U64, P64],
    "memory_read": [U64, U64, P8, SIZE, U64, P8, SIZE],
    "memory_size": [U64, U64, P8, SIZE, P64],
    "memory_write": [U64, U64, P8, SIZE, U64, P8, SIZE],
    "module_compile": [U64, P8, SIZE, P64],
    "store_define_host": [U64, P8, SIZE, P8, SIZE, P32, SIZE, P32, SIZE, CALLBACK, U64],
    "store_new": [U64, U64, P64],
    "store_set_fuel": [U64, U64],
}


def check_version(version):
    if version >> 16 != 1 or version & 0xFFFF < 1:
        raise ImportError(f"wasmd requires C ABI major 1, minor >= 1; got {version:#x}")


class Native:
    def __init__(self, path):
        if platform.python_implementation() != "CPython" or C.sizeof(C.c_void_p) != 8:
            raise ImportError("wasmd requires 64-bit CPython")
        if hasattr(sys, "_is_gil_enabled") and not sys._is_gil_enabled():
            raise ImportError("free-threaded Python is not supported by this binding")
        layout = (
            C.sizeof(SIZE), C.sizeof(CValue), C.alignment(CValue),
            CValue.tag.offset, CValue.reserved.offset, CValue.bits.offset,
            C.sizeof(CALLBACK),
        )
        if layout != (8, 16, 8, 0, 4, 8, 8):
            raise ImportError("incompatible wasmd value layout")
        self.pid = os.getpid()
        self.dll = C.CDLL(str(path))
        # Retain even rejected libraries: live unload/reload is outside ABI 1.1.
        _resident.append(self.dll)
        version = self._symbol("abi_version")
        version.argtypes, version.restype = [], U32
        self.version = version()
        check_version(self.version)
        self.functions = {}
        for name, args in PROTOTYPES.items():
            function = self._symbol(name)
            function.argtypes, function.restype = args, U32
            self.functions[name] = function
        self.local = threading.local()
        # Native imports can outlive Python Store wrappers. Only successful native
        # Store deletion releases these roots, never GC or a foreign-thread finalizer.
        self.callbacks = {}

    def _symbol(self, name):
        symbol = "wasmd_v1_" + name
        try:
            return getattr(self.dll, symbol)
        except AttributeError as error:
            raise ImportError(f"native library is missing required C ABI symbol {symbol}") from error

    def ready(self):
        if os.getpid() != self.pid:
            raise UsageError("wasmd libraries/handles cannot be used after fork; use spawn")
        if getattr(self.local, "busy", False):
            raise UsageError("wasmd calls are non-reentrant, including inside host callbacks")

    def invoke(self, name, *args):
        self.ready()
        self.local.busy = True
        self.local.callback_error = None
        try:
            status = self.functions[name](*args)
            cause = self.local.callback_error
            if status:
                buffer, written = (U8 * 256)(), SIZE()
                diagnostic = self.functions["last_error_message"](buffer, 256, C.byref(written))
                message = bytes(buffer[:written.value - 1]).decode("utf-8", "replace") if diagnostic == 0 and 1 <= written.value <= 256 else "diagnostic unavailable"
                raise WasmdError(status, message) from cause
        finally:
            self.local.callback_error = None
            self.local.busy = False


_resident = []
_libraries = {}
_lock = threading.Lock()
_process = os.getpid()


def load(path):
    if os.getpid() != _process:
        raise UsageError("wasmd cannot load in a forked child; use multiprocessing spawn")
    # Never search cwd/PATH or download a binary implicitly. Caller supplies trusted code.
    path = Path(path).expanduser().resolve(strict=True)
    if not path.is_file():
        raise ValueError("native library path must name a file")
    key = os.path.normcase(str(path))
    with _lock:
        if key not in _libraries:
            _libraries[key] = Native(path)
        native = _libraries[key]
    native.ready()
    return native
