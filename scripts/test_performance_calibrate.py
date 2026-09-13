import unittest

from performance_calibrate import outcome, schedule


class CalibrationTests(unittest.TestCase):
    def results(self):
        return [{"kind": kind, "index": index, "exit_code": 0, "result": {"status": "pass"}}
                for kind, index in schedule()]

    def test_partial_duplicate_and_exit_mismatch_are_invalid(self):
        rows = self.results()
        self.assertEqual(outcome(rows), 0)
        self.assertEqual(outcome(rows[:-1]), 3)
        self.assertEqual(outcome(rows + [rows[0]]), 3)
        rows[0]["exit_code"] = 1
        self.assertEqual(outcome(rows), 3)

    def test_later_success_cannot_erase_earlier_failure(self):
        for status, code in (("regression", 1), ("inconclusive", 2), ("invalid", 3)):
            rows = self.results()
            rows[0].update(exit_code=code, result={"status": status})
            self.assertEqual(outcome(rows), code)


if __name__ == "__main__":
    unittest.main()
