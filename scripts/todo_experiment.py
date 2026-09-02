#!/usr/bin/env python3
"""The `todo` tool's measurement instrument (docs/plans/todo-plan.md Task 10).

docs/design/todo.md §0.1 names four numbers, all derivable from events the log **already
carries** — no new metric vocabulary. This script is the READER, not the result (Constraint
21): it walks one or more real `hephaestus.db` files (the exact SQLite shape
`crates/server/src/schema.rs::DDL` creates) and emits those four numbers, plus the §11 Q5
counter, as JSON. **It has never been run against ordinary use** — see `no_measurement_taken`
in its own output, and the "Done" section of todo-plan.md Task 10.

Schema this script reads (copied verbatim from `crates/server/src/schema.rs`, `DB_SCHEMA_VERSION
== 2`, so this script must be re-checked against that constant if it changes):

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

`body` is `serde_json::to_string(&EventBody)` (`crates/events/src/storage.rs::Event::to_row`) —
externally tagged, so every row's body is either `{"surface": {...}}` or `{"journal": {...}}`.
`SurfaceEvent`/`JournalEvent` are internally tagged with a `"type"` field
(`#[serde(tag = "type", rename_all = "snake_case")]`), e.g.
`{"surface": {"type": "preamble", "system_prompt": "...", "tools": [...]}}` or
`{"journal": {"type": "turn_ended", "turn": 0, "reason": "completed"}}`. `ToolOutcome` is
internally tagged on `"status"` instead of `"type"` (`crates/events/src/surface.rs`).
Newtype-struct ids (`SessionId`, `TurnId`, `Seq`, `ToolCallId`, ...) serialize transparently as
their inner scalar (`crates/events/src/ids.rs`'s own round-trip test); `StepId` is the one
composite id and serializes as `{"turn": <int>, "step": <int>}`.

This script reads `body` with `json.loads` and never touches `kind`/`surface`/`turn`/`step`/
`lane`/`slot` beyond `kind` (used only to skip a `json.loads` on rows we don't care about) —
everything else it needs is inside `body` itself, exactly like `events::project()` reads only
the body.
"""

from __future__ import annotations

import argparse
import csv
import json
import sqlite3
import statistics
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Iterable

# ---------------------------------------------------------------------------------------------
# Literal constants copied verbatim from the Rust source. Each is cited so a future reader can
# re-diff this file against the crate it was copied from rather than trusting a comment.

#: `crates/tools/src/tools/todo.rs::Tool::name` for `Todo`.
TODO_TOOL_NAME = "todo"

#: `crates/tools/src/tools/todo.rs::Tool::prompt_snippet` for `Todo`, copied verbatim. This is
#: baked into the session's ONE frozen `system_prompt` string
#: (`crates/tools/src/catalog.rs::system_prompt_section`) — the `Preamble` event does not carry
#: it as a separate field, so the only way to isolate "the todo entry's prompt snippet" from the
#: rest of the prompt is to search for this literal substring. If a future build changes the
#: snippet's wording, this constant must be updated to match, or the permanent-tax snippet
#: component silently reads as "not found" (this script says so rather than guessing — see
#: `PermanentTax.snippet_found`).
TODO_PROMPT_SNIPPET = (
    "todo: Write the whole todo list, replacing any previous one — this is not a merge, so "
    "every call must include every item still relevant, in the order they should be read. "
    "Each item has content and a status: pending, in_progress, completed, or cancelled. By "
    "convention, keep at most one item in_progress at a time — this is a convention this "
    "tool does not enforce, not a rule it checks. Call with an empty todos array to clear "
    "the plan once everything is done."
)

#: `crates/events/src/todo.rs::TODO_REINJECTION_HEADER`, copied verbatim. §5.3.
TODO_REINJECTION_HEADER = "[hephaestus] current todo list, restated after compaction:"

ARMS = ("with-todo", "control")


# ---------------------------------------------------------------------------------------------
# Byte/token measurement. No tokenizer ships in this repo (todo-plan.md Task 10's own text), so
# every count defaults to UTF-8 bytes with an explicit unit label rather than an estimate.


@dataclass
class Measurement:
    """One quantity, reported in whichever unit is honestly available."""

    bytes: int
    tokens: int | None = None

    @property
    def unit(self) -> str:
        return "tokens" if self.tokens is not None else "bytes"

    @property
    def value(self) -> int:
        return self.tokens if self.tokens is not None else self.bytes

    def to_json(self) -> dict[str, Any]:
        out: dict[str, Any] = {"unit": self.unit, "value": self.value, "bytes": self.bytes}
        if self.tokens is not None:
            out["tokens"] = self.tokens
        return out


def measure(text: str, recorded_tokens: int | None) -> Measurement:
    """Bytes always; tokens only if a maintainer recorded them by hand (`--tokens-json`).

    Never estimates — a byte count under an honest "bytes" label, or a recorded token count
    under a "tokens" label. Nothing in between.
    """
    return Measurement(bytes=len(text.encode("utf-8")), tokens=recorded_tokens)


def add_measurement(a: Measurement, b: Measurement) -> Measurement:
    """Sums two measurements. Tokens sum only if BOTH sides have a recorded count — otherwise
    the combined figure would silently mix a real count with a guess of zero, which is exactly
    the kind of estimate this script refuses to produce."""
    tokens = None
    if a.tokens is not None and b.tokens is not None:
        tokens = a.tokens + b.tokens
    return Measurement(bytes=a.bytes + b.bytes, tokens=tokens)


ZERO_MEASUREMENT = Measurement(bytes=0, tokens=None)


# ---------------------------------------------------------------------------------------------
# Reading the database.


@dataclass
class Row:
    session: str
    seq: int
    at: int
    kind: str
    body: dict[str, Any]


def read_events(db_path: Path) -> list[Row]:
    """Reads every event row from one `hephaestus.db`, ordered exactly as `EventLog` would
    replay them: `(session, seq)`, the table's own `PRIMARY KEY` order — see the DDL quoted in
    this module's docstring."""
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        conn.row_factory = sqlite3.Row
        cur = conn.execute(
            "SELECT session, seq, at, kind, body FROM events ORDER BY session, seq"
        )
        rows: list[Row] = []
        for r in cur:
            rows.append(
                Row(
                    session=r["session"],
                    seq=r["seq"],
                    at=r["at"],
                    kind=r["kind"],
                    body=json.loads(r["body"]),
                )
            )
        return rows
    finally:
        conn.close()


def surface_of(row: Row) -> dict[str, Any] | None:
    return row.body.get("surface")


def journal_of(row: Row) -> dict[str, Any] | None:
    return row.body.get("journal")


# ---------------------------------------------------------------------------------------------
# Per-session extraction.


@dataclass
class TodoCall:
    call_id: str
    turn: int
    seq_dispatched: int
    outcome: str | None = None  # "ok" | "failed" | "synthetic" | None (no result seen)
    result_text_bytes: int = 0
    result_text: str = ""
    seq_result: int | None = None


@dataclass
class SessionData:
    session_id: str
    is_child: bool = False
    child_ids: list[str] = field(default_factory=list)

    # §0.1 number 1 — the permanent tax.
    permanent_schema_text: str = ""  # serialized `name`+`description`+`input_schema` for `todo`
    permanent_snippet_found: bool = False
    permanent_tool_found: bool = False

    # §0.1 number 2 — the variable tax.
    todo_result_text: str = ""  # concatenation of every `todo` ToolResult's model-visible text
    reinjection_text: str = ""  # concatenation of every re-injection UserMessage's text

    # §0.1 number 3 — completion and efficiency.
    turn_ended_reasons: Counter = field(default_factory=Counter)
    step_started_count: int = 0
    input_tokens_total: int = 0

    # §0.1 number 4 — the compaction subset.
    has_shadow_replace: bool = False

    # §11 Q5 — rejection as a teaching channel.
    todo_calls: list[TodoCall] = field(default_factory=list)


def extract_sessions(rows: Iterable[Row]) -> dict[str, SessionData]:
    """One pass per database: builds one `SessionData` per session id, plus the parent ->
    child links needed to exclude children (todo.md §10.1) later, across possibly multiple
    database files."""
    sessions: dict[str, SessionData] = {}

    # call_id -> (session, tool name), built as ToolCallDispatched rows are seen, consumed when
    # the matching ToolResult arrives. A call id is unique within its session (todo.md never
    # claims global uniqueness), so this is keyed by (session, call_id).
    dispatched_names: dict[tuple[str, str], str] = {}
    # (session, call_id) -> turn, for todo calls specifically.
    dispatched_turn: dict[tuple[str, str], int] = {}

    def sess(session_id: str) -> SessionData:
        return sessions.setdefault(session_id, SessionData(session_id=session_id))

    for row in rows:
        s = sess(row.session)

        surf = surface_of(row)
        if surf is not None:
            stype = surf.get("type")

            if stype == "preamble":
                for tool in surf.get("tools", []):
                    if tool.get("name") == TODO_TOOL_NAME:
                        s.permanent_tool_found = True
                        s.permanent_schema_text = json.dumps(tool, sort_keys=True)
                system_prompt = surf.get("system_prompt", "")
                if TODO_PROMPT_SNIPPET in system_prompt:
                    s.permanent_snippet_found = True

            elif stype == "user_message":
                text = _content_text(surf.get("content", []))
                if TODO_REINJECTION_HEADER in text:
                    s.reinjection_text += text

            elif stype == "tool_result":
                call_id = surf.get("call")
                key = (row.session, call_id)
                name = dispatched_names.get(key)
                outcome = surf.get("outcome", {})
                status = outcome.get("status")
                if status == "ok":
                    text = _content_text(outcome.get("content", []))
                elif status in ("failed", "synthetic"):
                    text = outcome.get("message", "")
                else:
                    text = ""

                if name == TODO_TOOL_NAME:
                    s.todo_result_text += text
                    for tc in s.todo_calls:
                        if tc.call_id == call_id and tc.seq_result is None:
                            tc.outcome = status
                            tc.result_text = text
                            tc.result_text_bytes = len(text.encode("utf-8"))
                            tc.seq_result = row.seq
                            break

            # AssistantMessage, Shadow: nothing to extract here beyond the journal-driven
            # ShadowOp check below (Shadow IS a surface event, handled there).
            elif stype == "shadow":
                op = surf.get("op", {})
                if "replace" in op:
                    s.has_shadow_replace = True

        jrn = journal_of(row)
        if jrn is not None:
            jtype = jrn.get("type")

            if jtype == "turn_ended":
                s.turn_ended_reasons[jrn.get("reason", "unknown")] += 1

            elif jtype == "step_started":
                s.step_started_count += 1

            elif jtype == "metric":
                sample = jrn.get("sample", {})
                if sample.get("type") == "tokens":
                    s.input_tokens_total += int(sample.get("input", 0))

            elif jtype == "child_spawned":
                child = jrn.get("child")
                if child is not None:
                    s.child_ids.append(child)

            elif jtype == "tool_call_dispatched":
                call_id = jrn.get("call")
                name = jrn.get("name")
                dispatched_names[(row.session, call_id)] = name
                if name == TODO_TOOL_NAME:
                    step = jrn.get("step", {})
                    turn = int(step.get("turn", -1))
                    dispatched_turn[(row.session, call_id)] = turn
                    s.todo_calls.append(
                        TodoCall(call_id=call_id, turn=turn, seq_dispatched=row.seq)
                    )

    # Mark children after the full pass (a child can be spawned before or interleaved with its
    # own log rows across multiple db files loaded in one run).
    for s in sessions.values():
        for child_id in s.child_ids:
            if child_id in sessions:
                sessions[child_id].is_child = True

    return sessions


def _content_text(content_blocks: list[dict[str, Any]]) -> str:
    """Concatenates every `ContentBlock::Text` block's text. Non-text blocks (Thinking, Image,
    ToolUse, ...) contribute nothing here — this script measures what a todo-related surface
    node puts in front of the model as readable plan text, not the whole content array."""
    parts = []
    for block in content_blocks:
        if block.get("type") == "text":
            parts.append(block.get("text", ""))
    return "".join(parts)


# ---------------------------------------------------------------------------------------------
# Per-session report.


def permanent_tax_text(s: SessionData) -> str:
    """The text this session's ONE `Preamble` spends on `todo`: its `ToolSchemaSnapshot` entry
    (serialized) plus its `prompt_snippet`, concatenated. `todo.md §0.1` treats these as one
    number ("The tool's `ToolSchemaSnapshot` plus its `prompt_snippet`")."""
    parts = []
    if s.permanent_tool_found:
        parts.append(s.permanent_schema_text)
    if s.permanent_snippet_found:
        parts.append(TODO_PROMPT_SNIPPET)
    return "".join(parts)


def session_report(
    s: SessionData,
    recorded_tokens: dict[str, Any] | None,
    recorded_outcome: dict[str, Any] | None,
) -> dict[str, Any]:
    rec = recorded_tokens or {}
    outcome = recorded_outcome or {}
    permanent_tokens = rec.get("permanent_tax")
    variable_tokens = rec.get("variable_tax")

    permanent = measure(permanent_tax_text(s), permanent_tokens)
    variable_text = s.todo_result_text + s.reinjection_text
    variable = measure(variable_text, variable_tokens)

    todo_failed = [c for c in s.todo_calls if c.outcome == "failed"]
    corrected = 0
    for c in todo_failed:
        later_same_turn = [
            o
            for o in s.todo_calls
            if o.turn == c.turn and o.seq_dispatched > c.seq_dispatched
        ]
        if later_same_turn:
            corrected += 1

    return {
        "session_id": s.session_id,
        "is_child": s.is_child,
        "permanent_tax": {
            **permanent.to_json(),
            "tool_schema_found": s.permanent_tool_found,
            "prompt_snippet_found": s.permanent_snippet_found,
        },
        "variable_tax": {
            **variable.to_json(),
            "todo_result_bytes": len(s.todo_result_text.encode("utf-8")),
            "reinjection_bytes": len(s.reinjection_text.encode("utf-8")),
            "reinjection_count": s.reinjection_text.count(TODO_REINJECTION_HEADER),
        },
        "turn_ended_reasons": dict(s.turn_ended_reasons),
        "step_started_count": s.step_started_count,
        "input_tokens_total": s.input_tokens_total,
        "has_shadow_replace": s.has_shadow_replace,
        "todo_call_count": len(s.todo_calls),
        "todo_failed_count": len(todo_failed),
        "todo_failed_then_corrected_same_turn": corrected,
        "outcome_passed": outcome.get("passed"),
    }


# ---------------------------------------------------------------------------------------------
# Aggregation.


def _median_or_none(values: list[float]) -> float | None:
    return statistics.median(values) if values else None


def aggregate(reports: list[dict[str, Any]]) -> dict[str, Any]:
    n = len(reports)
    with_outcome = [r for r in reports if r["outcome_passed"] is not None]
    passed = [r for r in with_outcome if r["outcome_passed"]]

    completion_rate = (len(passed) / len(with_outcome)) if with_outcome else None
    median_steps_completed = _median_or_none(
        [r["step_started_count"] for r in passed]
    )
    median_input_tokens_completed = _median_or_none(
        [r["input_tokens_total"] for r in passed]
    )

    permanent_total_bytes = sum(r["permanent_tax"]["bytes"] for r in reports)
    variable_total_bytes = sum(r["variable_tax"]["bytes"] for r in reports)

    todo_failed_total = sum(r["todo_failed_count"] for r in reports)
    todo_corrected_total = sum(r["todo_failed_then_corrected_same_turn"] for r in reports)

    return {
        "session_count": n,
        "sessions_with_outcome": len(with_outcome),
        "completion_rate": completion_rate,
        "median_steps_per_completed_task": median_steps_completed,
        "median_input_tokens_per_completed_task": median_input_tokens_completed,
        "permanent_tax_total_bytes": permanent_total_bytes,
        "variable_tax_total_bytes": variable_total_bytes,
        "todo_failed_count": todo_failed_total,
        "todo_failed_then_corrected_same_turn_count": todo_corrected_total,
    }


# ---------------------------------------------------------------------------------------------
# CLI.


def load_outcomes(path: Path | None) -> dict[str, dict[str, Any]]:
    """`--outcomes CSV` of `session_id,passed`. The task's own acceptance check is not in the
    log (todo.md §2.4's exact discipline about self-report) — this is an input column, not
    something inferred from the transcript."""
    if path is None:
        return {}
    out: dict[str, dict[str, Any]] = {}
    with path.open(newline="", encoding="utf-8") as f:
        reader = csv.reader(f)
        for row in reader:
            if not row or row[0].strip().lower() == "session_id":
                continue  # skip blank lines and an optional header
            session_id, passed_raw = row[0].strip(), row[1].strip()
            passed = passed_raw.lower() in ("1", "true", "yes", "y", "t")
            out.setdefault(session_id, {})["passed"] = passed
    return out


def load_tokens_json(path: Path | None) -> dict[str, dict[str, Any]]:
    """`--tokens-json FILE`: pre-recorded token counts a maintainer measured by hand against
    the real tokenizer, keyed by session id: `{"<session_id>": {"permanent_tax": N,
    "variable_tax": M}}`. Either key may be omitted per session. Nothing here is ever
    estimated — an absent entry means that session's number stays in bytes."""
    if path is None:
        return {}
    with path.open(encoding="utf-8") as f:
        data = json.load(f)
    if not isinstance(data, dict):
        raise ValueError("--tokens-json must be a JSON object keyed by session id")
    return data


def run(
    db_paths: list[Path],
    arm: str,
    outcomes_path: Path | None,
    tokens_json_path: Path | None,
) -> dict[str, Any]:
    outcomes = load_outcomes(outcomes_path)
    tokens_by_session = load_tokens_json(tokens_json_path)

    all_sessions: dict[str, SessionData] = {}
    for db_path in db_paths:
        rows = read_events(db_path)
        for session_id, data in extract_sessions(rows).items():
            if session_id in all_sessions:
                # A session split across two db files (e.g. a fork) is not this script's
                # concern to merge silently — report it plainly rather than picking one.
                raise ValueError(
                    f"session {session_id!r} appears in more than one database path; "
                    "pass each database once"
                )
            all_sessions[session_id] = data

    excluded_children = [s.session_id for s in all_sessions.values() if s.is_child]
    included = {
        sid: s for sid, s in all_sessions.items() if sid not in excluded_children
    }

    reports = [
        session_report(s, tokens_by_session.get(sid), outcomes.get(sid))
        for sid, s in sorted(included.items())
    ]
    compaction_reports = [r for r in reports if r["has_shadow_replace"]]

    tokenizer_reachable = False  # no tokenizer ships in this repo — todo-plan.md Task 10.
    any_recorded_tokens = any(
        "permanent_tax" in v or "variable_tax" in v for v in tokens_by_session.values()
    )

    return {
        "arm": arm,
        "databases": [str(p) for p in db_paths],
        "tokenizer": {
            "reachable": tokenizer_reachable,
            "unit": "bytes (no tokenizer reachable)",
            "note": (
                "No tokenizer ships in this repo. Every count below is UTF-8 bytes unless "
                "--tokens-json supplied a hand-recorded token count for that session, in "
                "which case that session's number is reported in tokens and labeled so."
            ),
            "tokens_json_supplied": tokens_json_path is not None,
            "any_recorded_token_counts_used": any_recorded_tokens,
        },
        "excluded_children": {
            "count": len(excluded_children),
            "session_ids": sorted(excluded_children),
        },
        "sessions": reports,
        "aggregate": aggregate(reports),
        "compaction_subset": {
            "session_count": len(compaction_reports),
            "sessions": compaction_reports,
            "aggregate": aggregate(compaction_reports),
        },
        "q5_rejection_as_teaching_channel": {
            "description": (
                "todo.md §11 Q5: todo calls whose outcome was Failed, and how many were "
                "followed by a corrected todo call later in the same turn."
            ),
            "todo_failed_count": sum(r["todo_failed_count"] for r in reports),
            "todo_failed_then_corrected_same_turn_count": sum(
                r["todo_failed_then_corrected_same_turn"] for r in reports
            ),
        },
        "no_measurement_taken": (
            "This run is an instrument invocation, not a measurement (todo-plan.md Task 10's "
            "own 'Done' clause). docs/design/todo.md §0.1 requires N >= 20 paired multi-step "
            "tasks — the same task list, the same model, the same seed prompt, run once with "
            "the todo tool in the catalog ('with-todo') and once without ('control') — under "
            "ordinary use, with the model named. A single script run, a synthetic fixture, or "
            "an unpaired sample does not satisfy that and must not be reported as a result."
        ),
    }


def format_pretty(report: dict[str, Any]) -> str:
    lines = []
    lines.append(f"arm: {report['arm']}")
    lines.append(f"databases: {', '.join(report['databases'])}")
    lines.append(
        f"tokenizer: {report['tokenizer']['unit']} "
        f"(tokens-json supplied: {report['tokenizer']['tokens_json_supplied']})"
    )
    ec = report["excluded_children"]
    lines.append(f"excluded child sessions: {ec['count']} {ec['session_ids']}")
    lines.append("")
    lines.append(
        f"{'session':<24} {'child':<6} {'perm.tax':>10} {'var.tax':>10} "
        f"{'steps':>6} {'in.tok':>8} {'compact':>8} {'passed':>7}"
    )
    for r in report["sessions"]:
        lines.append(
            f"{r['session_id']:<24} {'':<6} "
            f"{r['permanent_tax']['value']:>10} {r['variable_tax']['value']:>10} "
            f"{r['step_started_count']:>6} {r['input_tokens_total']:>8} "
            f"{str(r['has_shadow_replace']):>8} {str(r['outcome_passed']):>7}"
        )
    lines.append("")
    agg = report["aggregate"]
    lines.append("aggregate (excluding child sessions):")
    for k, v in agg.items():
        lines.append(f"  {k}: {v}")
    lines.append("")
    cagg = report["compaction_subset"]["aggregate"]
    lines.append(
        f"compaction subset ({report['compaction_subset']['session_count']} sessions):"
    )
    for k, v in cagg.items():
        lines.append(f"  {k}: {v}")
    lines.append("")
    q5 = report["q5_rejection_as_teaching_channel"]
    lines.append(
        f"Q5 — todo failures: {q5['todo_failed_count']}, "
        f"corrected same turn: {q5['todo_failed_then_corrected_same_turn_count']}"
    )
    lines.append("")
    lines.append(report["no_measurement_taken"])
    return "\n".join(lines)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Reads one or more real hephaestus.db files and reports the four numbers "
            "docs/design/todo.md §0.1 names, plus the §11 Q5 rejection/correction counter. "
            "This is the reader, not a result — see 'no_measurement_taken' in its output."
        )
    )
    parser.add_argument(
        "databases", nargs="+", type=Path, help="one or more hephaestus.db paths"
    )
    parser.add_argument(
        "--arm",
        required=True,
        choices=ARMS,
        help="which experiment arm these databases were recorded under",
    )
    parser.add_argument(
        "--outcomes",
        type=Path,
        default=None,
        help=(
            "CSV of session_id,passed (the task's own acceptance check; not inferred from "
            "the transcript, per todo.md §2.4)"
        ),
    )
    parser.add_argument(
        "--tokens-json",
        type=Path,
        default=None,
        help=(
            "optional JSON file of hand-recorded real-tokenizer counts, keyed by session id: "
            '{"<session_id>": {"permanent_tax": N, "variable_tax": M}}'
        ),
    )
    parser.add_argument(
        "--pretty", action="store_true", help="also print a human-readable table to stderr"
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    for db in args.databases:
        if not db.exists():
            parser.error(f"database not found: {db}")

    report = run(args.databases, args.arm, args.outcomes, args.tokens_json)

    if args.pretty:
        print(format_pretty(report), file=sys.stderr)

    print(json.dumps(report, indent=2, sort_keys=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
