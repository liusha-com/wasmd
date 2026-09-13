import unittest
from interop import matches


class OutcomeTests(unittest.TestCase):
    def test_success_requires_exact_body_and_exit(self):
        case = {"expect": "ok"}
        self.assertTrue(matches(case, 0, b"OK\n", b""))
        self.assertTrue(matches(case, 0, b"OK\r\n", b""))
        self.assertFalse(matches(case, 1, b"OK\n", b""))
        self.assertFalse(matches(case, 0, b"", b""))
        self.assertFalse(matches(case, 0, b"wrong\n", b""))

    def test_rejection_is_not_automatically_a_trap(self):
        case = {"expect": "trap", "pattern": "out of bounds"}
        self.assertTrue(matches(case, 1, b"", b"trap: out of bounds memory access"))
        self.assertFalse(matches(case, 2, b"", b"unknown argument --run"))
        self.assertFalse(matches(case, -11, b"", b"out of bounds"))
        self.assertTrue(matches(case, 134, b"", b"wasm trap: out of bounds"))
        self.assertFalse(matches(case, 3221225477, b"", b"out of bounds"))
        self.assertFalse(matches(case, 0, b"", b"out of bounds"))


if __name__ == "__main__": unittest.main()
