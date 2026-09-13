import copy
import unittest
from performance_gate import IDENTITY, METRICS, compare
from performance_run import validate_build


def report():
    identity = {k: "same" for k in IDENTITY}
    identity.update(probe_sha256="probe", cli_sha256="cli", source="source", lock_sha256="lock", build_info_sha256="build")
    return {"schema": 1, "base": identity, "head": dict(identity), "pairs": [
        {"index": i, "order": ["base", "head"] if i % 2 == 0 else ["head", "base"],
         "base": dict.fromkeys(METRICS, 100), "head": dict.fromkeys(METRICS, 100)} for i in range(21)]}


class PolicyTests(unittest.TestCase):
    def test_stale_binary_or_build_configuration_rejected(self):
        fields = ("toolchain", "harness_sha256", "probe_sha256", "cli_sha256", "lock_sha256")
        expected = dict.fromkeys(fields, "expected")
        validate_build(expected, expected)
        for field in fields:
            changed = dict(expected, **{field: "stale"})
            with self.assertRaises(ValueError): validate_build(changed, expected)
            changed.pop(field)
            with self.assertRaises(ValueError): validate_build(changed, expected)

    def test_equal_and_faster_pass(self):
        value = report()
        self.assertEqual(compare(value)["status"], "pass")
        for p in value["pairs"]:
            p["head"] = dict.fromkeys(METRICS, 70)
        self.assertEqual(compare(value)["status"], "pass")

    def test_consistent_regression_fails_each_required_metric(self):
        for metric in METRICS:
            value = report()
            for p in value["pairs"]:
                p["head"][metric] = 125
            self.assertEqual(compare(value)["status"], "regression")

    def test_one_outlier_does_not_fail(self):
        value = report()
        value["pairs"][0]["head"]["invoke_ns"] = 100000
        self.assertEqual(compare(value)["status"], "pass")

    def test_noisy_measurements_are_inconclusive(self):
        value = report()
        for i, p in enumerate(value["pairs"]):
            p["head"]["invoke_ns"] = [50, 100, 200][i % 3]
        self.assertEqual(compare(value)["status"], "inconclusive")

    def test_median_alone_is_not_enough(self):
        value = report()
        for p in value["pairs"][:11]:
            p["head"]["compile_ns"] = 120
        self.assertEqual(compare(value)["status"], "inconclusive")

    def test_all_identity_fields_enforced(self):
        for key in IDENTITY:
            value = report()
            value["head"][key] = "different"
            with self.assertRaises(ValueError):
                compare(value)

    def test_invalid_samples_rejected(self):
        for bad in (0, -1, float("nan"), float("inf"), True, "100"):
            value = report()
            value["pairs"][0]["head"]["rss_bytes"] = bad
            with self.assertRaises(ValueError):
                compare(value)

    def test_schema_coverage_and_pair_integrity(self):
        original = report()
        for mutation in (lambda r: r.update(schema=2), lambda r: r["pairs"].pop(),
                         lambda r: r["pairs"][0]["head"].pop("http_ns"),
                         lambda r: r["pairs"][0].update(index=99),
                         lambda r: r["pairs"][0].update(order=["head", "base"])):
            value = copy.deepcopy(original)
            mutation(value)
            # An even number of complete pairs remains valid.
            if len(value["pairs"]) == 20:
                self.assertEqual(compare(value)["status"], "pass")
            else:
                with self.assertRaises(ValueError): compare(value)
        original["pairs"] = original["pairs"][:14]
        with self.assertRaises(ValueError): compare(original)


if __name__ == "__main__": unittest.main()
