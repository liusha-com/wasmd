"""Isolated real-process checks; only spawn is a supported application pattern."""
import argparse
import multiprocessing as mp
import os
from wasmd import Engine, Instance, Library, Module, Store, UsageError, _abi
from fixtures import HELLO


def spawned_child(connection, library, backend):
    try:
        with Engine(Library(library), backend=backend) as engine:
            with Module(engine, HELLO) as module, Store(engine, fuel=1000) as store:
                with Instance(module, store) as instance:
                    result = instance.call("answer")
        connection.send(("ok", result))
    except BaseException as error:
        connection.send(("error", repr(error)))
    finally:
        connection.close()


def forked_child(connection, library, inherited_store):
    try:
        for operation in (lambda: Library(library), lambda: inherited_store.set_fuel(1), inherited_store.close):
            try:
                operation()
            except UsageError:
                continue
            raise AssertionError("forked child accepted inherited native state")
        connection.send(("ok", "fork rejected"))
    except BaseException as error:
        connection.send(("error", repr(error)))
    finally:
        connection.close()


def run_child(method, target, *args):
    context = mp.get_context(method)
    parent, child = context.Pipe(duplex=False)
    process = context.Process(target=target, args=(child, *args))
    process.start()
    child.close()
    try:
        if not parent.poll(20):
            raise AssertionError(f"{method} child timed out")
        outcome = parent.recv()
        process.join(20)
        if process.is_alive() or process.exitcode != 0 or outcome[0] != "ok":
            raise AssertionError(f"{method} failed: {outcome}, exit={process.exitcode}")
        return outcome[1]
    finally:
        if process.is_alive():
            process.terminate()
            process.join(5)
        parent.close()
        if not process.is_alive():
            process.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("library")
    parser.add_argument("--backend", choices=["interpreter", "cranelift"], default="interpreter")
    args = parser.parse_args()
    with Engine(Library(args.library), backend=args.backend) as engine:
        with Module(engine, HELLO) as module, Store(engine, fuel=1000) as store:
            with Instance(module, store) as instance:
                assert run_child("spawn", spawned_child, args.library, args.backend) == (42,)
                print("spawn: independent child answer=42")
                if os.name == "posix" and "fork" in mp.get_all_start_methods():
                    # The inherited loader mutex is deliberately locked. The child
                    # must reject by PID before trying to acquire this inherited lock.
                    with _abi._lock:
                        assert run_child("fork", forked_child, args.library, store) == "fork rejected"
                    print("fork: inherited handles and library rejected before loader lock")
                assert instance.call("answer") == (42,)
                print("parent: original instance remains usable")


if __name__ == "__main__":
    main()
