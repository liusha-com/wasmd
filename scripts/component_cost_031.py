#!/usr/bin/env python3
"""Generate controlled fixtures and retain every M28.7 paired timing sample."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import random
import statistics
import subprocess
from interop_031 import executable_path, platform_tools

ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def summarize(rows):
    grouped = {}
    for row in rows:
        key = (row['backend'], row['case'], row['phase'])
        samples = grouped.setdefault(key, {})
        if row['batch'] in samples or row['total_ns'] <= 0 or row['iterations'] <= 0:
            raise ValueError('invalid or duplicate sample')
        samples[row['batch']] = row['total_ns'] / row['iterations']
    expected = {(backend, case, phase) for backend in ('interpreter', 'cranelift')
                for case in ('map-0', 'list-0', 'map-32', 'list-32', 'annotated', 'plain')
                for phase in ('compile', 'instantiate', 'invoke')}
    if set(grouped) != expected or any(set(v) != set(range(31)) for v in grouped.values()):
        raise ValueError('incomplete 31-pair matrix')
    result = {'measurements': [], 'paired_ratios': []}
    for (backend, case, phase), samples in sorted(grouped.items()):
        values = sorted(samples.values())
        result['measurements'].append(dict(backend=backend, case=case, phase=phase,
            median_ns=statistics.median(values), p95_ns=values[29], min_ns=values[0], max_ns=values[-1]))
    rng = random.Random(287)
    for backend in ('interpreter', 'cranelift'):
        for phase in ('compile', 'instantiate', 'invoke'):
            for treatment, control in [('map-0', 'list-0'), ('map-32', 'list-32'), ('annotated', 'plain')]:
                a, b = grouped[backend, treatment, phase], grouped[backend, control, phase]
                ratios = [a[i] / b[i] for i in range(31)]
                bootstrap = sorted(statistics.median(rng.choices(ratios, k=31)) for _ in range(2000))
                result['paired_ratios'].append(dict(backend=backend, phase=phase, treatment=treatment,
                    control=control, median_ratio=statistics.median(ratios), ci95=[bootstrap[49], bootstrap[1949]]))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--probe', type=executable_path, required=True)
    parser.add_argument('--wasm-tools', type=executable_path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    probe, tools = args.probe, args.wasm_tools
    pin = platform_tools(json.loads((ROOT / 'examples/interop/m28-6/toolchain.json').read_text()))['wasm_tools']
    if digest(tools) != pin['sha256']:
        raise ValueError('wasm-tools identity mismatch')
    map_source = (ROOT / 'crates/wasmd/tests/fixtures/map-fuzz-echo.wat').read_text()
    plain = '''(component (import "api" (instance $i (export "value" (func (result u32)))))
      (export "api" (instance $i)))'''
    annotated = plain.replace('(import "api"', '(import "api" (implements "test:cost/api") (external-id "urn:m28:cost")')
    sources = {'map-0': map_source, 'map-32': map_source,
               'list-0': map_source.replace('(map string (list u8))', '(list (tuple string (list u8)))'),
               'list-32': map_source.replace('(map string (list u8))', '(list (tuple string (list u8)))'),
               'plain': plain, 'annotated': annotated}
    commands = []
    for name, source in sources.items():
        wat, wasm = out / (name + '.wat'), out / (name + '.wasm')
        wat.write_bytes(source.encode())
        command = [str(tools), 'parse', str(wat), '-o', str(wasm)]
        subprocess.run(command, check=True, capture_output=True)
        commands.append(command)
    command = [str(probe), str(out)]
    with (out / 'samples.jsonl').open('wb') as stdout, (out / 'stderr.log').open('wb') as stderr:
        subprocess.run(command, stdout=stdout, stderr=stderr, check=True, timeout=600)
    rows = [json.loads(line) for line in (out / 'samples.jsonl').read_text().splitlines()]
    report = summarize(rows)
    report.update(schema=1, platform=platform.platform(), processor=platform.processor(), samples=len(rows),
                  commands=commands + [command], warmup_batches=4, measured_batches=31,
                  probe_sha256=digest(probe), wasm_tools_sha256=digest(tools),
                  fixtures={name: digest(out / (name + '.wasm')) for name in sources},
                  comparison='same-revision structural controls; not a historical regression threshold')
    (out / 'report.json').write_bytes((json.dumps(report, indent=2) + '\n').encode())
    print(f'Component cost matrix complete: {len(rows)} raw samples; {out}')


if __name__ == '__main__':
    main()
