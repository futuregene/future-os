#!/usr/bin/env python3
"""Check repository documentation: placement, bilingual pairing, links,
wiki targets and fences.

Run from any directory: python3 scripts/docs/check-docs.py
Uses git's file inventory (including new, non-ignored docs), not the skills
submodule's third-party references. Does not fetch remote URLs or check anchors.
This is a structural check, not a substitute for source-based factual review.

Rules
1. Placement: every .md/.mdx/.rst file must live under docs/, except the
   root-level files in WHITELIST (repo entry points and legal files, plus
   desktop/CLAUDE.md), compiled runtime prompt assets, and the companion
   files explicitly listed in WHITELIST. The only documentation .txt files are the
   release-package readmes under docs/dist/ (path is frozen: the signed and
   portable release workflows copy these files verbatim).
2. Bilingual pairing. Every .md under docs/ needs both languages, plus the
   extra paths in EXTRA_PAIR_SCOPED:
   - default rule: name.md <-> name.zh-CN.md.
   - docs/wiki/: en/ and zh/ must contain the same basenames.
   - docs/dist/: each readme needs its -en counterpart and vice versa.
   The rule is "all of docs/" rather than a list of known directories, so a
   newly added docs/ subdirectory inherits the bilingual requirement instead
   of silently escaping it. docs/testing/ and docs/archives/testing/ are the
   deliberate exceptions (PAIR_EXEMPT): they hold the coverage campaign's
   agent-facing task records (and the superseded snapshots moved out of them),
   not user documentation, so they are not required to be bilingual.
   Files whose pair is still being written are listed in BILINGUAL_PENDING.
   That list is temporary debt: an entry is a warning in a normal run and a
   failure under --strict-pending, which additionally requires the list to be
   empty — i.e. bilingualization fully complete.
3. Structure: local markdown links resolve, wiki [[...]] targets resolve,
   code fences are closed. When either docs index lists a bilingual page,
   each index must link to its own language's version.
4. Script references: every repo-internal `scripts/...` path named in a
   current doc must exist in the working tree (see SCRIPTS_PATH). Refs are
   checked on the raw text, so code blocks, inline code and the generated
   wiki header comment are covered; docs/archives/ is exempt because it is
   frozen history that describes the tree as it was. A documented glob
   (`test-windows-sandbox*.ps1`) must match at least one file, and Windows
   separators are normalised before the check.

Each finding carries the path it is *about* (`Diagnostic.path`), so --scope
filters by affected file. Filtering on the printed message instead would drop
findings whose text does not begin with a path (bilingual-pairing diagnostics
did), silently passing a scoped run that should have failed.
"""

from pathlib import Path
import argparse
import re
import subprocess
import sys
from urllib.parse import unquote, urlsplit


ROOT = Path(__file__).resolve().parent.parent.parent
LINK = re.compile(r"!?\[[^\]\n]*\]\((<[^>\n]+>|[^)\n]+)\)")
WIKI = re.compile(r"\[\[([^]\n]+)\]\]")
FENCE = re.compile(r"^\s*(?:>\s*)*(`{3,}|~{3,})(.*)$")
INLINE_CODE = re.compile(r"(`+).*?\1")
# Repo-internal `scripts/...` references inside current docs. Both separators
# are accepted because the docs quote PowerShell command lines
# (`.\scripts\tests\x.ps1`); the reference is normalised to POSIX before the
# existence check. `*`/`?` keep a documented glob in one token so it can be
# expanded (it must match at least one file), and the trailing character
# class drops sentence punctuation that follows a bare path.
SCRIPTS_PATH = re.compile(
    r"(?<![A-Za-z0-9_/\-])scripts[\\/][A-Za-z0-9_.\\/\-*?]*[A-Za-z0-9_*?]"
)


class Diagnostic:
    """One finding: `path` is the affected repo-relative file (used by
    --scope), `message` is the line to print."""

    __slots__ = ("path", "message")

    def __init__(self, path, message):
        self.path = path
        self.message = message

    def __str__(self):
        return self.message

    def __repr__(self):
        return f"Diagnostic({self.path!r}, {self.message!r})"


def diagnostic(path, message):
    return Diagnostic(path, message)


# Repository entry points, runtime assets and companion files outside docs/.
WHITELIST = {
    "AGENTS.md",
    "README.md",
    "README.zh-CN.md",
    "SECURITY.md",
    "SECURITY.zh-CN.md",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_NOTICES.zh-CN.md",
    "desktop/CLAUDE.md",
    # Compiled runtime prompt assets, loaded through include_str!. Their
    # placement belongs to the prompt module; they are not user documentation.
    "agent/src/prompt/approval.md",
    "agent/src/prompt/communication.md",
    "agent/src/prompt/choice.md",
    "agent/src/prompt/computer_use.md",
    "agent/src/prompt/execution.md",
    # session_prompt.rs embeds this prompt for multi-agent conversations.
    "agent/src/rpc/multi_agent.md",
    # The apps skill ships inside the binary (include_str!) and is written to
    # ~/.future/agent/skills/future-app/SKILL.md by `future app skill`; it is
    # a runtime asset of the app module, not user documentation.
    "host/src/apps/skill.md",
    # Written into ~/.future/apps/ on first use through include_str!: the shared
    # apps workspace instructions and its shared/ README, runtime assets rather
    # than user documentation.
    "host/src/apps/workspace_agents.md",
    "host/src/apps/workspace_shared_readme.md",
    # Release-pipeline dependency: build-macos-signed.yml, build-windows-signed.yml
    # and build-linux.yaml copy this provenance notice into the shipped
    # licenses/goal/ directory. It cannot move under docs/ without editing those
    # workflows, so it is whitelisted for placement only — bilingual pairing is
    # still enforced through EXTRA_PAIR_SCOPED below.
    "orchestration/goal/UPSTREAM.md",
    "orchestration/goal/UPSTREAM.zh-CN.md",
    # Experiment companion docs. They sit beside the scripts they describe because a reader
    # reproducing a run needs the commands and the flags together with the code, and they
    # must move with it. The findings themselves are under docs/internals/compaction/.
    "scripts/compaction_experiment/README.md",
    "scripts/compaction_experiment/CLOSED_BOOK_PROTOCOL.md",
    "scripts/compaction_experiment/OPEN_BOOK_PROTOCOL.md",
    # Mutation-testing evidence companion doc for scripts/measure/mutation/:
    # it annotates the runner's baseline logs, so it travels with them. It is
    # an agent-run record like docs/testing/, so no bilingual pair is required.
    "scripts/measure/mutation/policy-defaults-finding.md",
    # Mutation-testing runner directory guide; it sits beside the scripts it
    # describes (same pattern as scripts/README.md).
    "scripts/measure/mutation/README.md",
    "scripts/measure/mutation/README.zh-CN.md",
    # Directory layout guides; they sit beside the scripts they describe.
    "scripts/README.md",
    "scripts/README.zh-CN.md",
    # Benchmark companion instructions stay with the reproducible runner and
    # datasets at the user's requested location. Keep this exception explicit.
    "benchmark/README.md",
    "benchmark/fusion/README.md",
    "benchmark/autoreview/README.md",
    # Independent 10x verification suite companion guide (sits beside
    # verify.mjs and the Vitest config it documents).
    "benchmark/tenx/README.md",
    "benchmark/tenx/memory/README.md",
    # Individual measurement reports travel with their repro scripts.
    "benchmark/tenx/gpu-memory/README.md",
    "benchmark/tenx/graphics-memory/README.md",
    "benchmark/tenx/lifecycle/README.md",
    "benchmark/tenx/long-memory/README.md",
    "benchmark/tenx/release-memory/README.md",
    "benchmark/tenx/renderer-recycle/README.md",
    "benchmark/tenx/ui/README.md",
    "benchmark/tenx/ui-fixes/README.md",
    "benchmark/tenx/webview-native/README.md",
    "benchmark/tenx/webview-reset/README.md",
    "benchmark/autoreview/baselines/2026-11-20-prompt-v6/report.md",
    "benchmark/fusion/PROTOCOL.md",
    # Computer Use benchmark guide and Android companion-service guide sit
    # beside the reproducible runner and prototype they describe.
    "benchmark/computer-use/README.md",
    "computer-use-helper/android-service/README.md",
    # Agent-run Android P3 record kept alongside the CUA helper sources.
    ".future/cua-p3-android/report.md",
    # UI harness guide: it sits beside the case library it documents, so a
    # reader editing a case has the schema and the fidelity boundary at hand.
    "harness/README.md",
    # Computer Use helper layout, protocol and per-platform packaging guide;
    # it sits beside the helper sources and scripts it describes.
    "computer-use-helper/README.md",
    # The harness's own coverage matrix: same reason, it has to sit where a case
    # author looks before adding one.
    "harness/COVERAGE.md",
    # Visual-regression baseline guide: it travels with the baselines it
    # explains, so whoever refreshes one reads how (and why) beside the frames.
    "harness/visual/README.md",
}

# Bilingual pairing also applies to these paths outside docs/.
EXTRA_PAIR_SCOPED = {
    "orchestration/goal/UPSTREAM.md",
    # Root documents that stay at the repo root by convention (GitHub surfaces,
    # legal notices) but are still user-facing documents and must be bilingual.
    # AGENTS.md / desktop/CLAUDE.md are deliberately excluded: they are
    # agent-harness instruction files, not documentation read by users.
    "SECURITY.md",
    "THIRD_PARTY_NOTICES.md",
    # Bilingual layout guide; the English side registers the pair rule for both.
    "scripts/README.md",
    # Bilingual mutation-runner guide; same arrangement as scripts/README.md.
    "scripts/measure/mutation/README.md",
}

# docs/ subtrees that enforce bilingual coverage by a different rule and are
# therefore excluded from the name.md <-> name.zh-CN.md check.
PAIR_BY_OTHER_RULE = ("docs/wiki/", "docs/dist/")

# docs/testing/ holds the coverage campaign's task records (waiver ledgers,
# dimension evidence, gate commands, run identities) and docs/archives/testing/
# holds the superseded snapshots moved out of it. They are agent-facing working
# notes, not user documentation, so the name.md <-> name.zh-CN.md rule does not
# apply there. The exemption is a narrow prefix match on these directories:
# placement, link, fence and scripts-path checks still apply inside them.
PAIR_EXEMPT = ("docs/testing/", "docs/archives/testing/")

# Docs whose missing language pair is scheduled for the bilingualization PR.
# Each entry is the path of the existing file (relative to the repo root,
# POSIX separators). Adding a pair without removing the entry is an error.
#
# Empty, and it should stay that way: `docs/hpc-westlake-guide.zh-CN.md` was its
# only entry, and that page was removed from the tree rather than given an
# English pair — a guide for one institution's cluster, which the repository
# does not otherwise document. With no debt left, --strict-pending passes and
# `make check-docs` is a clean gate again instead of a standing red that every
# unrelated change had to explain.
#
# Kept as a dict literal rather than `set()`: `scripts/tests/test-check-docs.py`
# builds its debt fixture by inserting an entry after this assignment's opening
# brace.
BILINGUAL_PENDING = {
}


def prose_lines(text):
    """Yield line numbers/prose, plus a final unclosed-fence diagnostic if any."""
    text = re.sub(
        r"<!--.*?-->", lambda match: "\n" * match[0].count("\n"), text, flags=re.S
    )
    opened = None
    for number, line in enumerate(text.splitlines(), 1):
        match = FENCE.match(line)
        if match:
            marker, suffix = match.groups()
            if opened is None:
                opened = (marker[0], len(marker), number)
            elif marker[0] == opened[0] and len(marker) >= opened[1] and not suffix.strip():
                opened = None
            continue
        if opened is None:
            yield number, INLINE_CODE.sub("", line), None
    if opened:
        yield opened[2], "", "unclosed code fence"


def load_submodule_paths(root):
    """Directories declared as git submodules — their contents are not in the
    index and may not be checked out, so link existence cannot be verified."""
    gitmodules = root / ".gitmodules"
    if not gitmodules.is_file():
        return []
    paths = []
    for line in gitmodules.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("path = "):
            paths.append(root / Path(line[len("path = "):]))
    return paths


def in_submodule(destination, submodule_paths):
    return any(
        destination == sub or sub in destination.parents
        for sub in submodule_paths
    )


def check_scripts_paths(root, relative, text):
    """Every repo-internal `scripts/...` reference in a current doc must exist.

    Runs on the raw text (not prose_lines): the stale reference this rule was
    written for lived in the generated wiki pages' HTML header comment, which
    the prose filter strips, and command lines mostly sit in code fences.
    """
    errors = []
    for number, line in enumerate(text.splitlines(), 1):
        for match in SCRIPTS_PATH.finditer(line):
            ref = match.group(0).replace("\\", "/")
            if not any(root.glob(ref)):
                errors.append(
                    diagnostic(
                        relative,
                        f"{relative}:{number}: missing scripts path {ref}",
                    )
                )
    return errors


def local_targets(path, line):
    for match in LINK.finditer(line):
        target = match[1].strip()
        if target.startswith("<"):
            target = target[1:-1]
        else:
            target = re.split(r'\s+[\"\']', target, maxsplit=1)[0]
        parsed = urlsplit(target)
        if parsed.scheme or parsed.netloc or not parsed.path:
            continue
        yield target, (path.parent / unquote(parsed.path)).resolve()


def check_file(root, relative, submodule_paths):
    errors = []
    path = root / relative
    is_wiki = Path(relative).parts[:2] == ("docs", "wiki")
    text = path.read_text(encoding="utf-8")
    if not relative.startswith("docs/archives/"):
        errors.extend(check_scripts_paths(root, relative, text))
    for number, line, error in prose_lines(text):
        if error:
            errors.append(diagnostic(relative, f"{relative}:{number}: {error}"))
        for target, destination in local_targets(path, line):
            if not destination.exists():
                if in_submodule(destination, submodule_paths):
                    continue
                errors.append(
                    diagnostic(relative, f"{relative}:{number}: missing local target {target}")
                )
        if is_wiki:
            for match in WIKI.finditer(line):
                target = match[1].rsplit("|", 1)[-1].split("#", 1)[0]
                if not target or urlsplit(target).scheme:
                    continue
                destination = path.parent / target
                if not destination.suffix:
                    destination = destination.with_suffix(".md")
                if not destination.is_file():
                    errors.append(
                        diagnostic(relative, f"{relative}:{number}: missing wiki page {target}")
                    )
    return errors


def md_pair(relative):
    """The bilingual counterpart path of a .md doc, or None if not applicable."""
    if relative.endswith(".zh-CN.md"):
        return relative[: -len(".zh-CN.md")] + ".md"
    return relative.replace(".md", ".zh-CN.md", 1)


def in_pair_scope(relative):
    """Does the name.md <-> name.zh-CN.md rule apply to this file?

    Deliberately "all of docs/" rather than an allowlist of directories: a new
    docs/ subdirectory must inherit the requirement. An allowlist let
    docs/verification/ escape the check entirely. docs/testing/ and
    docs/archives/testing/ are the exceptions (PAIR_EXEMPT): they hold agent
    task records, not user docs.
    """
    if not relative.endswith(".md"):
        return False
    if relative.startswith(PAIR_EXEMPT):
        return False
    if relative in EXTRA_PAIR_SCOPED or md_pair(relative) in EXTRA_PAIR_SCOPED:
        return True
    if not relative.startswith("docs/"):
        return False
    return not relative.startswith(PAIR_BY_OTHER_RULE)


def check_index_links(root, docs):
    """A translated file is not discoverable if only one index links it."""
    indexes = ("docs/README.md", "docs/README.zh-CN.md")
    inventory = set(docs)
    links = {}
    for index in indexes:
        path = root / index
        if not path.is_file():
            return []  # cannot compare without both indexes
        links[index] = set()
        for _, line, _ in prose_lines(path.read_text(encoding="utf-8")):
            for _, dest in local_targets(path, line):
                if (root / "docs") in dest.parents:
                    links[index].add(dest.relative_to(root).as_posix())

    pairs = set()
    for page in links[indexes[0]] | links[indexes[1]]:
        if page in indexes or not page.endswith(".md"):
            continue
        if page.startswith(("docs/wiki/en/", "docs/wiki/zh/")):
            name = page.split("/", 3)[-1]
            pair = (f"docs/wiki/en/{name}", f"docs/wiki/zh/{name}")
        else:
            pair = (md_pair(page), page) if page.endswith(".zh-CN.md") else (page, md_pair(page))
        if all(item in inventory for item in pair):
            pairs.add(pair)

    errors = []
    for pair in sorted(pairs):
        for index, page in zip(indexes, pair):
            if page not in links[index]:
                errors.append(diagnostic(index, f"{index}: missing index link to {page[5:]}"))
    return errors


def check_packaging_pairs(docs):
    errors = []
    seen = set()
    for rel in docs:
        if not rel.startswith("docs/dist/") or not rel.endswith(".txt"):
            continue
        seen.add(rel)
        name = Path(rel).name
        if name.endswith("-en.txt"):
            pair = Path(rel).with_name(name[: -len("-en.txt")] + ".txt")
        else:
            pair = Path(rel).with_name(Path(name).stem + "-en.txt")
        if not (ROOT / pair).is_file():
            errors.append(
                diagnostic(pair.as_posix(), f"packaging bilingual readme missing: {pair.as_posix()}")
            )
    return errors


def check_bilingual_pairs(docs, strict_pending=False):
    errors = []
    warnings = []
    existing = {rel for rel in docs if rel.endswith(".md")}
    for rel in sorted(existing):
        if not in_pair_scope(rel):
            continue
        pair = md_pair(rel)
        if pair in existing:
            continue
        if rel in BILINGUAL_PENDING:
            continue  # debt recorded below (warning, or failure under --strict-pending)
        errors.append(
            diagnostic(rel, f"bilingual pair missing: {rel} (expected {pair})")
        )
    for rel in sorted(BILINGUAL_PENDING):
        # Debt-list hygiene: reported as a warning during the bilingualization
        # work (several workers land pairs concurrently, so the hand-owned list
        # is transiently ahead of the tree) and enforced as a hard failure by
        # the final acceptance run.
        bucket = errors if strict_pending else warnings
        if rel not in existing:
            bucket.append(
                diagnostic(rel, f"BILINGUAL_PENDING entry does not exist: {rel}")
            )
        elif md_pair(rel) in existing:
            bucket.append(
                diagnostic(
                    rel,
                    f"BILINGUAL_PENDING entry is stale — pair landed, remove it: {rel}",
                )
            )
    if strict_pending:
        # --strict-pending means "this repository's documentation is complete":
        # any outstanding debt is a failure even though the list is self-
        # consistent. Without this, a scoped list could hold a missing pair
        # indefinitely and still report success.
        for rel in sorted(BILINGUAL_PENDING):
            if rel in existing and md_pair(rel) not in existing:
                errors.append(
                    diagnostic(
                        rel,
                        f"bilingual debt remains: {rel} still has no {md_pair(rel)}",
                    )
                )
    english = {p.name for p in (ROOT / "docs/wiki/en").glob("*.md")}
    chinese = {p.name for p in (ROOT / "docs/wiki/zh").glob("*.md")}
    for name in sorted(english ^ chinese):
        page = f"docs/wiki/{'en' if name in english else 'zh'}/{name}"
        errors.append(diagnostic(page, f"wiki bilingual page missing: {page}"))
    return errors, warnings


def scoped(diagnostics, scope):
    """Keep only findings about files inside `scope` path prefixes.

    Concurrent workers each own a slice of the tree. A global verdict would
    fail every one of them for a peer's in-flight state, so slices validate
    with --scope while the unscoped run stays authoritative for final
    acceptance. Filtering uses the finding's affected path, not its printed
    text.
    """
    if not scope:
        return diagnostics

    def in_scope(path):
        return any(
            path == prefix or path.startswith(prefix.rstrip("/") + "/")
            for prefix in scope
        )

    return [item for item in diagnostics if in_scope(item.path)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--scope",
        help="comma-separated path prefixes; report only diagnostics within them",
    )
    parser.add_argument(
        "--strict-pending",
        action="store_true",
        help=(
            "require complete bilingual coverage: BILINGUAL_PENDING must be "
            "empty and every entry valid (final-acceptance mode)"
        ),
    )
    args = parser.parse_args()
    scope = [part for part in (args.scope or "").split(",") if part]
    inventory = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
        cwd=ROOT,
    ).decode().split("\0")
    docs = sorted({
        name for name in inventory
        if name.endswith((".md", ".mdx", ".rst"))
        or (name.startswith("docs/dist/") and name.endswith(".txt"))
        or (name.startswith("docs/") and name.endswith(".txt"))
    })
    errors = []
    for rel in docs:
        if rel.endswith(".txt"):
            if rel.startswith("docs/") and not rel.startswith("docs/dist/"):
                errors.append(
                    diagnostic(rel, f"{rel}: documentation .txt outside docs/dist/")
                )
            continue
        if not rel.startswith("docs/"):
            if rel in WHITELIST:
                continue
            errors.append(
                diagnostic(rel, f"{rel}: markdown file outside docs/ (not whitelisted)")
            )
    for rel in sorted(WHITELIST):
        if not (ROOT / rel).is_file():
            errors.append(diagnostic(rel, f"whitelist entry does not exist: {rel}"))
    submodule_paths = load_submodule_paths(ROOT)
    for rel in docs:
        if (ROOT / rel).is_file():
            errors.extend(check_file(ROOT, rel, submodule_paths))
    bilingual_errors, warnings = check_bilingual_pairs(docs, args.strict_pending)
    errors.extend(bilingual_errors)
    errors.extend(check_packaging_pairs(docs))
    errors.extend(check_index_links(ROOT, docs))
    errors = scoped(errors, scope)
    warnings = scoped(warnings, scope)
    if warnings:
        print("warnings:", file=sys.stderr)
        print("\n".join(str(item) for item in warnings), file=sys.stderr)
    if errors:
        print("\n".join(str(item) for item in errors), file=sys.stderr)
        return 1
    if scope:
        print(
            f"Checked {len(docs)} docs (scope: {','.join(scope)}): no diagnostics in "
            "the requested slice."
        )
        return 0
    print(
        f"Checked {len(docs)} docs: placement, bilingual pairing, local/wiki "
        f"links, index parity, script paths and fences OK "
        f"({len(BILINGUAL_PENDING)} pairs pending bilingualization)."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
