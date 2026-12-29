import unittest
from score import cases, count, f1, summarize
from run import fixture


class Scoring(unittest.TestCase):
    def test_split_merge_and_deferral_are_distinct(self):
        c = count(['x', 'x', 'x', 'y', 'y', '', ''], ['A', 'A', 'B', 'B', 'B', '', ''])
        self.assertEqual((c['tp'], c['fp'], c['fn'], c['correct']), (2, 2, 2, 6))
        self.assertEqual(f1(c), 0.5)
        self.assertIsNone(f1(count(['', ''], ['', ''])))
        self.assertEqual(count(['', ''], ['x', 'x'])['false_adds'], 2)
        self.assertEqual(count(['x', 'x'], ['y', 'y'], ['x'])['correct'], 0)

    def test_alignment_cannot_reuse_a_project_or_greedily_take_the_largest_overlap(self):
        c = count(list('aaaaabbb'), list('XXXYYXXX'))
        self.assertEqual(c['correct'], 5)
        self.assertEqual(count(list('aaaa'), list('XXYY'))['correct'], 2)

    def test_rename_is_not_a_membership_change(self):
        suite = [dict(id='1', sessions=[['x', '', '', [], '']] * 3)]
        rows = {i: dict(names=[v] * 3, method='local') for i, v in enumerate('xyx')}
        result = summarize(suite, {'1': rows})
        self.assertEqual((result['exact'], result['stable'], result['named_stable']), (1, 1, 0))
        rows[2]['names'] = ['', '', '']
        self.assertEqual(summarize(suite, {'1': rows})['stable'], 0)

    def test_frozen_inventory(self):
        for case in cases('all'):
            self.assertGreaterEqual(len(case['sessions']), 3)
            self.assertTrue(all(s[3] and (not s[4] or not s[0]) for s in case['sessions']))
            for trial in range(5):
                data = fixture(case, trial)
                self.assertEqual(sorted(data['order']), list(range(len(case['sessions']))))
                self.assertEqual(data['sessions'], [s[1:] for s in case['sessions']])


if __name__ == '__main__':
    unittest.main()
