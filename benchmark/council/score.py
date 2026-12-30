"""Score a complete prediction file, e.g. python3 benchmark/council/score.py runs/local.jsonl --split dev.

Accuracy aligns projects one-to-one within each case, then counts correct assignments
and correct deferrals. Pair P/R/F1 concern pairs placed together (two deferrals are
NOT a pair). Macro F1 gives each case with at least one true pair equal weight.
An all-negative case still counts for accuracy, exact and false attachments.
Stability is the share of cases with identical member sets in ALL trials, and
separately identical displayed names. For each case max_moves counts the minimum
edits after one-to-one project alignment for the two most different trials. We sum
these counts across cases, not across trials; move_rate divides that sum by the
number of eligible sessions. Confirmed destinations cannot be freely renamed.
Unstable pairs were together in some trials but not all; two deferred sessions
never count as a pair.
"""
import argparse
from collections import Counter, defaultdict
from functools import cache
import itertools
import json
from statistics import mean
from run import HERE, cases


def groups(names):
    buckets = defaultdict(set)
    for i, name in enumerate(names):
        if name:
            buckets[name].add(i)
    return {name: frozenset(ids) for name, ids in buckets.items()}


def pairs(buckets):
    return {pair for ids in buckets.values() for pair in itertools.combinations(sorted(ids), 2)}


def matched(gold, predicted, fixed):
    # DP over subsets of the (small) gold inventory, not permutations of labels.
    targets = list(gold.items())
    suggestions = list(predicted.items())

    @cache
    def best(i, used):
        if i == len(suggestions):
            return 0
        name, ids = suggestions[i]
        value = best(i + 1, used)
        for j, (label, members) in enumerate(targets):
            if name != label and (name in fixed or label in fixed):
                continue
            overlap = len(ids & members)
            if overlap and not used & (1 << j):
                value = max(value, overlap + best(i + 1, used | (1 << j)))
        return value
    return best(0, 0)


def count(expected, actual, existing=()):
    gold, pred = groups(expected), groups(actual)
    gp, pp = pairs(gold), pairs(pred)
    correct = matched(gold, pred, existing)
    deferred = sum(not x for x in expected)
    false_adds = sum(not x and bool(y) for x, y in zip(expected, actual, strict=True))
    exact = correct + deferred - false_adds == len(expected)
    named = sum(x == y and bool(x) for x, y in zip(expected, actual))
    return Counter(n=len(expected), correct=correct + deferred - false_adds, named=named,
                   targets=len(gold), projects=len(pred), deferred=deferred,
                   false_adds=false_adds, missing=sum(bool(x) and not y for x, y in zip(expected, actual)),
                   tp=len(gp & pp), fp=len(pp - gp), fn=len(gp - pp), exact=int(exact))


def ratio(n, d):
    return n / d if d else None


def f1(c):
    return ratio(2*c['tp'], 2*c['tp'] + c['fp'] + c['fn'])


def load(path, suite):
    predictions = defaultdict(dict)
    for line in (HERE / path).read_text(encoding='utf-8').splitlines():
        p = json.loads(line)
        if p['trial'] in predictions[p['id']]:
            raise ValueError(f"duplicate: {p['id']} trial {p['trial']}")
        predictions[p['id']][p['trial']] = p
    trials = len(predictions[suite[0]['id']])
    for c in suite:
        rows = predictions[c['id']]
        if not trials or set(rows) != set(range(trials)):
            raise ValueError(f"missing trials for {c['id']}")
        for row in rows.values():
            if len(row['names']) != len(c['sessions']):
                raise ValueError(f"missing sessions for {c['id']}")
    return predictions


def membership_drift(trials, existing):
    """Compare runs to each other, without referring to the answer key."""
    choices = [groups(row) for row in trials]
    links = [pairs(g) for g in choices]
    possible = set.union(*links)
    changed = possible - set.intersection(*links)
    # Compare every pair: trial zero need not be the most divergent one.
    worst = 0
    for i, j in itertools.combinations(range(len(trials)), 2):
        deferred = sum(not a and not b for a, b in zip(trials[i], trials[j], strict=True))
        aligned = matched(choices[i], choices[j], existing)
        worst = max(worst, len(trials[i]) - deferred - aligned)
    return worst, len(changed), len(possible)


def summarize(suite, predictions):
    runs = defaultdict(Counter)
    stable = named = 0
    moves = changed = possible = 0
    macro = []
    for case in suite:
        expected = [s[0] for s in case['sessions'] if not s[4]]
        trials = []
        for t, row in predictions[case['id']].items():
            actual = []
            for session, name in zip(case['sessions'], row['names'], strict=True):
                if not session[4]:
                    actual.append(name)
                elif name:
                    raise ValueError('excluded session in a suggestion')
            trials.append(tuple(actual))
            c = count(expected, actual, case.get('existing', []))
            c['fallback'] = int(row['method'] == 'localFallback')
            runs[t].update(c)
            if c['tp'] + c['fn']:
                macro.append(f1(c))
        distance, churn, union = membership_drift(trials, case.get('existing', []))
        moves += distance
        changed += churn
        possible += union
        stable += distance == 0
        named += len(set(trials)) == 1
    total = sum(runs.values(), Counter())
    n = len(suite)
    return dict(cases=n, trials=len(runs), eligible=runs[0]['n'], targets=runs[0]['targets'],
                accuracy=total['correct']/total['n'], precision=ratio(total['tp'], total['tp']+total['fp']),
                recall=ratio(total['tp'], total['tp']+total['fn']), f1=f1(total),
                macro_f1=mean(macro) if macro else None, exact=total['exact']/(n*len(runs)),
                literal_name_recall=ratio(total['named'],total['n']-total['deferred']),
                stable=stable/n if len(runs)>1 else None, named_stable=named/n if len(runs)>1 else None,
                max_moves=moves if len(runs) > 1 else None,
                move_rate=ratio(moves, runs[0]['n']) if len(runs) > 1 else None,
                unstable_pairs=changed if len(runs) > 1 else None,
                ever_grouped_pairs=possible,
                false_attach_rate=ratio(total['false_adds'],total['deferred']),
                missing_rate=ratio(total['missing'],total['n']-total['deferred']),
                fallback=total['fallback'], trial_f1=[f1(c) for c in runs.values()], totals=total)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('predictions')
    parser.add_argument('--split', choices=['dev', 'holdout', 'all'], default='all')
    parser.add_argument('--families', action='store_true')
    args = parser.parse_args()
    suite = cases(args.split)
    predictions = load(args.predictions, suite)
    result = {'overall': summarize(suite, predictions)}
    if args.families:
        for name in sorted({c['family'] for c in suite}):
            result[name] = summarize([c for c in suite if c['family'] == name], predictions)
    print(json.dumps(result, indent=2, ensure_ascii=False))
