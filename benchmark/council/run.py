"""Evaluate the first Council review. Run from a checkout with the pinned Rust toolchain.

  python3 benchmark/council/run.py local runs/local.jsonl --trials 5
  python3 benchmark/council/run.py local runs/rekey.jsonl --trials 5 --rekey
  python3 benchmark/council/run.py sample runs/raw.jsonl --port 8010 --model flash --trials 3 --jobs 4
  python3 benchmark/council/run.py replay runs/model.jsonl --samples runs/raw.jsonl --trials 3

Paths are relative to this directory. Only `sample` uses a model: explicitly
named loopback Chat Completions, no account, proxy, redirects, tools or retry.
Each draw is a fresh request. Replay is paired across code revisions, not a
new draw; it rejects changes to the model's input or system prompt. `local`
uses no model. Both paths use a new in-memory ledger per trial, no reuse.
"""
import argparse
import concurrent.futures
import hashlib
import http.client
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
LOCK = '7e50459b123c684e52b07d00b97eb7559836892bfdd6fb8ba1f06ebcb43f424a'
TEST = 'council::discovery::global::benchmark::frozen_inventories'


def cases(split):
    # [target (empty = defer), cwd, title, user turns, eligibility flag]
    data = (HERE / 'cases.jsonl').read_bytes().replace(b'\r\n', b'\n')
    if hashlib.sha256(data).hexdigest() != LOCK:
        raise ValueError('case bundle changed')
    rows = [json.loads(line) for line in data.splitlines()]
    assert len(rows) == len({c['id'] for c in rows}) == 200
    assert sum(c['split'] == 'holdout' for c in rows) == 60
    return [c for c in rows if split in ('all', c['split'])]


def fixture(case, permutation):
    # No answer, case number or family crosses the test boundary.
    sessions = [s[1:] for s in case['sessions']]
    order = list(range(len(sessions)))
    if permutation:
        random.Random(f"{case['id']}:{permutation}").shuffle(order)
    return dict(sessions=sessions, order=order, **{
        k: case[k] for k in ('active', 'existing', 'paused') if k in case})


def evaluate(mode, rows):
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / 'input.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows), encoding='utf-8')
        env = dict(os.environ, COUNCIL_BENCH_INPUT=str(path), COUNCIL_BENCH_MODE=mode)
        cmd = ['cargo', 'test', '-p', 'future-host', '--lib', TEST, '--',
               '--ignored', '--exact', '--nocapture', '--quiet']
        result = subprocess.run(cmd, cwd=HERE.parents[1], env=env, check=True,
                                stdout=subprocess.PIPE, timeout=600)
        prefix = b'COUNCIL_RESULT '
        out = [json.loads(line[len(prefix):]) for line in result.stdout.splitlines()
               if line.startswith(prefix)]
        if len(out) != len(rows):
            raise ValueError(f'expected {len(rows)} results, got {len(out)}')
        return out


def fingerprint(request):
    return hashlib.sha256(json.dumps(request, sort_keys=True).encode()).hexdigest()


def sample(args, key, request):
    messages = [{'role': 'system', 'content': request['prompt']},
                {'role': 'user', 'content': request['input']}]
    body = dict(model=args.model, messages=messages, stream=False, temperature=0.5,
                max_tokens=2048, chat_template_kwargs={'enable_thinking': False})
    conn = http.client.HTTPConnection('127.0.0.1', args.port, timeout=85)
    start = time.monotonic()
    try:
        conn.request('POST', '/v1/chat/completions', json.dumps(body).encode(),
                     {'Content-Type': 'application/json'})
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError(f'HTTP {response.status} on {key}')
        obj = json.loads(response.read())
    finally:
        conn.close()
    choice = obj['choices'][0]
    return dict(id=key[0], trial=key[1], digest=fingerprint(request), model=args.model,
                seconds=round(time.monotonic() - start, 3), finish=choice['finish_reason'],
                reply=choice['message']['content'], usage=obj.get('usage'))


def sample_all(args, work, file):
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        futures = [pool.submit(sample, args, key, req) for key, req in work.items()]
        started = time.monotonic()
        for i, future in enumerate(concurrent.futures.as_completed(futures), 1):
            print(json.dumps(future.result(), ensure_ascii=False), file=file, flush=True)
            if i % 10 == 0 or i == len(work):
                print(f'{i}/{len(work)}, {time.monotonic()-started:.1f}s', flush=True)


def run(args):
    suite = cases(args.split)
    inputs = {c['id']: fixture(c, 0) for c in suite}
    keys = [(c['id'], t) for t in range(args.trials) for c in suite]
    destination = HERE / args.output
    destination.parent.mkdir(parents=True, exist_ok=True)
    if args.mode == 'local':
        batch = [fixture(c, t if args.rekey else 0) for t in range(args.trials) for c in suite]
    else:
        requests = dict(zip(inputs, evaluate('request', inputs.values()), strict=True))
        if args.mode == 'sample':
            with destination.open('x', encoding='utf-8') as file:
                sample_all(args, {k: requests[k[0]] for k in keys}, file)
            return
        replies = {}
        for line in (HERE / args.samples).read_text(encoding='utf-8').splitlines():
            row = json.loads(line)
            key = (row['id'], row['trial'])
            if key in replies:
                raise ValueError(f'duplicate sample {key}')
            if key[0] in requests and row['digest'] != fingerprint(requests[key[0]]):
                raise ValueError(f'input changed for {key}; sample again')
            replies[key] = row['reply'] if row['finish'] == 'stop' else ''
        batch = [dict(inputs[k[0]], reply=replies[k]) for k in keys]
    predictions = evaluate(args.mode, batch)
    with destination.open('x', encoding='utf-8') as file:
        for (case_id, trial), result in zip(keys, predictions, strict=True):
            row = dict(id=case_id, trial=trial, rekey=args.rekey, **result)
            print(json.dumps(row, ensure_ascii=False), file=file)
    print(f'{len(keys)} results in {destination}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('mode', choices=['local', 'sample', 'replay'])
    parser.add_argument('output', type=Path)
    parser.add_argument('--trials', type=int, default=3)
    parser.add_argument('--split', choices=['dev', 'holdout', 'all'], default='all')
    parser.add_argument('--rekey', action='store_true', help='after trial zero, permute stable session IDs')
    parser.add_argument('--samples', type=Path)
    parser.add_argument('--port', type=int)
    parser.add_argument('--model')
    parser.add_argument('--jobs', type=int, default=1)
    args = parser.parse_args()
    if args.mode == 'sample' and not (args.model and args.port):
        parser.error('sample requires --port and --model')
    if args.mode == 'replay' and not args.samples:
        parser.error('replay requires --samples')
    if args.rekey and args.mode != 'local':
        parser.error('--rekey is for local review')
    if args.trials < 1 or args.jobs < 1:
        parser.error('trials and jobs must be positive')
    run(args)
