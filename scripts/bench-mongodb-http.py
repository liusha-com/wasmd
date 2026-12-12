"""Run the persistent HTTP guest under Compose against an isolated MongoDB 8."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from hashlib import sha256
import http.client
import json
import math
import os
from pathlib import Path
import re
import sys
import tempfile
import threading
import time

from mongodb_test_server import mongodb, run


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


@contextmanager
def deployment(args, folder, server):
    manifest = folder / "wasmd.yaml"
    manifest.write_text("""services:
  api:
    source: '${GUEST_PATH}'
    ports: ['127.0.0.1:0:8080']
    lifecycle: persistent
    workers: '${BENCH_WORKERS}'
    queue_capacity: '${BENCH_QUEUE}'
    timeout_ms: 180000
    fuel: 20000000000
    allow_tls: ['localhost:${MONGO_PORT}']
    tls_ca: mount/ca.pem
    environment:
      MONGO_DATABASE: wasmd_demo
      MONGO_URI: '${MONGO_URI}'
""", encoding="utf-8")
    # Only the application credential goes to Compose. Never serialize it in
    # argv, a manifest, the report or a subprocess failure message.
    uri = (f"mongodb://probe:{server.password}@localhost:{server.port}/wasmd_demo"
           "?tls=true&authSource=admin&directConnection=true&compressors=zlib"
           "&socketTimeoutMS=15000&appName=WasmdBench")
    env = dict(os.environ, WASMD_CONFIG=str(folder / "config"),
               GUEST_PATH=str(args.guest.resolve()), MONGO_PORT=server.port, MONGO_URI=uri,
               BENCH_WORKERS=str(args.workers), BENCH_QUEUE=str(args.queue_capacity))

    def compose(*command):
        return run(args.wasmd, "compose", "-f", manifest, *command, capture_output=True,
                   timeout=240, env=env).stdout

    try:
        compose("up", "-d")
        instances = json.loads(compose("ps", "--json"))["instances"]
        mapping = next(row["ports"] for row in instances if row["name"] == "api")
        host, port = mapping.removesuffix("->8080/tcp").rsplit(":", 1)
        require(host == "127.0.0.1", "HTTP port was not published on loopback")
        yield Probe(int(port))
    finally:
        compose("down")


class Probe:
    def __init__(self, port):
        self.port = port
        self.lock = threading.Lock()
        self.clients = {}
        self.calls = set()

    def request(self, path, method="GET", payload=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=210)
        body = None if payload is None else json.dumps(payload).encode("utf-8")
        headers = {"Connection": "close"}
        if body is not None:
            headers["Content-Type"] = "application/json"
        try:
            connection.request(method, path, body, headers)
            response = connection.getresponse()
            data = response.read()
        finally:
            connection.close()
        if response.status == 503:
            error = json.loads(data).get("error")
            if isinstance(error, dict) and error.get("code") == "WASMD_SERVE_BUSY":
                raise RuntimeError("queue_full")
        expected = 201 if method == "POST" and path == "/jobs" else 200
        require(response.status == expected, f"http_{response.status}")
        require(response.getheader("content-type", "").split(";")[0] == "application/json",
                "wrong_content_type")
        instance = response.getheader("x-wasmd-instance")
        client = response.getheader("x-mongodb-client")
        number = int(response.getheader("x-wasmd-requests", "0"))
        require(instance and re.fullmatch("[0-9a-f]{24}", instance) and number > 0,
                "invalid_instance_headers")
        with self.lock:
            require((instance, number) not in self.calls, "duplicate_request_number")
            self.calls.add((instance, number))
            if path != "/health":
                require(client and re.fullmatch("[0-9a-f]{24}", client), "invalid_client_header")
                require(self.clients.setdefault(instance, client) == client, "client_changed")
        return json.loads(data)


def warmup(probe, workers):
    # First use includes Wasm initialization, TLS and SCRAM on each worker.
    started = time.perf_counter()
    for _ in range(4 * workers):
        require(probe.request("/ping").get("ok") is True, "MongoDB ping failed")
        if len(probe.clients) >= workers:
            break
    require(len(set(probe.clients.values())) == workers, "could not warm one client per worker")
    return round((time.perf_counter() - started) * 1000, 2)


def check_page(probe, jobs, page, limit):
    start = (page - 1) * limit
    ids = sorted(jobs, reverse=True)[start:start + limit]
    expected = {"items": [jobs[key] for key in ids], "total": len(jobs),
                "page": page, "limit": limit}
    require(probe.request(f"/jobs?page={page}&limit={limit}") == expected, "invalid_job_list")


def seed(probe):
    require(probe.request("/indexes", "POST", {}).get("ok") is True, "index creation failed")
    jobs = {}
    for title, category in [("Backend", "engineering"), ("Writer", "editorial")]:
        fields = {"title": title, "category": category}
        item = probe.request("/jobs", "POST", fields)
        key = item["id"]
        require(re.fullmatch("[0-9a-f]{24}", key) and key not in jobs
                and item == dict(fields, id=key), "wrong inserted job")
        path = f"/jobs/{key}"
        require(probe.request(path) == item, "wrong job after insert")
        item["title"] = "Senior " + title
        updated = probe.request(path, "PATCH", {"title": item["title"]})
        require(updated == item and probe.request(path) == item, "job update did not persist")
        jobs[key] = item

    for page in (1, 2):
        check_page(probe, jobs, page, 1)
    categories = {item["category"] for item in jobs.values()}
    require(probe.request("/categories")["categories"] == sorted(categories), "distinct mismatch")
    stats = probe.request("/stats")["categories"]
    require(stats == [{"category": name, "count": 1} for name in sorted(categories)],
            "aggregation mismatch")
    return jobs


def snapshot(server):
    # Filter on metadata so that the introspection shell's own connections
    # cannot be mistaken for connections made from Wasm.
    summary = server.shell("""
        const admin = db.getSiblingDB('admin');
        admin.auth('bootstrap', process.env.MONGO_INITDB_ROOT_PASSWORD);
        const jobs = db.getSiblingDB('wasmd_demo').wasmd_http_jobs;
        if (!jobs.getIndexes().some(i => i.key.category === 1)) quit(2);
        const z = admin.serverStatus().network.compression.zlib;
        const clients = admin.aggregate([
          {$currentOp: {allUsers: true, idleConnections: true}},
          {$match: {'clientMetadata.application.name': 'WasmdBench', connectionId: {$exists:true}}},
          {$project: {connectionId:1}}
        ]).toArray();
        print(JSON.stringify({
          connections: clients.map(c => Number(c.connectionId)),
          compressed_in: Number(z.decompressor.bytesIn),
          compressed_out: Number(z.compressor.bytesOut),
          documents: jobs.countDocuments({})
        }));
    """)
    return json.loads(summary.splitlines()[-1])


def database_metrics(before, after):
    retained = set(before["connections"]).intersection(after["connections"])
    return {
        "connections_before": len(set(before["connections"])),
        "connections_after": len(set(after["connections"])),
        "retained_connections": len(retained),
        "zlib_bytes_in": after["compressed_in"] - before["compressed_in"],
        "zlib_bytes_out": after["compressed_out"] - before["compressed_out"],
        "documents": after["documents"],
    }


def stable_pool(counters, workers):
    # A retained monitor socket alone cannot prove that the warmed application
    # connection survived. Check every observed ID on this isolated server.
    return (counters["connections_before"] >= workers
            and counters["retained_connections"] == counters["connections_before"]
            and counters["retained_connections"] == counters["connections_after"])


def load(request, count, concurrency):
    """Synchronize the start of closed-loop clients and keep no retry queue."""
    gate = threading.Barrier(concurrency + 1, timeout=30)

    def worker(index):
        samples = []
        gate.wait()
        for _ in range(index, count, concurrency):
            started = time.perf_counter()
            failure = None
            try:
                request()
            except RuntimeError as error:
                failure = str(error)
            except (OSError, http.client.HTTPException, ValueError, KeyError,
                    TypeError, AttributeError) as error:
                failure = type(error).__name__
            samples.append(((time.perf_counter() - started) * 1000, failure))
        return samples

    with ThreadPoolExecutor(max_workers=concurrency) as pool:
        clients = [pool.submit(worker, i) for i in range(concurrency)]
        started = time.perf_counter()
        gate.wait()
        samples = [sample for future in clients for sample in future.result()]
        elapsed = time.perf_counter() - started
    passed = sorted(ms for ms, failure in samples if failure is None)
    failures = Counter(failure for _, failure in samples if failure is not None)
    return {
        "attempts": count,
        "successes": len(passed),
        "errors": dict(failures),
        "elapsed_ms": round(elapsed * 1000, 2),
        "success_rps": round(len(passed) / elapsed, 2),
        "latency_ms": {
            f"p{p}": round(passed[math.ceil(p * len(passed) / 100) - 1], 3) if passed else None
            for p in (50, 95, 99)
        },
    }


def benchmark(args, server, probe):
    def health():
        require(probe.request("/health").get("ok") is True, "invalid_health")

    def listing():
        check_page(probe, jobs, 1, 20)

    health()
    print(f"Warming {args.workers} worker(s) with TLS and SCRAM...", file=sys.stderr, flush=True)
    cold = warmup(probe, args.workers)
    print(f"Warm-up {cold} ms. Checking CRUD, indexes, pagination and aggregation...",
          file=sys.stderr, flush=True)
    jobs = seed(probe)
    listing()
    http = load(health, args.requests, args.concurrency)
    before = snapshot(server)
    db = load(listing, args.requests, args.concurrency)
    counters = database_metrics(before, snapshot(server))

    def acceptable(stage):
        return stage["successes"] > 0 and (
            not stage["errors"] or args.allow_busy and set(stage["errors"]) == {"queue_full"}
        )

    ok = (acceptable(http) and acceptable(db)
          and len(probe.clients) == args.workers == len(set(probe.clients.values()))
          and {worker for worker, _ in probe.calls} == set(probe.clients)
          and stable_pool(counters, args.workers)
          and counters["zlib_bytes_in"] > 0 and counters["zlib_bytes_out"] > 0
          and counters["documents"] == len(jobs))
    return {
        "ok": ok,
        "schema": "wasmd.mongodb-http/v1",
        "wasmd_sha256": sha256(args.wasmd.read_bytes()).hexdigest(),
        "guest_sha256": sha256(args.guest.read_bytes()).hexdigest(),
        "workers": args.workers, "concurrency": args.concurrency,
        "queue_capacity": args.queue_capacity, "warmup_ms": cold,
        "worker_clients": len(probe.clients),
        "http": http, "mongodb_http": db, "mongodb": counters,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--requests", type=int, default=20, help="requests per phase")
    parser.add_argument("--concurrency", type=int, default=4)
    parser.add_argument("--queue-capacity", type=int)
    parser.add_argument("--allow-busy", action="store_true", help="permit explicit queue-full rejections")
    parser.add_argument("--output", type=Path, help="also write the JSON report to a file")
    args = parser.parse_args()
    if args.queue_capacity is None:
        args.queue_capacity = args.concurrency
    if not (1 <= args.workers <= 256 and 1 <= args.concurrency <= min(args.requests, 256)
            and 1 <= args.requests <= 100000 and 1 <= args.queue_capacity <= 65536):
        parser.error("check workers/clients (1..256), requests (clients..100000) and queue capacity (1..65536)")
    args.wasmd = args.wasmd.resolve(strict=True)
    args.guest = args.guest.resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as temp:
        folder = Path(temp)
        with mongodb(folder) as server, deployment(args, folder, server) as probe:
            report = benchmark(args, server, probe)
    output = json.dumps(report, indent=2, sort_keys=True)
    print(output)
    if args.output:
        args.output.write_text(output + "\n", encoding="utf-8")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
