"""Offline regression tests for scripts/docs/check-docs.py.

Covers the defects fixed after the documentation reorg landed, plus the
script-path rule added by the final acceptance pass:

1. `--scope` filtered findings by their printed text, so a bilingual-pairing
   finding (whose text starts with "bilingual pair missing:", not with a path)
   was dropped and a scoped run passed when it should have failed.
2. `--strict-pending` only checked the debt list's internal hygiene, so a file
   registered as pending with no counterpart still reported success.
3. Pair scope was an allowlist of known directories, so a new docs/
   subdirectory (docs/verification/ was the real case) escaped the bilingual
   requirement entirely.
4. Repo-internal `scripts/` paths named in current docs must exist: the
   scripts reorg left `scripts/generate_models.py` in the generated wiki
   header and a glob in a sandbox page. `ScriptsPathTests` covers the rule
   (Windows separators, documented globs, docs/archives/ exemption).

The end-to-end cases run the real script in a throwaway git repository so exit
codes, not just return values, are asserted.
"""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "docs" / "check-docs.py"

spec = importlib.util.spec_from_file_location("check_docs", SCRIPT)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)

# Every whitelisted path must exist, or the checker reports it missing.
WHITELISTED_FILES = [
    "AGENTS.md",
    "README.md",
    "README.zh-CN.md",
    "SECURITY.md",
    "SECURITY.zh-CN.md",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_NOTICES.zh-CN.md",
    "desktop/CLAUDE.md",
    "agent/src/prompt/approval.md",
    "agent/src/prompt/communication.md",
    "agent/src/prompt/choice.md",
    "agent/src/prompt/computer_use.md",
    "agent/src/prompt/execution.md",
    "agent/src/rpc/multi_agent.md",
    ".future/cua-p3-android/report.md",
    "host/src/apps/skill.md",
    "host/src/apps/workspace_agents.md",
    "host/src/apps/workspace_shared_readme.md",
    "orchestration/goal/UPSTREAM.md",
    "orchestration/goal/UPSTREAM.zh-CN.md",
    "computer-use-helper/README.md",
    "computer-use-helper/android-service/README.md",
    "scripts/compaction_experiment/README.md",
    "scripts/compaction_experiment/CLOSED_BOOK_PROTOCOL.md",
    "scripts/compaction_experiment/OPEN_BOOK_PROTOCOL.md",
    "scripts/measure/mutation/policy-defaults-finding.md",
    "scripts/measure/mutation/README.md",
    "scripts/measure/mutation/README.zh-CN.md",
    "scripts/README.md",
    "scripts/README.zh-CN.md",
    "docs/README.md",
    "docs/README.zh-CN.md",
    # The whitelist's tool-directory entries. Each one sits beside the tool it
    # documents rather than under docs/, so the fixture tree has to carry it:
    # the checker reports every WHITELISTED path it cannot find ("whitelist
    # entry does not exist: ..."), which fails every end-to-end case here.
    "benchmark/README.md",
    "benchmark/autoreview/README.md",
    "benchmark/autoreview/baselines/2026-11-20-prompt-v6/report.md",
    "benchmark/computer-use/README.md",
    "benchmark/fusion/README.md",
    "benchmark/fusion/PROTOCOL.md",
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
    "harness/README.md",
    "harness/COVERAGE.md",
    "harness/visual/README.md",
]


def build_tree(extra):
    """Create a minimal valid docs tree plus `extra` {path: content}."""
    root = Path(tempfile.mkdtemp(prefix="check-docs-"))
    (root / "scripts" / "docs").mkdir(parents=True)
    (root / "scripts" / "docs" / "check-docs.py").write_text(
        SCRIPT.read_text(encoding="utf-8"), encoding="utf-8"
    )
    files = {path: "" for path in WHITELISTED_FILES}
    files.update(extra)
    for rel, content in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content)
    for command in (
        ["git", "init", "-q"],
        ["git", "add", "-A"],
        ["git", "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "fixture"],
    ):
        subprocess.run(command, cwd=root, check=True)
    return root


def run(root, *args):
    return subprocess.run(
        [sys.executable, "scripts/docs/check-docs.py", *args],
        cwd=root, capture_output=True, text=True,
    )


class ScopedFilteringTests(unittest.TestCase):
    """Defect 1: --scope must not hide findings based on their wording."""

    def test_scoped_keeps_an_in_scope_bilingual_finding(self):
        item = checker.diagnostic(
            "docs/guide/probe.md",
            "bilingual pair missing: docs/guide/probe.md (expected docs/guide/probe.zh-CN.md)",
        )
        self.assertEqual([str(x) for x in checker.scoped([item], ["docs/guide"])], [str(item)])

    def test_scoped_uses_the_affected_path_not_the_message(self):
        inside = checker.diagnostic("docs/guide/a.md", "some wording with no path prefix")
        outside = checker.diagnostic("docs/architecture/b.md", "some wording with no path prefix")
        kept = checker.scoped([inside, outside], ["docs/guide"])
        self.assertEqual([x.path for x in kept], ["docs/guide/a.md"])

    def test_scoped_accepts_a_file_prefix_and_rejects_a_sibling(self):
        item = checker.diagnostic("docs/guide.md", "x")
        sibling = checker.diagnostic("docs/guide-extra/a.md", "x")
        self.assertEqual([x.path for x in checker.scoped([item], ["docs/guide"])], [])
        self.assertEqual([x.path for x in checker.scoped([sibling], ["docs/guide"])], [])

    def test_no_scope_returns_everything(self):
        items = [checker.diagnostic("docs/a.md", "x"), checker.diagnostic("docs/b.md", "y")]
        self.assertEqual(checker.scoped(items, []), items)

    def test_end_to_end_scoped_run_reports_a_missing_pair(self):
        root = build_tree({"docs/guide/only-en.md": "# only\n"})
        result = run(root, "--scope", "docs/guide")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("docs/guide/only-en.md", result.stderr)


class StrictPendingTests(unittest.TestCase):
    """Defect 2: --strict-pending must mean 'bilingualization is complete'."""

    def test_strict_fails_while_debt_remains(self):
        docs = ["docs/guide/x.md"]
        original = checker.BILINGUAL_PENDING
        try:
            checker.BILINGUAL_PENDING = {"docs/guide/x.md"}
            errors, _ = checker.check_bilingual_pairs(docs, strict_pending=True)
            self.assertTrue(any("bilingual debt remains" in str(e) for e in errors), errors)
        finally:
            checker.BILINGUAL_PENDING = original

    def test_non_strict_run_reports_no_error_but_warns_on_stale_entries(self):
        docs = ["docs/guide/x.md", "docs/guide/x.zh-CN.md"]
        original = checker.BILINGUAL_PENDING
        try:
            checker.BILINGUAL_PENDING = {"docs/guide/x.md"}
            errors, warnings = checker.check_bilingual_pairs(docs, strict_pending=False)
            self.assertEqual(errors, [])
            self.assertTrue(any("stale" in str(w) for w in warnings), warnings)
        finally:
            checker.BILINGUAL_PENDING = original

    def test_strict_fails_on_an_entry_that_no_longer_exists(self):
        original = checker.BILINGUAL_PENDING
        try:
            checker.BILINGUAL_PENDING = {"docs/guide/gone.md"}
            errors, _ = checker.check_bilingual_pairs([], strict_pending=True)
            self.assertTrue(any("does not exist" in str(e) for e in errors), errors)
        finally:
            checker.BILINGUAL_PENDING = original

    def test_end_to_end_strict_run_fails_on_debt(self):
        root = build_tree({"docs/guide/only-en.md": "# only\n"})
        script = root / "scripts" / "docs" / "check-docs.py"
        text = script.read_text(encoding="utf-8").replace(
            "BILINGUAL_PENDING = {",
            'BILINGUAL_PENDING = {\n    "docs/guide/only-en.md",',
            1,
        )
        script.write_text(text, encoding="utf-8")
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        normal = run(root)
        strict = run(root, "--strict-pending")
        self.assertEqual(normal.returncode, 0, normal.stdout + normal.stderr)
        self.assertEqual(strict.returncode, 1, strict.stdout + strict.stderr)
        self.assertIn("bilingual debt remains", strict.stderr)


class PairScopeTests(unittest.TestCase):
    """Defect 3: any docs/ subdirectory must be pair-checked."""

    def test_new_and_existing_subdirectories_are_in_scope(self):
        for rel in (
            "docs/guide/a.md",
            "docs/architecture/a.md",
            "docs/internals/a.md",
            "docs/archives/a.md",
            "docs/audits/a.md",
            "docs/verification/a.md",
            "docs/brand-new-directory/a.md",
            "docs/README.md",
        ):
            with self.subTest(rel=rel):
                self.assertTrue(checker.in_pair_scope(rel))

    def test_wiki_and_dist_pair_by_their_own_rules(self):
        self.assertFalse(checker.in_pair_scope("docs/wiki/en/Home.md"))
        self.assertFalse(checker.in_pair_scope("docs/dist/readme-macos.md"))

    def test_non_markdown_and_root_paths_are_out_of_scope(self):
        self.assertFalse(checker.in_pair_scope("docs/dist/readme-macos.txt"))
        self.assertFalse(checker.in_pair_scope("README.md"))
        self.assertFalse(checker.in_pair_scope("scripts/docs/check-docs.py"))

    def test_extra_paths_are_scoped_in_both_directions(self):
        self.assertTrue(checker.in_pair_scope("SECURITY.md"))
        self.assertTrue(checker.in_pair_scope("SECURITY.zh-CN.md"))
        self.assertTrue(checker.in_pair_scope("orchestration/goal/UPSTREAM.md"))
        self.assertTrue(checker.in_pair_scope("orchestration/goal/UPSTREAM.zh-CN.md"))

    def test_md_pair_round_trips(self):
        for rel in ("docs/guide/a.md", "orchestration/goal/UPSTREAM.zh-CN.md"):
            self.assertEqual(checker.md_pair(checker.md_pair(rel)), rel)

    def test_end_to_end_new_directory_gap_is_reported(self):
        root = build_tree({"docs/verification/report.md": "# report\n"})
        result = run(root)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("docs/verification/report.md", result.stderr)


class TestingDocsPairExemptionTests(unittest.TestCase):
    """docs/testing/ and docs/archives/testing/ hold agent task records: no
    bilingual pair is required there, and no other check is relaxed."""

    def test_english_record_alone_is_accepted(self):
        result = run(build_tree({"docs/testing/foo.md": "# foo\n"}))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_english_archive_record_alone_is_accepted(self):
        result = run(build_tree({"docs/archives/testing/foo.md": "# foo\n"}))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_pair_that_does_exist_is_also_accepted(self):
        result = run(build_tree({
            "docs/testing/foo.md": "# foo\n",
            "docs/testing/foo.zh-CN.md": "# foo\n",
        }))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_the_exemption_does_not_leak_to_another_subdirectory(self):
        result = run(build_tree({"docs/guide/bar.md": "# bar\n"}))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("bilingual pair missing", result.stderr)

    def test_the_archive_exemption_does_not_leak_to_a_sibling(self):
        """docs/archives/testing/ is exempt; docs/archives/verification/ is not."""
        result = run(build_tree({"docs/archives/verification/foo.md": "# foo\n"}))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("bilingual pair missing", result.stderr)

    def test_scripts_path_rule_still_applies_inside_docs_testing(self):
        result = run(build_tree({
            "docs/testing/x.md": "# x\n\nrun `scripts/gone/tool.py`.\n",
        }))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("missing scripts path scripts/gone/tool.py", result.stderr)

    def test_prefix_is_a_directory_not_a_stem(self):
        self.assertFalse(checker.in_pair_scope("docs/testing/foo.md"))
        self.assertFalse(checker.in_pair_scope("docs/testing/foo.zh-CN.md"))
        self.assertFalse(checker.in_pair_scope("docs/archives/testing/foo.md"))
        self.assertTrue(checker.in_pair_scope("docs/archives/testing-notes/foo.md"))
        self.assertTrue(checker.in_pair_scope("docs/archives/testing.md"))
        self.assertTrue(checker.in_pair_scope("docs/testing-notes/foo.md"))
        self.assertTrue(checker.in_pair_scope("docs/testing.md"))


class ScriptsPathTests(unittest.TestCase):
    """Rule 4: repo-internal scripts/ paths named in current docs must exist."""

    def test_missing_scripts_path_fails(self):
        result = run(build_tree({
            "docs/guide/a.md": "# a\n\nrun `scripts/gone/tool.py`.\n",
            "docs/guide/a.zh-CN.md": "# a\n",
        }))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("missing scripts path scripts/gone/tool.py", result.stderr)

    def test_existing_scripts_path_passes(self):
        result = run(build_tree({
            "docs/guide/a.md": "# a\n\nrun `scripts/docs/check-docs.py`.\n",
            "docs/guide/a.zh-CN.md": "# a\n",
        }))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_documented_glob_must_match_at_least_one_file(self):
        payload = {
            "docs/guide/a.md": "# a\n\nsee `scripts/dev/test-windows-*.ps1`.\n",
            "docs/guide/a.zh-CN.md": "# a\n",
        }
        missing = run(build_tree(payload))
        self.assertEqual(missing.returncode, 1, missing.stdout + missing.stderr)
        self.assertIn(
            "missing scripts path scripts/dev/test-windows-*.ps1", missing.stderr
        )
        payload["scripts/dev/test-windows-one.ps1"] = ""
        present = run(build_tree(payload))
        self.assertEqual(present.returncode, 0, present.stdout + present.stderr)

    def test_windows_separators_are_normalised(self):
        result = run(build_tree({
            "docs/guide/a.md": "# a\n\npowershell -File .\\scripts\\dev\\gone.ps1\n",
            "docs/guide/a.zh-CN.md": "# a\n",
        }))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("missing scripts path scripts/dev/gone.ps1", result.stderr)

    def test_sentence_punctuation_is_not_part_of_the_path(self):
        result = run(build_tree({
            "docs/guide/a.md": "# a\n\nThe entry point is scripts/docs/check-docs.py.\n",
            "docs/guide/a.zh-CN.md": "# a\n",
        }))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_archived_docs_are_exempt(self):
        result = run(build_tree({
            "docs/archives/old.md": "# old\n\nrun `scripts/gone/tool.py`.\n",
            "docs/archives/old.zh-CN.md": "# old\n",
        }))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class NegativeControlTests(unittest.TestCase):
    """A checker that never fails is worthless: prove it still catches regressions."""

    def test_clean_fixture_passes(self):
        result = run(build_tree({}))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_runtime_prompts_are_assets_and_inline_link_examples_are_not_targets(self):
        result = run(build_tree({
            "agent/src/prompt/approval.md": "# Approval\n",
            "agent/src/prompt/execution.md": "# Execution\n",
            "agent/src/prompt/communication.md": "Use `[name](<path>)` or `[notes.txt](<./notes.txt>)`.\n",
        }))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_multi_agent_prompt_does_not_exempt_the_rpc_directory(self):
        result = run(build_tree({"agent/src/rpc/notes.md": "# stray\n"}))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("agent/src/rpc/notes.md: markdown file outside docs/", result.stderr)
        self.assertNotIn("agent/src/rpc/multi_agent.md", result.stderr)

    def test_stray_markdown_outside_docs_fails(self):
        result = run(build_tree({"stray.md": "# stray\n"}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("outside docs/", result.stderr)

    def test_tenx_companions_do_not_exempt_the_tree_or_script_references(self):
        result = run(build_tree({
            "benchmark/tenx/ui/notes.md": "# stray\n",
            "benchmark/tenx/ui/README.md": "See `scripts/gone/tool.py`.\n",
        }))
        self.assertEqual(result.returncode, 1)
        self.assertIn("benchmark/tenx/ui/notes.md: markdown file outside docs/", result.stderr)
        self.assertIn("missing scripts path scripts/gone/tool.py", result.stderr)

    def test_broken_local_link_fails(self):
        result = run(build_tree({"docs/guide/a.md": "# a\n\n[dead](missing.md)\n",
                                 "docs/guide/a.zh-CN.md": "# a\n"}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("missing local target", result.stderr)

    def test_index_entry_requires_navigation_in_both_languages(self):
        root = build_tree({
            "docs/guide/topic.md": "# Topic\n",
            "docs/guide/topic.zh-CN.md": "# 主题\n",
            "docs/README.md": "[Topic](guide/topic.md#start)\n",
            "docs/README.zh-CN.md": "[English](guide/topic.md)\n",
        })
        result = run(root, "--scope", "docs/README.zh-CN.md")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("missing index link to guide/topic.zh-CN.md", result.stderr)
        (root / "docs/README.zh-CN.md").write_text(
            "[主题](./guide/topic.zh-CN.md)\n", encoding="utf-8"
        )
        result = run(root)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_index_parity_uses_wiki_directories_and_ignores_language_switches(self):
        root = build_tree({
            "docs/wiki/en/Page.md": "# Page\n",
            "docs/wiki/zh/Page.md": "# Page\n",
            "docs/README.md": "[Chinese](README.zh-CN.md)\n",
            "docs/README.zh-CN.md": "[English](README.md)\n[Page](wiki/zh/Page.md)\n",
        })
        result = run(root)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(result.stderr.strip(), "docs/README.md: missing index link to wiki/en/Page.md")

    def test_unpaired_wiki_page_fails(self):
        result = run(build_tree({"docs/wiki/en/Only.md": "# only\n"}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("wiki bilingual page missing", result.stderr)

    def test_missing_english_packaging_readme_fails(self):
        result = run(build_tree({"docs/dist/readme-linux.txt": "zh\n"}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("packaging bilingual readme missing", result.stderr)

    def test_removing_a_pair_fails(self):
        result = run(build_tree({"docs/guide/a.md": "# a\n"}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("bilingual pair missing", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
