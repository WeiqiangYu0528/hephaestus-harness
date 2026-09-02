#!/usr/bin/env python3
"""Tests for `todo_experiment.py` (docs/plans/todo-plan.md Task 10).

**Tests first** (Task 10's own discipline): builds a fixture `hephaestus.db` in a temp dir by
INSERTING rows through the EXACT `CREATE TABLE` statements `crates/server/src/schema.rs::DDL`
creates (copied verbatim below, not re-derived) and hand-written event JSON matching the shapes
documented in `todo_experiment.py`'s own module docstring. Nothing here calls into `cargo` or
any Rust crate — Python 3 stdlib only (`sqlite3`, `json`, `unittest`), matching
`scripts/check_boundaries.py`'s own no-new-dependency rule.

Run with: `python3 -m unittest scripts/todo_experiment_test.py -v` or
`python3 scripts/todo_experiment_test.py`.
"""

from __future__ import annotations

import io
import json
import sqlite3
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import todo_experiment as te  # noqa: E402

# Copied verbatim from crates/server/src/schema.rs::DDL (DB_SCHEMA_VERSION == 2 at the time of
# copying). If that constant or this DDL changes, re-copy it here — the fixture must build the
# real shape, not a simplified stand-in, because the script under test reads real
# hephaestus.db files.
DDL = """
CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;

CREATE TABLE sessions (
  id                  TEXT PRIMARY KEY,
  cwd                 TEXT    NOT NULL,
  model               TEXT    NOT NULL,
  schema_version      INTEGER NOT NULL,
  created_at          INTEGER NOT NULL,
  updated_at          INTEGER NOT NULL,
  next_seq            INTEGER NOT NULL,
  parent_session      TEXT,
  parent_seq          INTEGER,
  forked_from_session TEXT,
  forked_from_seq     INTEGER,
  closed_at           INTEGER,
  last_turn           INTEGER,
  last_step_turn      INTEGER,
  last_step_step      INTEGER,
  hidden_at           INTEGER
) STRICT;

CREATE TABLE events (
  session TEXT    NOT NULL REFERENCES sessions(id),
  seq     INTEGER NOT NULL,
  at      INTEGER NOT NULL,
  kind    TEXT    NOT NULL,
  surface INTEGER NOT NULL,
  turn    INTEGER,
  step    INTEGER,
  lane    INTEGER,
  slot    INTEGER,
  body    TEXT    NOT NULL,
  PRIMARY KEY (session, seq)
) STRICT, WITHOUT ROWID;

CREATE INDEX events_surface ON events(session, surface, turn, step, lane, slot);
CREATE INDEX events_kind    ON events(session, kind, seq);

CREATE VIEW metrics AS
  SELECT session, seq, at, json_extract(body, '$.journal.sample.metric') AS metric, body
  FROM events WHERE kind = 'metric';

CREATE TABLE blobs (
  hash       TEXT    NOT NULL PRIMARY KEY,
  mime       TEXT    NOT NULL,
  width      INTEGER NOT NULL,
  height     INTEGER NOT NULL,
  size       INTEGER NOT NULL,
  bytes      BLOB    NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
"""


class Fixture:
    """A throwaway `hephaestus.db`-shaped SQLite file, built via the real DDL. Never the real
    `SessionStore` — this bypasses `EventLog::append` entirely and inserts rows directly,
    exactly what "the script reads real hephaestus.db files" requires a test to prove against."""

    def __init__(self, path: Path):
        self.path = path
        self.conn = sqlite3.connect(str(path))
        self.conn.executescript(DDL)
        self._next_seq: dict[str, int] = {}

    def add_session(self, session_id: str, cwd: str = "/tmp", model: str = "test-model") -> None:
        self.conn.execute(
            "INSERT INTO sessions (id, cwd, model, schema_version, created_at, updated_at, "
            "next_seq) VALUES (?, ?, ?, ?, ?, ?, ?)",
            (session_id, cwd, model, 1, 0, 0, 0),
        )

    def add_event(
        self,
        session_id: str,
        body: dict,
        *,
        at: int = 0,
        kind: str | None = None,
        surface: bool | None = None,
        turn: int | None = None,
        step: int | None = None,
        lane: int | None = None,
        slot: int | None = None,
    ) -> int:
        seq = self._next_seq.get(session_id, 0)
        self._next_seq[session_id] = seq + 1

        if kind is None:
            inner = body.get("surface") or body.get("journal")
            kind = inner.get("type") if "type" in inner else inner.get("status", "unknown")
        if surface is None:
            surface = "surface" in body

        self.conn.execute(
            "INSERT INTO events (session, seq, at, kind, surface, turn, step, lane, slot, body) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                session_id,
                seq,
                at,
                kind,
                1 if surface else 0,
                turn,
                step,
                lane,
                slot,
                json.dumps(body),
            ),
        )
        return seq

    def commit_and_close(self) -> None:
        self.conn.commit()
        self.conn.close()


def preamble_body(system_prompt: str, tool_names: list[str]) -> dict:
    tools = [
        {"name": name, "description": f"{name} does things", "input_schema": {}}
        for name in tool_names
    ]
    return {"surface": {"type": "preamble", "system_prompt": system_prompt, "tools": tools}}


def text_block(text: str) -> dict:
    return {"type": "text", "text": text}


def user_message_body(text: str, *, turn: int = 0, step: int = 0, slot: int = 0) -> dict:
    return {
        "surface": {
            "type": "user_message",
            "step": {"turn": turn, "step": step},
            "slot": slot,
            "origin": "synthetic",
            "content": [text_block(text)],
        }
    }


def tool_call_dispatched_body(
    call: str, name: str, *, turn: int = 0, step: int = 0, slot: int = 0
) -> dict:
    return {
        "journal": {
            "type": "tool_call_dispatched",
            "call": call,
            "step": {"turn": turn, "step": step},
            "slot": slot,
            "name": name,
            "args": {},
        }
    }


def tool_result_ok_body(call: str, text: str, *, turn: int = 0, step: int = 0, slot: int = 0) -> dict:
    return {
        "surface": {
            "type": "tool_result",
            "call": call,
            "step": {"turn": turn, "step": step},
            "slot": slot,
            "outcome": {"status": "ok", "content": [text_block(text)]},
        }
    }


def tool_result_failed_body(
    call: str, message: str, *, turn: int = 0, step: int = 0, slot: int = 0
) -> dict:
    return {
        "surface": {
            "type": "tool_result",
            "call": call,
            "step": {"turn": turn, "step": step},
            "slot": slot,
            "outcome": {"status": "failed", "class": "invalid_args", "message": message},
        }
    }


def step_started_body(turn: int, step: int) -> dict:
    return {"journal": {"type": "step_started", "step": {"turn": turn, "step": step}}}


def turn_ended_body(turn: int, reason: str) -> dict:
    return {"journal": {"type": "turn_ended", "turn": turn, "reason": reason}}


def metric_tokens_body(input_tokens: int) -> dict:
    return {
        "journal": {
            "type": "metric",
            "sample": {
                "type": "tokens",
                "model": "test-model",
                "input": input_tokens,
                "output": 1,
                "cache_read": 0,
                "cache_write": 0,
            },
        }
    }


def child_spawned_body(child: str, call: str) -> dict:
    return {"journal": {"type": "child_spawned", "child": child, "call": call}}


def shadow_replace_body() -> dict:
    return {
        "surface": {
            "type": "shadow",
            "op": {"replace": {"range": {"from": {"turn": 0, "step": 0}, "to_inclusive": {"turn": 0, "step": 1}}}},
            "replacement": {"type": "summary", "text": "summarized"},
            "cause": {"type": "summarizing", "input_tokens": 10, "output_tokens": 2},
        }
    }


class RichFixtureTests(unittest.TestCase):
    """One session exercising every quantity todo-plan.md Task 10 names, plus a child session
    that must be excluded but counted."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.tmpdir = tempfile.TemporaryDirectory()
        db_path = Path(cls.tmpdir.name) / "hephaestus.db"
        fx = Fixture(db_path)

        # --- Parent session "s1": the rich one. ---------------------------------------------
        fx.add_session("s1")

        system_prompt = "You are an agent.\n\n" + te.TODO_PROMPT_SNIPPET + "\n\nOther tools...\n"
        fx.add_event("s1", preamble_body(system_prompt, ["todo", "read"]))

        fx.add_event("s1", step_started_body(0, 0), turn=0, step=0)

        # todo call c1: succeeds.
        fx.add_event("s1", tool_call_dispatched_body("c1", "todo", step=0), turn=0, step=0)
        fx.add_event("s1", tool_result_ok_body("c1", "todo list — 1 item"), turn=0, step=0)

        # todo call c2: fails, then c3 (later in the SAME turn) corrects it.
        fx.add_event("s1", tool_call_dispatched_body("c2", "todo", step=1), turn=0, step=1)
        fx.add_event(
            "s1", tool_result_failed_body("c2", "invalid status 'done'"), turn=0, step=1
        )
        fx.add_event("s1", tool_call_dispatched_body("c3", "todo", step=1), turn=0, step=1)
        fx.add_event("s1", tool_result_ok_body("c3", "todo list — corrected"), turn=0, step=1)

        # A non-todo tool call: must not pollute the todo-specific counters.
        fx.add_event("s1", tool_call_dispatched_body("r1", "read", step=1), turn=0, step=1)
        fx.add_event("s1", tool_result_ok_body("r1", "file contents"), turn=0, step=1)

        fx.add_event("s1", step_started_body(0, 1), turn=0, step=1)
        fx.add_event("s1", step_started_body(0, 2), turn=0, step=2)

        # A re-injection after compaction.
        fx.add_event(
            "s1",
            user_message_body(
                te.TODO_REINJECTION_HEADER + "\ntodo list — 1 item, 0 completed", step=2
            ),
            turn=0,
            step=2,
        )
        fx.add_event("s1", shadow_replace_body(), turn=0, step=0)

        fx.add_event("s1", metric_tokens_body(100))
        fx.add_event("s1", metric_tokens_body(50))

        fx.add_event("s1", turn_ended_body(0, "completed"))

        # A child session, spawned mid-session.
        fx.add_event("s1", child_spawned_body("s1-child", "spawn-call"))

        # --- Child session "s1-child": would look like ordinary data if not excluded. --------
        fx.add_session("s1-child")
        fx.add_event(
            "s1-child", preamble_body("You are a subagent.", ["read"])
        )  # todo excluded from a child's own catalog (todo.md §10.1) — no todo tool here either.
        fx.add_event("s1-child", step_started_body(0, 0), turn=0, step=0)
        fx.add_event("s1-child", turn_ended_body(0, "completed"))

        # --- A second, unrelated, todo-free session "s2". -------------------------------------
        fx.add_session("s2")
        fx.add_event("s2", preamble_body("You are an agent.", ["read"]))
        fx.add_event("s2", step_started_body(0, 0), turn=0, step=0)
        fx.add_event("s2", turn_ended_body(0, "completed"))

        fx.commit_and_close()
        cls.db_path = db_path

    @classmethod
    def tearDownClass(cls) -> None:
        cls.tmpdir.cleanup()

    def _run(self):
        return te.run([self.db_path], "with-todo", None, None)

    def test_excludes_child_session_and_counts_it(self) -> None:
        report = self._run()
        self.assertEqual(report["excluded_children"]["count"], 1)
        self.assertEqual(report["excluded_children"]["session_ids"], ["s1-child"])
        session_ids = {r["session_id"] for r in report["sessions"]}
        self.assertNotIn("s1-child", session_ids)
        self.assertIn("s1", session_ids)
        self.assertIn("s2", session_ids)

    def test_permanent_tax_finds_schema_and_snippet(self) -> None:
        report = self._run()
        s1 = next(r for r in report["sessions"] if r["session_id"] == "s1")
        self.assertTrue(s1["permanent_tax"]["tool_schema_found"])
        self.assertTrue(s1["permanent_tax"]["prompt_snippet_found"])
        self.assertEqual(s1["permanent_tax"]["unit"], "bytes")
        self.assertGreater(s1["permanent_tax"]["bytes"], len(te.TODO_PROMPT_SNIPPET))

        # s2 has no todo tool in its Preamble at all.
        s2 = next(r for r in report["sessions"] if r["session_id"] == "s2")
        self.assertFalse(s2["permanent_tax"]["tool_schema_found"])
        self.assertFalse(s2["permanent_tax"]["prompt_snippet_found"])
        self.assertEqual(s2["permanent_tax"]["bytes"], 0)

    def test_variable_tax_sums_todo_results_and_reinjections_only(self) -> None:
        report = self._run()
        s1 = next(r for r in report["sessions"] if r["session_id"] == "s1")
        expected_result_text = (
            "todo list — 1 item" + "invalid status 'done'" + "todo list — corrected"
        )
        self.assertEqual(
            s1["variable_tax"]["todo_result_bytes"],
            len(expected_result_text.encode("utf-8")),
        )
        self.assertEqual(s1["variable_tax"]["reinjection_count"], 1)
        self.assertGreater(s1["variable_tax"]["reinjection_bytes"], 0)
        # The `read` tool's result text must not leak into the todo variable tax.
        self.assertNotIn("file contents", expected_result_text)

    def test_completion_and_efficiency_fields(self) -> None:
        report = self._run()
        s1 = next(r for r in report["sessions"] if r["session_id"] == "s1")
        self.assertEqual(s1["turn_ended_reasons"], {"completed": 1})
        self.assertEqual(s1["step_started_count"], 3)
        self.assertEqual(s1["input_tokens_total"], 150)

    def test_compaction_subset_restricted_to_shadow_replace(self) -> None:
        report = self._run()
        subset = report["compaction_subset"]
        self.assertEqual(subset["session_count"], 1)
        self.assertEqual(subset["sessions"][0]["session_id"], "s1")

    def test_q5_failed_and_corrected_same_turn(self) -> None:
        report = self._run()
        s1 = next(r for r in report["sessions"] if r["session_id"] == "s1")
        self.assertEqual(s1["todo_call_count"], 3)
        self.assertEqual(s1["todo_failed_count"], 1)
        self.assertEqual(s1["todo_failed_then_corrected_same_turn"], 1)

        q5 = report["q5_rejection_as_teaching_channel"]
        self.assertEqual(q5["todo_failed_count"], 1)
        self.assertEqual(q5["todo_failed_then_corrected_same_turn_count"], 1)

    def test_no_measurement_taken_statement_present(self) -> None:
        report = self._run()
        self.assertIn("N >= 20 paired", report["no_measurement_taken"])
        self.assertIn("ordinary use", report["no_measurement_taken"])
        self.assertIn("model named", report["no_measurement_taken"])


class NoTodoCallsTests(unittest.TestCase):
    """A database with no todo calls at all must produce zeroes, never an error — todo-plan.md
    Task 10's own "Tests first" clause names this scenario explicitly."""

    def test_zero_counts_not_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "hephaestus.db"
            fx = Fixture(db_path)
            fx.add_session("only")
            fx.add_event("only", preamble_body("You are an agent.", ["read", "write"]))
            fx.add_event("only", step_started_body(0, 0), turn=0, step=0)
            fx.add_event("only", turn_ended_body(0, "completed"))
            fx.commit_and_close()

            report = te.run([db_path], "control", None, None)

            self.assertEqual(report["excluded_children"]["count"], 0)
            only = report["sessions"][0]
            self.assertEqual(only["permanent_tax"]["bytes"], 0)
            self.assertEqual(only["variable_tax"]["bytes"], 0)
            self.assertEqual(only["todo_call_count"], 0)
            self.assertEqual(only["todo_failed_count"], 0)
            self.assertEqual(only["todo_failed_then_corrected_same_turn"], 0)
            self.assertEqual(
                report["q5_rejection_as_teaching_channel"]["todo_failed_count"], 0
            )

    def test_empty_database_no_sessions_at_all(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "hephaestus.db"
            fx = Fixture(db_path)
            fx.commit_and_close()

            report = te.run([db_path], "control", None, None)
            self.assertEqual(report["sessions"], [])
            self.assertEqual(report["aggregate"]["session_count"], 0)
            self.assertIsNone(report["aggregate"]["completion_rate"])


class TokenizerDegradationTests(unittest.TestCase):
    """A missing tokenizer must degrade to bytes with an explicit label — never a silent
    estimate."""

    def setUp(self) -> None:
        self.tmpdir = tempfile.TemporaryDirectory()
        self.db_path = Path(self.tmpdir.name) / "hephaestus.db"
        fx = Fixture(self.db_path)
        fx.add_session("s1")
        system_prompt = "Agent.\n" + te.TODO_PROMPT_SNIPPET
        fx.add_event("s1", preamble_body(system_prompt, ["todo"]))
        fx.add_event("s1", turn_ended_body(0, "completed"))
        fx.commit_and_close()

    def tearDown(self) -> None:
        self.tmpdir.cleanup()

    def test_default_run_reports_bytes_with_explicit_label(self) -> None:
        report = te.run([self.db_path], "with-todo", None, None)
        self.assertFalse(report["tokenizer"]["reachable"])
        self.assertEqual(report["tokenizer"]["unit"], "bytes (no tokenizer reachable)")
        self.assertFalse(report["tokenizer"]["any_recorded_token_counts_used"])
        s1 = report["sessions"][0]
        self.assertEqual(s1["permanent_tax"]["unit"], "bytes")
        self.assertNotIn("tokens", s1["permanent_tax"])

    def test_tokens_json_upgrades_only_the_recorded_session(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tokens_path = Path(tmp) / "tokens.json"
            tokens_path.write_text(json.dumps({"s1": {"permanent_tax": 42}}), encoding="utf-8")

            report = te.run([self.db_path], "with-todo", None, tokens_path)
            s1 = report["sessions"][0]
            self.assertEqual(s1["permanent_tax"]["unit"], "tokens")
            self.assertEqual(s1["permanent_tax"]["tokens"], 42)
            self.assertEqual(s1["permanent_tax"]["value"], 42)
            # variable tax was not recorded for s1, so it stays in bytes.
            self.assertEqual(s1["variable_tax"]["unit"], "bytes")
            self.assertTrue(report["tokenizer"]["any_recorded_token_counts_used"])


class OutcomesCsvTests(unittest.TestCase):
    def test_outcomes_drive_completion_rate_and_medians(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "hephaestus.db"
            fx = Fixture(db_path)
            for sid, steps, tokens, passed in [
                ("pass1", 3, 100, True),
                ("pass2", 5, 200, True),
                ("fail1", 9, 900, False),
            ]:
                fx.add_session(sid)
                fx.add_event(sid, preamble_body("Agent.", ["read"]))
                for i in range(steps):
                    fx.add_event(sid, step_started_body(0, i), turn=0, step=i)
                fx.add_event(sid, metric_tokens_body(tokens))
                fx.add_event(
                    sid, turn_ended_body(0, "completed" if passed else "max_steps")
                )
            fx.commit_and_close()

            outcomes_path = Path(tmp) / "outcomes.csv"
            outcomes_path.write_text(
                "session_id,passed\npass1,true\npass2,true\nfail1,false\n", encoding="utf-8"
            )

            report = te.run([db_path], "control", outcomes_path, None)
            agg = report["aggregate"]
            self.assertEqual(agg["sessions_with_outcome"], 3)
            self.assertAlmostEqual(agg["completion_rate"], 2 / 3)
            self.assertEqual(agg["median_steps_per_completed_task"], 4)  # median(3, 5)
            self.assertEqual(agg["median_input_tokens_per_completed_task"], 150)


class CliSmokeTests(unittest.TestCase):
    """`main()` end to end: valid JSON on stdout, non-zero exit only on real errors."""

    def test_main_prints_valid_json(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "hephaestus.db"
            fx = Fixture(db_path)
            fx.add_session("s1")
            fx.add_event("s1", preamble_body("Agent.", ["read"]))
            fx.add_event("s1", turn_ended_body(0, "completed"))
            fx.commit_and_close()

            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = te.main([str(db_path), "--arm", "control"])
            self.assertEqual(rc, 0)
            parsed = json.loads(buf.getvalue())
            self.assertEqual(parsed["arm"], "control")

    def test_main_rejects_missing_database(self) -> None:
        with self.assertRaises(SystemExit) as cm:
            te.main(["/nonexistent/hephaestus.db", "--arm", "control"])
        self.assertNotEqual(cm.exception.code, 0)


if __name__ == "__main__":
    unittest.main()
