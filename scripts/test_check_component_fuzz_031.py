import hashlib
from pathlib import Path
import tempfile
import unittest
from check_component_fuzz_031 import verify


class CampaignEvidenceTests(unittest.TestCase):
    def test_rejects_short_crashing_or_artifact_bearing_campaigns(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repo = Path(__file__).resolve().parent.parent
            paths = ['crates/wasmd/tests/support/component_hardening.rs',
                     'crates/wasmd/tests/fixtures/map-fuzz-echo.wat',
                     'fuzz/fuzz_targets/component_map.rs', 'fuzz/fuzz_targets/component_annotations.rs']
            (root / 'sources.sha256').write_text('\n'.join(
                hashlib.sha256((repo / path).read_bytes()).hexdigest() + '  ' + path for path in paths))
            for target in ('component_map', 'component_annotations'):
                (root / f'build-{target}.log').write_text('Finished release')
                for seed in (2871, 2872, 2873):
                    run = root / f'{target}-{seed}'
                    (run / 'artifacts').mkdir(parents=True)
                    (run / 'corpus').mkdir()
                    (run / 'exit-code.txt').write_text('0')
                    (run / 'parameters.txt').write_text('seconds=60\n')
                    (run / 'run.log').write_text('Done 100 runs in 61 seconds\nstat::peak_rss_mb: 100\n')
            self.assertEqual(verify(root)['executions'], 600)
            run = root / 'component_map-2871'
            good = (run / 'run.log').read_text()
            for bad in [good.replace('61 seconds', '1 seconds'), good + 'ERROR: AddressSanitizer']:
                (run / 'run.log').write_text(bad)
                with self.assertRaises(ValueError):
                    verify(root)
            (run / 'run.log').write_text(good)
            (run / 'exit-code.txt').write_text('1')
            with self.assertRaises(ValueError):
                verify(root)
            (run / 'exit-code.txt').write_text('0')
            (run / 'artifacts/crash').touch()
            with self.assertRaises(ValueError):
                verify(root)


if __name__ == '__main__':
    unittest.main()
