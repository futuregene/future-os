"""Deterministic hidden cases from the six-task Flash comparison. Run only on trusted solutions."""

import copy
import itertools
import json
import random
import runpy
import sys
from fractions import Fraction
ERR = ValueError
names = dict(ranges='free', split='fields', ledger='balances', graph='plan', bucket='allow', rounding='allocate')

def cases(k):
    r = random.Random(20261223)
    if k == 'ranges':
        yield ((-10 ** 12, 10 ** 12, [(-2, 2), (0, 5)]), [(-10 ** 12, -2), (5, 10 ** 12)])
        for i in range(99):
            (a, b) = (r.randint(-8, 3), r.randint(-3, 9))
            pairs = [(r.randint(-12, 12), r.randint(-12, 12)) for _ in range(i % 14)]
            free = [t for t in range(a, b) if not any((l <= t < h for (l, h) in pairs))]
            yield ((a, b, pairs), [(z[0], z[-1] + 1) for z in [[p[1] for p in g] for (_, g) in itertools.groupby(enumerate(free), lambda p: p[0] - p[1])]])
    if k == 'split':
        for (s, v) in [('', ['']), ('|', ['', '']), ('"', ERR), ('"a|b', ERR), ('abc\\', ['abc\\']), ('a"b|c"d|', ['ab|cd', '']), ('\\"', ['"']), ('a\\\\|b', ['a\\', 'b']), ('\\q', ['\\q']), ('  | ', ['  ', ' '])]:
            yield ((s,), v)
        pieces = [('x', 'x'), (' ', ' '), ('"|"', '|'), ('""', ''), ('\\|', '|'), ('\\"', '"'), ('\\\\', '\\'), ('\\Z', '\\Z'), ('"a\\|b"', 'a|b'), ('"a\\"b"', 'a"b')]
        for i in range(90):
            a = [[r.choice(pieces) for _ in range(r.randrange(6))] for _ in range(r.randint(1, 6))]
            s = '|'.join((''.join((p[0] for p in f)) for f in a))
            v = [''.join((p[1] for p in f)) for f in a]
            yield ((s + '"' if i % 7 == 0 else s,), ERR if i % 7 == 0 else v)
    if k == 'ledger':
        for i in range(100):
            e = [(r.randrange(-2, 6), r.randrange(5), r.choice('ABC'), r.choice([None, -2, 0, 2, 6])) for _ in range(i % 24)]
            at = r.randrange(-2, 6)
            curr = {}
            for (t, x, u, n) in sorted(e, key=lambda z: z[0]):
                if t <= at:
                    curr[x] = (u, n)
            live = [(u, n) for (u, n) in curr.values() if n is not None]
            yield ((e, at), {a: sum((n for (u, n) in live if u == a)) for (a, _) in live})
    if k == 'graph':
        yield (({'x': ['y'], 'y': ['x'], 'z': ['b', 'b']}, ['z', 'z', 'c']), ['b', 'c', 'z'])
        yield (({str(i): [str(i - 1)] for i in range(1, 5000)}, ['4999']), [str(i) for i in range(5000)])
        for i in range(98):
            nodes = list('abcdefg')
            r.shuffle(nodes)
            dep = {v: r.choices(nodes[:j] if i % 2 == 0 else nodes, k=r.randrange(4)) for (j, v) in enumerate(nodes) if j and r.random() < 0.9}
            targets = r.choices(nodes, k=r.randrange(6))
            need = set(targets)
            for _ in nodes:
                need.update((w for v in list(need) for w in dep.get(v, [])))
            order = []
            while need:
                nxt = min((v for v in need if need.isdisjoint(dep.get(v, []))), default=None)
                if nxt is None:
                    break
                need.remove(nxt)
                order.append(nxt)
            yield ((dep, targets), ERR if need else order)
    if k == 'bucket':
        for i in range(100):
            log = [(r.randint(-6, 8), r.choice('ABC')) for _ in range(i % 32)]
            n = r.randrange(5)
            w = r.randint(1, 7)
            res = [False] * len(log)
            seen = []
            for j in sorted(range(len(log)), key=lambda j: log[j][0]):
                (t, u) = log[j]
                if sum((v == u and x > t - w for (x, v) in seen)) < n:
                    res[j] = True
                    seen.append((t, u))
            yield ((log, n, w), res)
    if k == 'rounding':
        for i in range(100):
            n = r.choice([0, 7, -5, -1, 2 ** 91 + 3, -2 ** 89 - 1])
            w = [r.choice([0, 0, 1, 1, 2, 7, 2 ** 92 + 7]) for _ in range(i % 12)]
            if not sum(w):
                yield ((n, w), ERR if n else [0] * len(w))
                continue
            exact = [Fraction(abs(n) * v, sum(w)) for v in w]
            a = list(map(int, exact))
            rank = sorted(range(len(w)), key=lambda j: a[j] - exact[j])
            for j in rank[:abs(n) - sum(a)]:
                a[j] += 1
            yield ((n, w), a if n >= 0 else [-v for v in a])

def test(k, filename):
    fun = runpy.run_path(str(filename))[names[k]]
    fails = []
    for (i, (args, ans)) in enumerate(cases(k)):
        inp = copy.deepcopy(args)
        try:
            v = fun(*inp)
        except ValueError:
            v = ERR
        except Exception as e:
            v = type(e)
        if v != ans or inp != args or (k == 'bucket' and any((type(t) != bool for t in v))) or (k == 'rounding' and isinstance(v, list) and any((type(t) != int for t in v))):
            fails.append(i)
    assert i == 99
    return fails


if __name__ == "__main__":
    print(json.dumps(test(sys.argv[1], sys.argv[2])))
