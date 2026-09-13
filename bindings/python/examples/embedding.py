"""Store-owned callback and copy-only linear memory."""
import argparse
from wasmd import Engine, Instance, Library, Module, Store, ValType

parser = argparse.ArgumentParser()
parser.add_argument("library")
parser.add_argument("--backend", choices=["interpreter", "cranelift"], default="interpreter")
args = parser.parse_args()
wasm = bytes.fromhex("0061736d0100000001060160017e017e02070101680166000003020100050401010102070b020372756e0001016d02000a08010600200010000b")
with Engine(Library(args.library), backend=args.backend, memory_pages=2) as engine:
    with Module(engine, wasm) as module, Store(engine, fuel=10000) as store:
        store.define_host("h", "f", [ValType.I64], [ValType.I64], lambda n: (n + 1,))
        with Instance(module, store, linked=True) as instance:
            answer = instance.call("run", 41)[0]
            instance.memory_write("m", 0, b"hello")
            assert instance.memory_read("m", 0, 5) == b"hello"
            assert instance.memory_grow("m", 1) == 1
            print(f"wasmd Python: host={answer} memory=ok")
