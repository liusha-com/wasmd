import copy
import ctypes as C
import gc
import os
from pathlib import Path
import pickle
import re
import threading
import unittest
from unittest.mock import patch
import weakref

from wasmd import Engine, Instance, Library, Module, Status, Store, UsageError, ValType as T, Value, WasmdError
from wasmd import _abi
from fixtures import HELLO, HOST, VOID, module


LIBRARY = os.environ["WASMD_LIBRARY"]
BACKEND = os.environ.get("WASMD_TEST_BACKEND", "interpreter")


class BindingTests(unittest.TestCase):
    def enterContext(self, context):
        # unittest's built-in helper starts at 3.11; keep this suite 3.10-compatible.
        value = context.__enter__()
        self.addCleanup(context.__exit__, None, None, None)
        return value

    def setUp(self):
        self.library = Library(LIBRARY)
        self.engine = self.enterContext(Engine(self.library, backend=BACKEND))
        self.store = self.enterContext(Store(self.engine, fuel=100000))

    def instance(self, data=HELLO, **kwargs):
        compiled = self.enterContext(Module(self.engine, data))
        return self.enterContext(Instance(compiled, self.store, **kwargs))

    def assert_status(self, status, function, *args, **kwargs):
        with self.assertRaises(WasmdError) as error:
            function(*args, **kwargs)
        self.assertEqual(error.exception.status, status)
        return error.exception

    def test_hello_context_and_abi(self):
        self.assertEqual(self.library.abi_version, 0x10001)
        self.assertEqual(self.instance().call("answer"), (42,))
        self.assertIs(Library(LIBRARY)._native, self.library._native)

    def test_compatibility_versions(self):
        for version in (0, 0x10000, 0x20001):
            with self.assertRaises(ImportError):
                _abi.check_version(version)
        for version in (0x10001, 0x10002, 0x1FFFF):
            _abi.check_version(version)

    def test_layout_and_independent_inventory(self):
        self.assertEqual((C.sizeof(_abi.CValue), C.alignment(_abi.CValue)), (16, 8))
        self.assertEqual([getattr(_abi.CValue, f).offset for f in ("tag", "reserved", "bits")], [0, 4, 8])
        self.assertEqual(C.sizeof(_abi.CALLBACK), 8)
        baseline = (Path(__file__).resolve().parents[3] / "crates/wasmd-c-api/abi/v1.1.txt").read_text()
        self.assertEqual(_abi.CALLBACK._restype_, _abi.U32)
        self.assertEqual(_abi.CALLBACK._argtypes_, (_abi.U64, _abi.PV, _abi.SIZE, _abi.PV, _abi.SIZE))
        for status in Status:
            name = "WASMD_OK" if status == Status.OK else "WASMD_ERROR_" + status.name
            self.assertIn(f"#define {name} UINT32_C({int(status)})", baseline)
        prototypes = dict(re.findall(r"uint32_t WASMD_CALL wasmd_v1_(\w+)\(([^)]*)\);", baseline))
        self.assertEqual(set(prototypes), set(_abi.PROTOTYPES))
        mapping = {"uint32_t": _abi.U32, "uint64_t": _abi.U64, "size_t": _abi.SIZE,
                   "uint64_t*": _abi.P64, "uint32_t*": _abi.P32, "size_t*": _abi.PSIZE,
                   "uint8_t*": _abi.P8, "wasmd_val_t*": _abi.PV, "wasmd_host_callback_t": _abi.CALLBACK}
        for name, parameters in prototypes.items():
            expected = [] if parameters == "void" else [mapping[item.replace("const ", "").replace(" ", "")] for item in parameters.split(",")]
            self.assertEqual(_abi.PROTOTYPES[name], expected, name)

    def test_exact_integer_and_float_bits(self):
        fixture = module((0x7F, 0x7E, 0x7D, 0x7C), (0x7F, 0x7E, 0x7D, 0x7C), b"\x20\x00\x20\x01\x20\x02\x20\x03")
        instance = self.instance(fixture)
        values = (Value(T.I32, 0xFFFFFFFF), Value(T.I64, 0x8000000000000000), Value(T.F32, 0x7FC01234), Value(T.F64, 0x8000000000000000))
        self.assertEqual(instance.call_values("run", *values), values)
        self.assertEqual(instance.call("run", -4, -9, 1.5, 2.25), (-4, -9, 1.5, 2.25))

    def test_numeric_validation(self):
        instance = self.instance(module((0x7F,), (0x7F,), b"\x20\x00"))
        for value in (True, "1", 1.2, 1 << 31, -(1 << 31) - 1, Value(T.I64, 1)):
            with self.assertRaises((ValueError, TypeError)):
                instance.call("run", value)
        with self.assertRaises(TypeError):
            instance.call("run")
        with self.assertRaises(ValueError):
            Value(T.F32, 1 << 32)
        self.assertEqual(instance.call("run", 12), (12,))

    def test_void_signature_does_not_execute_and_call_runs_once(self):
        calls = []
        self.store.define_host("h", "f", [], [], lambda: calls.append(1) or ())
        instance = self.instance(VOID, linked=True)
        self.assertEqual(instance.signature("run"), ((), ()))
        self.assertEqual(calls, [])
        self.assertEqual(instance.call("run"), ())
        self.assertEqual(calls, [1])

    def test_host_opt_in_and_start(self):
        calls = []
        self.store.define_host("h", "f", [], [], lambda: calls.append(1) or ())
        compiled = self.enterContext(Module(self.engine, module((), (), b"\x10\x00", host=True, start=True)))
        self.assert_status(Status.LINK, Instance, compiled, self.store)
        self.enterContext(Instance(compiled, self.store, linked=True))
        self.assertEqual(calls, [1])

    def test_host_roundtrip_and_duplicate(self):
        self.store.define_host("h", "f", [T.I64], [T.I64], lambda value: (value + 1,))
        with self.assertRaises(ValueError):
            self.store.define_host("h", "f", [T.I64], [T.I64], lambda value: (value,))
        self.assertEqual(self.instance(HOST, linked=True).call("run", 41), (42,))

    def test_callback_root_survives_gc_and_releases_on_close(self):
        class Callback:
            def __call__(self, value):
                return (value + 1,)
        callback = Callback()
        reference = weakref.ref(callback)
        self.store.define_host("h", "f", [T.I64], [T.I64], callback)
        del callback
        gc.collect()
        self.assertIsNotNone(reference())
        instance = self.instance(HOST, linked=True)
        self.assertEqual(instance.call("run", 2), (3,))
        self.store.close()
        gc.collect()
        self.assertIsNone(reference())
        with self.assertRaises(UsageError):
            instance.call("run", 2)

    def test_callback_exceptions_never_cross_ffi(self):
        for exception in (ValueError("host failure"), KeyboardInterrupt(), SystemExit(4)):
            with Store(self.engine, fuel=1000) as store, Module(self.engine, HOST) as compiled:
                def fail(value):
                    raise exception
                store.define_host("h", "f", [T.I64], [T.I64], fail)
                with Instance(compiled, store, linked=True) as instance:
                    error = self.assert_status(Status.TRAP, instance.call, "run", 3)
                    self.assertIs(error.__cause__, exception)
                    self.assertIsNone(store._native.local.callback_error)

    def test_start_exception_is_link_error(self):
        def fail():
            raise RuntimeError("start failed")
        self.store.define_host("h", "f", [], [], fail)
        compiled = self.enterContext(Module(self.engine, module((), (), b"\x10\x00", host=True, start=True)))
        error = self.assert_status(Status.LINK, Instance, compiled, self.store, linked=True)
        self.assertIsInstance(error.__cause__, RuntimeError)

    def test_failed_close_retains_callback_roots(self):
        self.store.define_host("h", "f", [T.I64], [T.I64], lambda value: (value,))
        token = self.store._id
        with patch.object(self.store._native, "invoke", side_effect=WasmdError(Status.BUSY, "busy")):
            self.assert_status(Status.BUSY, self.store.close)
        self.assertFalse(self.store.closed)
        self.assertEqual(len(self.store._native.callbacks[token]), 1)
        self.store.close()
        self.assertNotIn(token, self.store._native.callbacks)

    def test_registration_limits_and_types(self):
        with self.assertRaises(TypeError):
            self.store.define_host("h", "f", [1], [], lambda: ())
        with self.assertRaises(ValueError):
            self.store.define_host("h", "f", [T.I32] * 257, [], lambda: ())
        for i in range(64):
            self.store.define_host("h", str(i), [], [], lambda: ())
        with self.assertRaises(ValueError):
            self.store.define_host("h", "overflow", [], [], lambda: ())

    def test_missing_library_and_no_backend_fallback(self):
        with self.assertRaises(FileNotFoundError):
            Library(Path(LIBRARY).with_name("wasmd-missing-test-library"))
        with self.assertRaises(ValueError):
            Engine(self.library, backend="auto")
        if os.environ.get("WASMD_TEST_LIBRARY_MODE") == "interpreter":
            self.assert_status(Status.UNSUPPORTED, Engine, self.library, backend="cranelift")

    def test_callback_bad_results_become_traps(self):
        for result in (None, 42, (), (1, 2), (True,), (1 << 64,), (Value(T.I32, 1),)):
            with Store(self.engine, fuel=1000) as store, Module(self.engine, HOST) as compiled:
                store.define_host("h", "f", [T.I64], [T.I64], lambda value: result)
                with Instance(compiled, store, linked=True) as instance:
                    self.assert_status(Status.TRAP, instance.call, "run", 0)

    def test_reentry_cannot_close_or_create_resources(self):
        def callback(value):
            with self.assertRaises(UsageError):
                self.store.close()
            with self.assertRaises(UsageError):
                Engine(self.library)
            with self.assertRaises(UsageError):
                self.store.set_fuel(50)
            return (value,)
        self.store.define_host("h", "f", [T.I64], [T.I64], callback)
        self.assertEqual(self.instance(HOST, linked=True).call("run", 4), (4,))
        self.assertFalse(self.store.closed)

    def test_memory_copy_growth_and_failure_atomicity(self):
        instance = self.instance(module(memory=True))
        data = bytearray(b"abcd")
        instance.memory_write("m", 65532, data)
        data[:] = b"xxxx"
        self.assertEqual(instance.memory_read("m", 65532, 4), b"abcd")
        self.assert_status(Status.TRAP, instance.memory_write, "m", 65534, b"FAIL")
        self.assertEqual(instance.memory_read("m", 65532, 4), b"abcd")
        self.assertEqual(instance.memory_read("m", 65536, 0), b"")
        self.assertEqual(instance.memory_grow("m", 1), 1)
        self.assertEqual(instance.memory_size("m"), 2)
        self.assertEqual(instance.memory_read("m", 65536, 4), bytes(4))
        self.assert_status(Status.LIMIT, instance.memory_grow, "m", 1)

    def test_closed_parents_and_idempotent_close(self):
        instance = self.instance()
        self.engine.close()
        instance._module.close()
        self.assertEqual(instance.call("answer"), (42,))
        instance.close()
        instance.close()
        with self.assertRaises(UsageError):
            instance.call("answer")

    def test_cross_engine_rejected(self):
        with Engine(self.library, backend=BACKEND) as other, Module(other, HELLO) as compiled:
            with self.assertRaises(UsageError):
                Instance(compiled, self.store)

    def test_foreign_thread_rejected_and_independent_threads_work(self):
        failures = []
        instance = self.instance()
        def worker():
            try:
                with self.assertRaises(UsageError):
                    instance.call("answer")
                with self.assertRaises(UsageError):
                    self.store.close()
                with Engine(self.library, backend=BACKEND) as engine, Module(engine, HELLO) as compiled, Store(engine, fuel=1000) as store, Instance(compiled, store) as child:
                    self.assertEqual(child.call("answer"), (42,))
            except BaseException as error:
                failures.append(error)
        thread = threading.Thread(target=worker)
        thread.start()
        thread.join(15)
        self.assertFalse(thread.is_alive())
        self.assertEqual(failures, [])

    def test_process_affinity_rejects_before_ffi(self):
        with patch("os.getpid", return_value=os.getpid() + 1):
            with self.assertRaises(UsageError):
                Library(LIBRARY)
            with self.assertRaises(UsageError):
                self.store.set_fuel(1)

    def test_no_copy_pickle_or_gc_finalizer(self):
        for function in (copy.copy, copy.deepcopy, pickle.dumps):
            with self.assertRaises(TypeError):
                function(self.store)
        self.assertFalse(hasattr(self.store, "__del__"))

    def test_input_limits_and_no_implicit_coercion(self):
        for kwargs in ({"fuel": -1}, {"fuel": True}, {"fuel": 1 << 64}):
            with self.assertRaises((TypeError, ValueError)):
                Store(self.engine, **kwargs)
        instance = self.instance(module(memory=True))
        for function, args in ((instance.memory_read, ("m", -1, 1)), (instance.memory_read, ("m", 0, 16 * 1024 * 1024 + 1)), (instance.memory_grow, ("m", -1)), (instance.memory_write, ("m", 0, "text")), (instance.signature, ("\u754c" * 4096,))):
            with self.assertRaises((ValueError, TypeError)):
                function(*args)

    def test_fuel_compile_trap_and_unsupported_errors(self):
        self.assert_status(Status.COMPILE, Module, self.engine, b"not wasm")
        instance = self.instance()
        self.store.set_fuel(0)
        self.assert_status(Status.FUEL, instance.call, "answer")
        self.store.set_fuel(1000)
        self.assertEqual(instance.call("answer"), (42,))
        self.assert_status(Status.TRAP, self.instance(module((), (), b"\x00")).call, "run")
        refs = self.instance(module((), (0x70,), b"\xd0\x70"))
        self.assert_status(Status.UNSUPPORTED, refs.signature, "run")

    def test_unicode_export_name(self):
        self.assertEqual(self.instance(module(name="\u56de\u7b54")).call("\u56de\u7b54"), (42,))

    def test_deterministic_cleanup_under_repetition(self):
        with self.assertRaisesRegex(RuntimeError, "application failure"):
            with Store(self.engine, fuel=1000) as failed_scope:
                failed_scope.define_host("h", "f", [], [], lambda: ())
                token = failed_scope._id
                raise RuntimeError("application failure")
        self.assertTrue(failed_scope.closed)
        self.assertNotIn(token, self.library._native.callbacks)
        for _ in range(300):
            with Module(self.engine, HELLO) as compiled, Store(self.engine, fuel=1000) as store, Instance(compiled, store) as instance:
                self.assertEqual(instance.call("answer"), (42,))


if __name__ == "__main__":
    unittest.main()
