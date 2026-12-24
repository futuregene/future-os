#!/usr/bin/env python3
"""Paired FutureOS / OpenCode benchmark. See README.md before running live or grading."""

import argparse
import json
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
SUITE = json.loads((HERE / 'tasks.json').read_text(encoding='utf-8'))
ROUTES = ('fo', 'o')


def command(args, route, prompt):
    if route == 'fo':
        return [args.future, 'run', '--no-session', '--no-title', '--permission', 'workspace',
                '--mode', 'json', '--model', 'opencode-cli/' + args.model,
                '--thinking', args.level, prompt]
    return [args.opencode, 'run', '--archived', '--format', 'json', '-m',
            args.model + '#' + args.level, prompt]


def decode(route, output):
    # Keep usage and tool names, not full user messages, paths or tool payloads.
    if route == 'fo':
        obj = json.loads(output)
        events = [{'type': e['type'], 'tool_name': e.get('tool_name'), 'usage': e.get('usage')}
                  for e in obj['messages'] if e['type'] in ('usage', 'tool_end')]
        return dict(events=events, text=obj['text'], model=obj['model'],
                    thinkingLevel=obj['thinkingLevel'], error=bool(obj.get('error')))
    events, answer = [], []
    for line in output.splitlines():
        if not line.strip():
            continue
        e = json.loads(line)
        part = e.get('part', {})
        if e['type'] == 'error':
            raise ValueError('provider error')
        if e['type'] == 'text':
            answer.append(part['text'])
        if e['type'] in ('step_finish', 'tool_use'):
            events.append(dict(type=e['type'], tool=part.get('tool'), tokens=part.get('tokens')))
    return dict(events=events, text=''.join(answer))


def measure(args, root, task, route, expected):
    work = root / 'work' / task / route
    work.mkdir(parents=True)
    for name, value in SUITE['tasks'].get(task, {}).items():
        (work / name).write_bytes(value.encode())
    prompt = ('Do not use any tools. Reply with exactly ' + expected if expected else SUITE['prompt'])
    cmd = command(args, route, prompt)
    record = dict(task=task, route=route, command=cmd, utc=datetime.now(timezone.utc).isoformat())
    started = time.perf_counter()
    try:
        result = subprocess.run(cmd, cwd=work, stdin=subprocess.DEVNULL, capture_output=True,
                                encoding='utf-8', timeout=args.timeout)
        record.update(sec=time.perf_counter() - started, rc=result.returncode)
        if result.returncode == 0:
            record.update(decode(route, result.stdout))
    except (OSError, subprocess.TimeoutExpired, ValueError, KeyError, TypeError) as exc:
        record.setdefault('sec', time.perf_counter() - started)
        record['failure'] = type(exc).__name__
    (root / 'data' / f'{task}-{route}.json').write_text(json.dumps(record), encoding='utf-8')
    return record


def metrics(record):
    rounds = inputs = cached = outputs = 0
    tools = []
    for e in record['events']:
        if e['type'] == 'usage':
            usage = e['usage']
            rounds += 1
            inputs += usage['prompt_tokens']
            cached += usage.get('cache_read_tokens') or 0
            outputs += usage['completion_tokens']
        elif e['type'] == 'step_finish':
            usage = e['tokens']
            rounds += 1
            cached += usage['cache']['read']
            inputs += usage['input'] + usage['cache']['read'] + usage['cache']['write']
            outputs += usage['output'] + usage['reasoning']
        elif e['type'] in ('tool_end', 'tool_use'):
            tools.append(e.get('tool_name') or e.get('tool'))
    if not rounds:
        raise ValueError('missing usage')
    return dict(rounds=rounds, tools=len(tools), shell=sum(t in ('shell', 'bash') for t in tools),
                input_tokens=inputs, cache_read=cached, output_with_reasoning=outputs)


def grade(task, work):
    for name in ('SPEC.md', 'solution.py'):
        if (work / name).is_symlink() or not (work / name).is_file():
            raise ValueError('invalid workspace')
    if (work / 'SPEC.md').read_bytes() != SUITE['tasks'][task]['SPEC.md'].encode():
        raise ValueError('spec changed')
    result = subprocess.run([sys.executable, '-I', '-B', str(HERE / 'judge.py'), task, 'solution.py'],
                            cwd=work, timeout=8, stdin=subprocess.DEVNULL, capture_output=True,
                            check=True, encoding='utf-8')
    failures = json.loads(result.stdout)
    if not isinstance(failures, list) or any(i not in range(100) for i in failures):
        raise ValueError('invalid grade')
    return 100 - len(failures)


def score(args, record, work, expected):
    task, route = record['task'], record['route']
    row = dict(task=task, route=route, seconds=round(record['sec'], 5), status='failed',
               rounds=None, tools=None, shell=None, input_tokens=None, cache_read=None,
               output_with_reasoning=None, reply_ok=False, passed=None, tests=1 if expected else 100)
    if record.get('rc') != 0 or any(record.get(k) for k in ('failure', 'error', 'errors')):
        row['status'] = record.get('failure') or 'cli_error'
        return row
    if route == 'fo':
        matches = (record.get('model') == 'opencode-cli/' + args.model and
                   record.get('thinkingLevel') == args.level)
    else:
        matches = args.model + '#' + args.level in record['command']
    if not matches:
        row['status'] = 'route_mismatch'
        return row
    try:
        row.update(metrics(record))
        row['reply_ok'] = record['text'].strip() == (expected or 'DONE')
        if expected:
            row['passed'] = int(row['reply_ok'] and row['tools'] == 0)
        elif args.grade:
            row['passed'] = grade(task, work)
        row['status'] = 'ok' if row['passed'] == row['tests'] else (
            'ungraded' if row['passed'] is None else 'wrong')
    except (OSError, subprocess.SubprocessError, KeyError, TypeError, ValueError) as exc:
        row['status'] = 'invalid_' + type(exc).__name__
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    source = p.add_mutually_exclusive_group(required=True)
    source.add_argument('--run', type=Path, help='fresh output directory; makes real model calls')
    source.add_argument('--replay', type=Path, help='existing output directory; no model calls')
    p.add_argument('--grade', action='store_true', help='execute generated solutions on this host')
    p.add_argument('--csv', action='store_true', help='print CSV instead of JSON Lines')
    p.add_argument('--future', default='future')
    p.add_argument('--opencode', default='opencode')
    p.add_argument('--model', default='opencode-go/deepseek-v4.1-flash')
    p.add_argument('--level', default='high')
    p.add_argument('--timeout', type=int, default=150)
    p.add_argument('--repeat', type=int, default=1)
    p.add_argument('--echo', type=int, default=0, help='short-answer pairs before coding')
    p.add_argument('--tasks', nargs='*', choices=list(SUITE['tasks']), default=list(SUITE['tasks']))
    args = p.parse_args()
    if args.timeout < 1 or args.repeat < 1 or args.echo < 0 or not (args.tasks or args.echo):
        p.error('choose a non-empty suite and positive timeout and repeat count')
    if len(set(args.tasks)) != len(args.tasks):
        p.error('duplicate tasks')
    base = (args.run or args.replay).resolve()
    if args.run:
        for name in ('future', 'opencode'):
            exe = shutil.which(getattr(args, name))
            if not exe:
                p.error(f'missing executable: {name}')
            setattr(args, name, str(Path(exe).absolute()))
        base.mkdir(parents=True, exist_ok=False)
    writer = None
    rows = []
    for rep in range(args.repeat):
        root = base if args.repeat == 1 else base / f'rep-{rep + 1}'
        if args.run:
            (root / 'data').mkdir(parents=True)
        suite = [(f'echo{i}', f'OK-{8361 + i}') for i in range(args.echo)]
        suite.extend((task, None) for task in args.tasks)
        for i, (task, expected) in enumerate(suite):
            for route in ROUTES if (i + rep) % 2 == 0 else reversed(ROUTES):
                if args.run:
                    record = measure(args, root, task, route, expected)
                else:
                    record = json.loads((root / 'data' / f'{task}-{route}.json').read_text(encoding='utf-8'))
                    if (record['task'], record['route']) != (task, route):
                        p.error('record does not match requested task/route')
                row = score(args, record, root / 'work' / task / route, expected)
                row.update(repeat=rep + 1, group='echo' if expected else 'code',
                           model=args.model, level=args.level)
                rows.append(row)
                if args.csv:
                    if writer is None:
                        import csv
                        writer = csv.DictWriter(sys.stdout, fieldnames=list(row))
                        writer.writeheader()
                    writer.writerow(row)
                    sys.stdout.flush()
                else:
                    print(json.dumps(row), flush=True)
    for group in ('echo', 'code'):
        for route in ROUTES:
            runs = [r for r in rows if r['group'] == group and r['route'] == route]
            if not runs:
                continue
            times = sorted(r['seconds'] for r in runs if r['status'] in ('ok', 'ungraded'))
            median = (f'{(times[(len(times)-1)//2] + times[len(times)//2])/2:.3f}s'
                      if times else 'n/a')
            rounds = sum(r['rounds'] or 0 for r in runs)
            passed = sum(r['status'] == 'ok' for r in runs)
            quality = 'ungraded' if group == 'code' and not args.grade else f'passed {passed}/{len(runs)}'
            print(f'{group} {route}: {quality}, timed={len(times)}/{len(runs)}, median={median}, '
                  f'recorded rounds={rounds}', file=sys.stderr)
    return int(any(r['status'] not in ('ok', 'ungraded') for r in rows))


if __name__ == '__main__':
    sys.exit(main())
