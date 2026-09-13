"""Loader failures are tested without calling a guessed foreign function address."""
import unittest
from unittest.mock import patch
from wasmd import _abi


class Function:
    def __init__(self, result):
        self.result = result

    def __call__(self):
        return self.result


class FakeLibrary:
    def __init__(self, version=0x10001, missing=None):
        for name in _abi.PROTOTYPES:
            if name != missing:
                setattr(self, "wasmd_v1_" + name, Function(version if name == "abi_version" else 0))


class LoaderTests(unittest.TestCase):
    def native(self, library):
        # Do not keep fake objects in the production library residency list.
        with patch.object(_abi.C, "CDLL", return_value=library), patch.object(_abi, "_resident", []):
            return _abi.Native("test-only-library")

    def test_missing_version_symbol_is_import_error(self):
        with self.assertRaisesRegex(ImportError, "wasmd_v1_abi_version"):
            self.native(FakeLibrary(missing="abi_version"))

    def test_missing_required_entry_is_import_error(self):
        with self.assertRaisesRegex(ImportError, "wasmd_v1_memory_read"):
            self.native(FakeLibrary(missing="memory_read"))

    def test_incompatible_versions_rejected_before_entry_binding(self):
        for version in (0x10000, 0x20001):
            with self.assertRaisesRegex(ImportError, "major 1, minor >= 1"):
                self.native(FakeLibrary(version, missing="engine_new"))

    def test_compatible_minor_and_all_prototypes(self):
        library = FakeLibrary(0x10002)
        native = self.native(library)
        self.assertEqual(native.version, 0x10002)
        for name, args in _abi.PROTOTYPES.items():
            self.assertEqual(native.functions[name].argtypes, args)
            self.assertIs(native.functions[name].restype, _abi.U32)

    def test_free_threaded_python_rejected_before_loading(self):
        with patch.object(_abi.sys, "_is_gil_enabled", return_value=False, create=True), patch.object(_abi.C, "CDLL") as loader:
            with self.assertRaisesRegex(ImportError, "free-threaded"):
                _abi.Native("test-only-library")
            loader.assert_not_called()

    def test_layout_rejected_before_loading(self):
        sizeof = _abi.C.sizeof
        def wrong_size(value):
            return 20 if value is _abi.CValue else sizeof(value)
        with patch.object(_abi.C, "sizeof", side_effect=wrong_size), patch.object(_abi.C, "CDLL") as loader:
            with self.assertRaisesRegex(ImportError, "layout"):
                _abi.Native("test-only-library")
            loader.assert_not_called()
