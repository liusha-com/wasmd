import unittest
from component_cost_031 import summarize


class CostEvidenceTests(unittest.TestCase):
    def rows(self):
        return [dict(backend=backend, case=case, phase=phase, batch=batch,
                     iterations=10, total_ns=200 if case.startswith('map') else 100)
                for backend in ('interpreter', 'cranelift')
                for case in ('map-0', 'list-0', 'map-32', 'list-32', 'annotated', 'plain')
                for phase in ('compile', 'instantiate', 'invoke') for batch in range(31)]

    def test_exact_paired_ratios_and_complete_matrix(self):
        report = summarize(self.rows())
        self.assertEqual(len(report['measurements']), 36)
        for row in report['paired_ratios']:
            expected = 2 if row['treatment'].startswith('map') else 1
            self.assertEqual(row['median_ratio'], expected)
            self.assertEqual(row['ci95'], [expected, expected])

    def test_missing_duplicate_and_zero_samples_fail_closed(self):
        for rows in (self.rows()[:-1], self.rows() + self.rows()[:1]):
            with self.assertRaises(ValueError):
                summarize(rows)
        rows = self.rows()
        rows[0]['total_ns'] = 0
        with self.assertRaises(ValueError):
            summarize(rows)


if __name__ == '__main__':
    unittest.main()
