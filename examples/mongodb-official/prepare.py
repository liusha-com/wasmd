"""Prepare the reusable WASI driver used by this example."""
from pathlib import Path
import runpy

script = Path(__file__).resolve().parents[2] / "bindings/rust/wasmd-mongodb/prepare.py"
runpy.run_path(str(script), run_name="__main__")
