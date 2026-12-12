"""Regression tests for the HTTP benchmark's correctness checks. No Docker needed."""
import json
from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

bench = runpy.run_path(str(Path(__file__).with_name("bench-mongodb-http.py")))


def reply(probe, *, status=200, data=None, client="b", number=1):
    headers = {
        "x-wasmd-requests": str(number),
        "x-wasmd-instance": "a" * 24,
        "x-mongodb-client": client * 24,
        "content-type": "application/json",
    }
    with patch("http.client.HTTPConnection") as connection:
        response = connection.return_value.getresponse.return_value
        response.getheader.side_effect = headers.get
        response.status = status
        response.read.return_value = json.dumps(data or {"ok": True}).encode()
        return probe.request("/ping")


class Checks(unittest.TestCase):
    def test_listing_requires_correct_sort_order_and_data(self):
        jobs = {"1": {"id": "1", "title": "A"}, "2": {"id": "2", "title": "B"}}
        page = {"items": [jobs["2"], jobs["1"]], "page": 1, "limit": 20, "total": 2}
        probe = SimpleNamespace(request=lambda path: page)
        bench["check_page"](probe, jobs, 1, 20)
        page["items"].reverse()
        with self.assertRaisesRegex(RuntimeError, "invalid_job_list"):
            bench["check_page"](probe, jobs, 1, 20)
        page["items"] = [{"id": "2", "title": "stale"}, jobs["1"]]
        with self.assertRaisesRegex(RuntimeError, "invalid_job_list"):
            bench["check_page"](probe, jobs, 1, 20)

    def test_client_changes_and_duplicate_request_numbers_are_rejected(self):
        probe = bench["Probe"](80)
        self.assertEqual(reply(probe), {"ok": True})
        with self.assertRaisesRegex(RuntimeError, "duplicate_request_number"):
            reply(probe)
        with self.assertRaisesRegex(RuntimeError, "client_changed"):
            reply(probe, client="c", number=2)

    def test_503_is_not_always_backpressure(self):
        probe = bench["Probe"](80)
        with self.assertRaisesRegex(RuntimeError, "queue_full"):
            reply(probe, status=503, data={"error": {"code": "WASMD_SERVE_BUSY"}})
        with self.assertRaisesRegex(RuntimeError, "http_503"):
            reply(probe, status=503, data={"error": "database unavailable"})

    def test_latency_counts_only_successes(self):
        calls = iter([None, "queue_full", None, "queue_full", None, None, None])

        def run():
            failure = next(calls)
            if failure:
                raise RuntimeError(failure)

        stats = bench["load"](run, 7, 3)
        self.assertEqual(stats["attempts"], 7)
        self.assertEqual(stats["successes"], 5)
        self.assertEqual(stats["errors"], {"queue_full": 2})
        latency = stats["latency_ms"]
        self.assertLessEqual(latency["p50"], latency["p95"])
        self.assertLessEqual(latency["p95"], latency["p99"])

    def test_counter_deltas_and_connection_identity(self):
        metrics = bench["database_metrics"](
            dict(connections=[10, 11], compressed_in=50, compressed_out=10),
            dict(connections=[11, 12], compressed_in=53, compressed_out=18, documents=2),
        )
        self.assertEqual(metrics["retained_connections"], 1)
        self.assertEqual(metrics["zlib_bytes_in"], 3)
        self.assertEqual(metrics["zlib_bytes_out"], 8)
        self.assertFalse(bench["stable_pool"](metrics, 1))
        metrics["retained_connections"] = 2
        self.assertTrue(bench["stable_pool"](metrics, 1))
        self.assertFalse(bench["stable_pool"](metrics, 3))

    def test_compose_credentials_and_teardown(self):
        args = SimpleNamespace(guest=Path("guest.wasm"), wasmd=Path("wasmd"),
                               workers=2, queue_capacity=6)
        server = SimpleNamespace(port="27272", password="random-test-password")
        deployment = bench["deployment"]
        with tempfile.TemporaryDirectory() as tmp, patch.dict(
            deployment.__wrapped__.__globals__, {"run": self.fake_compose}
        ):
            with self.assertRaisesRegex(RuntimeError, "intentional"):
                with deployment(args, Path(tmp), server) as probe:
                    self.assertEqual(probe.port, 18080)
                    manifest = Path(tmp, "wasmd.yaml").read_text(encoding="utf-8")
                    self.assertNotIn(server.password, manifest)
                    self.assertIn("${MONGO_URI}", manifest)
                    raise RuntimeError("intentional")
            self.assertEqual(self.last_operation, "down")

    def fake_compose(self, *argv, env, **unused):
        self.assertNotIn("random-test-password", str(argv))
        self.assertIn("random-test-password", env["MONGO_URI"])
        self.last_operation = argv[4]
        return SimpleNamespace(stdout='{"instances":[{"name":"api","ports":"127.0.0.1:18080->8080/tcp"}]}')


if __name__ == "__main__":
    unittest.main()
