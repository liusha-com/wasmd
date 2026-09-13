"""Thread-bound Core embedding over an explicitly selected wasmd C ABI 1.1 library."""

import ctypes as C
import os
import threading
from ._abi import CALLBACK, CValue, SIZE, U8, U32, U64, UsageError, WasmdError, Status, load
from ._values import ValType, Value, data_buffer, decode, encode, integer, name_buffer, types

__all__ = ["Library", "Engine", "Module", "Store", "Instance", "ValType", "Value", "Status", "WasmdError", "UsageError"]
__version__ = "0.1.0"


class Library:
    """Load a trusted DLL/SO/dylib by explicit path; kept resident until process exit."""

    def __init__(self, path):
        self._native = load(path)

    @property
    def abi_version(self):
        return self._native.version


class _Handle:
    def _prepare(self, native):
        native.ready()
        self._native = native
        self._thread = threading.current_thread()
        self._pid = os.getpid()
        self._id = 0

    def _check_thread(self):
        if self._pid != os.getpid() or self._thread is not threading.current_thread():
            raise UsageError("resource belongs to another OS thread/process")
        self._native.ready()

    def _check(self):
        self._check_thread()
        if not self._id:
            raise UsageError("resource is closed")

    @property
    def closed(self):
        return not self._id

    def close(self):
        """Idempotent on its owner thread. On failure, retains ownership for retry."""
        self._check_thread()
        if self._id:
            self._native.invoke("handle_delete", self._id)
            self._id = 0

    def __enter__(self):
        self._check()
        return self

    def __exit__(self, *_):
        self.close()

    def __copy__(self):
        raise TypeError("wasmd handles cannot be copied")

    def __deepcopy__(self, memo):
        raise TypeError("wasmd handles cannot be copied")

    def __reduce_ex__(self, protocol):
        raise TypeError("wasmd handles cannot be pickled")


class Engine(_Handle):
    """Core engine with explicit backend and bounded resource configuration."""

    def __init__(self, library, *, backend="interpreter", memory_pages=256, call_depth=128, value_stack=65536):
        if not isinstance(library, Library):
            raise TypeError("library must be Library")
        if backend not in ("interpreter", "cranelift"):
            raise ValueError("backend must be interpreter or cranelift")
        integer(memory_pages, 0, 256, "memory_pages")
        integer(call_depth, 1, 128, "call_depth")
        integer(value_stack, 1, 65536, "value_stack")
        self._prepare(library._native)
        output = U64()
        self._native.invoke("engine_new_limits", int(backend == "cranelift"), memory_pages, call_depth, value_stack, C.byref(output))
        self._id = output.value


class Module(_Handle):
    """Compile owned Core binary bytes; not WAT, a component or an implicit file read."""

    def __init__(self, engine, wasm):
        if not isinstance(engine, Engine):
            raise TypeError("engine must be Engine")
        engine._check()
        data = data_buffer(wasm)
        self._prepare(engine._native)
        self._engine = engine
        output = U64()
        self._native.invoke("module_compile", engine._id, data, len(data), C.byref(output))
        self._id = output.value


class Store(_Handle):
    """Finite-fuel Store. Host callbacks stay pinned until successful close()."""

    def __init__(self, engine, *, fuel):
        if not isinstance(engine, Engine):
            raise TypeError("engine must be Engine")
        engine._check()
        integer(fuel, 0, (1 << 64) - 1, "fuel")
        self._prepare(engine._native)
        self._engine = engine
        self._callbacks = []
        self._names = set()
        output = U64()
        self._native.invoke("store_new", engine._id, fuel, C.byref(output))
        self._id = output.value
        self._native.callbacks[self._id] = self._callbacks

    def close(self):
        token = self._id
        super().close()
        if token:
            self._native.callbacks.pop(token, None)
            self._callbacks.clear()
            self._names.clear()

    def set_fuel(self, fuel):
        self._check()
        integer(fuel, 0, (1 << 64) - 1, "fuel")
        self._native.invoke("store_set_fuel", self._id, fuel)

    def define_host(self, module, name, params, results, callback):
        """Register explicit synchronous numeric import; return tuple/list of results.

        Every Python BaseException becomes a native host trap (LINK for start).
        The resulting WasmdError chains the original exception on the calling thread.
        """
        self._check()
        namespace, field = name_buffer(module), name_buffer(name)
        params, results = types(params), types(results)
        if not callable(callback):
            raise TypeError("callback must be callable")
        if (module, name) in self._names or len(self._callbacks) >= 64:
            raise ValueError("duplicate import or 64 callback limit reached")
        native = self._native

        def bridge(context, args, nargs, outputs, noutputs):
            try:
                if nargs != len(params) or noutputs != len(results):
                    raise RuntimeError("native callback arity mismatch")
                values = tuple(decode(args[i], kind).value for i, kind in enumerate(params))
                returned = callback(*values)
                if not isinstance(returned, (tuple, list)) or len(returned) != len(results):
                    raise TypeError("host callback must return a tuple/list with exact result arity")
                encoded = tuple(encode(kind, item) for kind, item in zip(results, returned))
                for i, item in enumerate(encoded):
                    outputs[i] = item
                return 0
            except BaseException as error:
                native.local.callback_error = error
                return 1

        thunk = CALLBACK(bridge)
        # Root BEFORE registration. Unexpected interruption keeps the root until
        # close rather than risking a dangling native function pointer.
        self._callbacks.append(thunk)
        try:
            self._native.invoke("store_define_host", self._id, namespace, len(namespace), field, len(field), (U32 * len(params))(*params), len(params), (U32 * len(results))(*results), len(results), thunk, 0)
        except WasmdError:
            self._callbacks.remove(thunk)
            raise
        self._names.add((module, name))


class Instance(_Handle):
    """Instance tied to its Store; host imports require explicit linked=True."""

    def __init__(self, module, store, *, linked=False):
        if not isinstance(module, Module) or not isinstance(store, Store):
            raise TypeError("expected Module and Store")
        if type(linked) is not bool:
            raise TypeError("linked must be bool")
        module._check()
        store._check()
        if module._native is not store._native or module._engine is not store._engine:
            raise UsageError("Module and Store must belong to the same Engine")
        self._prepare(store._native)
        self._store = store
        self._module = module
        output = U64()
        self._native.invoke("instance_new_linked" if linked else "instance_new", module._id, store._id, C.byref(output))
        self._id = output.value

    def _execution(self):
        self._check()
        self._store._check()

    def signature(self, name):
        """Return (parameter types, result types), without executing even void exports."""
        self._execution()
        name = name_buffer(name)
        params, results, plen, rlen = (U32 * 256)(), (U32 * 256)(), SIZE(), SIZE()
        self._native.invoke("instance_signature", self._id, self._store._id, name, len(name), params, 256, C.byref(plen), results, 256, C.byref(rlen))
        if plen.value > 256 or rlen.value > 256:
            raise RuntimeError("native signature exceeds ABI limits")
        return tuple(ValType(v) for v in params[:plen.value]), tuple(ValType(v) for v in results[:rlen.value])

    def call_values(self, name, *arguments):
        """Invoke exactly once, returning exact-bit Value objects."""
        params, results = self.signature(name)
        if len(arguments) != len(params):
            raise TypeError("argument count does not match function signature")
        inputs = (CValue * len(params))(*(encode(kind, value) for kind, value in zip(params, arguments)))
        outputs, written = (CValue * len(results))(), SIZE()
        name = name_buffer(name)
        self._native.invoke("instance_call", self._id, self._store._id, name, len(name), inputs, len(inputs), outputs, len(outputs), C.byref(written))
        if written.value != len(results):
            raise RuntimeError("native result count differs from signature")
        return tuple(decode(value, kind) for value, kind in zip(outputs, results))

    def call(self, name, *arguments):
        """Return a tuple of signed Python ints/floats, including () for void."""
        return tuple(value.value for value in self.call_values(name, *arguments))

    def memory_size(self, name):
        self._execution()
        name, pages = name_buffer(name), U64()
        self._native.invoke("memory_size", self._id, self._store._id, name, len(name), C.byref(pages))
        return pages.value

    def memory_grow(self, name, pages):
        self._execution()
        integer(pages, 0, (1 << 64) - 1, "pages")
        name, previous = name_buffer(name), U64()
        self._native.invoke("memory_grow", self._id, self._store._id, name, len(name), pages, C.byref(previous))
        return previous.value

    def memory_read(self, name, offset, length):
        self._execution()
        integer(offset, 0, (1 << 64) - 1, "offset")
        integer(length, 0, 16 * 1024 * 1024, "length")
        name, output = name_buffer(name), (U8 * length)()
        self._native.invoke("memory_read", self._id, self._store._id, name, len(name), offset, output, length)
        return bytes(output)

    def memory_write(self, name, offset, data):
        self._execution()
        integer(offset, 0, (1 << 64) - 1, "offset")
        name, data = name_buffer(name), data_buffer(data)
        self._native.invoke("memory_write", self._id, self._store._id, name, len(name), offset, data, len(data))
