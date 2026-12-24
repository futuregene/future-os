"""Offline checks; no CLI, model, or generated solution is executed."""

import json
import unittest
from types import SimpleNamespace

import bench


class BenchTest(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(model='opencode-go/demo', level='high', grade=False,
                                    future='future', opencode='opencode')

    def test_paired_commands(self):
        fo, native = [bench.command(self.args, route, 'same prompt') for route in bench.ROUTES]
        self.assertEqual(fo[-1], native[-1])
        self.assertIn('opencode-cli/opencode-go/demo', fo)
        self.assertIn('opencode-go/demo#high', native)
        self.assertIn('--no-title', fo)
        self.assertIn('--no-session', fo)
        self.assertIn('--archived', native)

    def test_token_buckets_and_calls(self):
        fo = bench.decode('fo', json.dumps(dict(
            model='opencode-cli/opencode-go/demo', thinkingLevel='high', text='DONE', messages=[
                dict(type='tool_start', tool_name='shell'), dict(type='tool_end', tool_name='shell'),
                dict(type='usage', usage=dict(prompt_tokens=12, completion_tokens=7,
                                              cache_read_tokens=5, reasoning_tokens=3)),
            ])))
        native = bench.decode('o', '\n'.join(map(json.dumps, [
            dict(type='tool_use', part=dict(tool='bash')),
            dict(type='step_finish', part=dict(tokens=dict(input=6, output=4, reasoning=3,
                                                           cache=dict(read=5, write=1)))),
            dict(type='text', part=dict(text='DONE')),
        ])))
        self.assertEqual(bench.metrics(fo), bench.metrics(native))
        self.assertEqual(bench.metrics(fo), dict(rounds=1, tools=1, shell=1, input_tokens=12,
                                                 output_with_reasoning=7, cache_read=5))
        with self.assertRaises(ValueError):
            bench.decode('o', '{"type":"error"}')

    def test_missing_usage_wrong_model_or_extra_tool_cannot_pass_echo(self):
        record = dict(route='fo', task='echo0', rc=0, sec=1, text='OK', events=[],
                      model='opencode-cli/opencode-go/demo', thinkingLevel='high')

        def status():
            return bench.score(self.args, record, None, 'OK')['status']

        self.assertNotEqual(status(), 'ok')
        record['events'].append(dict(type='usage', usage=dict(prompt_tokens=1, completion_tokens=1)))
        self.assertEqual(status(), 'ok')
        record['events'].append(dict(type='tool_end', tool_name='read'))
        self.assertEqual(status(), 'wrong')
        record['thinkingLevel'] = 'low'
        self.assertEqual(status(), 'route_mismatch')
        record['rc'] = 1
        self.assertEqual(status(), 'cli_error')


if __name__ == '__main__':
    unittest.main()
