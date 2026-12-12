#!/usr/bin/env python3
"""Replay the exact M28.6 application artifacts on a platform's default wasmd CLI.

This is wasmd-only execution; the input report retains the separate pinned
Wasmtime comparison. It makes no native-backend execution claim.
"""
import argparse
import hashlib
import http.client
import json
from pathlib import Path
import platform
import socket
import subprocess
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--wasmd', type=Path, required=True)
    parser.add_argument('--artifacts', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    binary, source, out = (p.resolve() for p in (args.wasmd, args.artifacts, args.output))
    out.mkdir(parents=True, exist_ok=False)
    baseline = json.loads((source / 'report.json').read_text())
    assert baseline['status'] == 'passed'
    report = {'status': 'running', 'platform': platform.platform(), 'machine': platform.machine(),
              'backend': 'default interpreter', 'reference_runtime_executed': False,
              'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'artifacts': baseline['artifacts'], 'runs': [], 'http': []}
    flags = getattr(subprocess, 'CREATE_NO_WINDOW', 0)
    try:
        for name, identity in baseline['artifacts'].items():
            assert hashlib.sha256((source / name).read_bytes()).hexdigest() == identity['sha256'], name
        for name, artifact, tail, expected in [
            ('command', 'command', ['m28-check'], b'M28.6 Rust command: arguments verified\n'),
            ('composition', 'multi-instance', [], b'M28.6 Rust composition: left=1,2,3 right=1,2\n'),
            ('missing-argument', 'command', [], None),
            ('miswired', 'miswired', [], None),
        ]:
            command = list(map(str, [binary, 'run', source / (artifact + '.wasm'),
                                     '--timeout-ms', '10000', '--', *tail]))
            result = subprocess.run(command, capture_output=True, timeout=30, creationflags=flags)
            (out / (name + '.stdout')).write_bytes(result.stdout)
            (out / (name + '.stderr')).write_bytes(result.stderr)
            report['runs'].append({'name': name, 'command': command, 'exit': result.returncode})
            if expected is None:
                assert result.returncode != 0 and b'unreachable' in result.stderr, name
            else:
                assert result.returncode == 0 and result.stdout.replace(b'\r\n', b'\n') == expected, name
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        (out / 'data').mkdir()
        command = list(map(str, [binary, 'run', source / 'http.wasm', '-p',
                                 f'127.0.0.1:{port}:8080', '-v', f"{out / 'data'}:/data"]))
        report['serve_command'] = command
        with (out / 'serve.log').open('wb') as log:
            proc = subprocess.Popen(command, stdout=log, stderr=log, creationflags=flags)
            try:
                deadline = time.monotonic() + 30
                while True:
                    assert proc.poll() is None, 'server exited before readiness'
                    try:
                        with socket.create_connection(('127.0.0.1', port), timeout=.2):
                            break
                    except OSError:
                        if time.monotonic() > deadline:
                            raise TimeoutError('server readiness')
                        time.sleep(.1)
                for index, body in enumerate((b'M28.6 Rust HTTP echo\n', b'', bytes(range(256)) * 256)):
                    client = http.client.HTTPConnection('127.0.0.1', port, timeout=30)
                    try:
                        client.request('POST', '/m28?case=echo', body=body)
                        response = client.getresponse()
                        actual = response.read()
                        (out / f'http-{index}.body').write_bytes(actual)
                        report['http'].append({'case': index, 'status': response.status,
                                               'headers': response.getheaders(), 'bytes': len(actual),
                                               'sha256': hashlib.sha256(actual).hexdigest()})
                        assert response.status == 202 and response.getheader('X-M28-Rust') == '0.3.1'
                        assert actual == body
                    finally:
                        client.close()
            finally:
                proc.terminate()
                proc.wait(timeout=10)
        report['status'] = 'passed'
    except Exception as error:
        report.update(status='failed', error=str(error))
        raise
    finally:
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(f'M28.8 wasmd application replay passed: {out}')


if __name__ == '__main__':
    main()
