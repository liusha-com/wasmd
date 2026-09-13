#!/usr/bin/env python3
"""Fail closed on missing/crashing/short M28.7 bounded ASan evidence."""
import argparse
import hashlib
import json
from pathlib import Path
import re


def verify(root):
    results = []
    identities = {}
    for line in (root / 'sources.sha256').read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        identities[name.strip()] = digest
    repo = Path(__file__).resolve().parent.parent
    for name in ['crates/wasmd/tests/support/component_hardening.rs',
                 'crates/wasmd/tests/fixtures/map-fuzz-echo.wat',
                 'fuzz/fuzz_targets/component_map.rs', 'fuzz/fuzz_targets/component_annotations.rs']:
        if hashlib.sha256((repo / name).read_bytes()).hexdigest() != identities.get(name):
            raise ValueError(f'compiled driver source mismatch: {name}')
    for target in ('component_map', 'component_annotations'):
        if 'Finished' not in (root / f'build-{target}.log').read_text():
            raise ValueError('missing successful ASan build')
        for seed in (2871, 2872, 2873):
            run = root / f'{target}-{seed}'
            if (run / 'exit-code.txt').read_text().strip() != '0' or any((run / 'artifacts').iterdir()):
                raise ValueError(f'{run.name}: crash or artifact')
            parameters = dict(line.split('=', 1) for line in (run / 'parameters.txt').read_text().splitlines())
            log = (run / 'run.log').read_text()
            done = re.search(r'Done (\d+) runs in (\d+) second', log)
            rss = re.search(r'stat::peak_rss_mb:\s+(\d+)', log)
            if not done or not rss or int(done[2]) < int(parameters['seconds']) or int(done[1]) == 0:
                raise ValueError(f'{run.name}: incomplete bounded campaign')
            if 'ERROR: AddressSanitizer' in log or 'runtime error:' in log:
                raise ValueError(f'{run.name}: sanitizer diagnostic')
            results.append(dict(target=target, seed=seed, executions=int(done[1]), seconds=int(done[2]),
                                peak_rss_mb=int(rss[1]), corpus_files=len(list((run / 'corpus').iterdir()))))
    return dict(schema=1, status='passed', classification='bounded ASan; not long-duration evidence',
                campaigns=results, executions=sum(row['executions'] for row in results))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('evidence', type=Path)
    args = parser.parse_args()
    report = verify(args.evidence)
    (args.evidence / 'summary.json').write_bytes((json.dumps(report, indent=2) + '\n').encode())
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
