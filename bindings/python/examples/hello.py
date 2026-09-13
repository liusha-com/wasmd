"""Run with an explicit native library path; never downloads or finds one implicitly."""
import argparse
from wasmd import Engine, Instance, Library, Module, Store

parser = argparse.ArgumentParser()
parser.add_argument("library")
parser.add_argument("--backend", choices=["interpreter", "cranelift"], default="interpreter")
args = parser.parse_args()
wasm = bytes.fromhex("0061736d010000000105016000017f03020100070a0106616e7377657200000a06010400412a0b")
with Engine(Library(args.library), backend=args.backend) as engine:
    with Module(engine, wasm) as module, Store(engine, fuel=1000) as store:
        with Instance(module, store) as instance:
            print(f"wasmd Python: answer={instance.call('answer')[0]}")
