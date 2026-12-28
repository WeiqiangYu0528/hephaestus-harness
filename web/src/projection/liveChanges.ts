import type { Event } from "../wire/generated/Event";
import type { FileChange } from "../wire/generated/FileChange";
import type { Seq } from "../wire/generated/Seq";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { TurnId } from "../wire/generated/TurnId";
import type { TurnProgress } from "../wire/generated/TurnProgress";
import { isRecord } from "./tools";

type Comparison = Extract<TurnProgress, { kind: "files" }>;

export type EditExcerpt = { path: string; text: string };
/** A bounded fallback when there is no Git snapshot. It describes only a successful
 * tool call and must never be presented as the net result on disk. */
function editExcerpt(path: string, args: Record<string, unknown>): EditExcerpt {
  const before = typeof args.old_string === "string" ? args.old_string : "";
  const after = typeof args.new_string === "string" ? args.new_string : typeof args.content === "string" ? args.content : "";
  let first = 0;
  while (first < before.length && first < after.length && before[first] === after[first]) first++;
  const start = Math.max(before.lastIndexOf("\n", first - 1) + 1, first - 120);
  const lines = (text: string, sign: string) => text.slice(start, start + 1600).split("\n").slice(0, 12).map((l) => sign + l);
  return {path, text: [...(before ? lines(before, "- ") : []), ...lines(after, "+ ")].join("\n")};
}

export interface LivePreview {
  readonly files: readonly FileChange[];
  readonly omitted: number;
  /** Successful tool writes since the last comparison, including in non-Git folders. */
  readonly writes: readonly string[];
}

/** Fold confirmed writes immediately. A later worktree comparison can supersede
 * them (including a revert), but only through its own event watermark. */
export class LiveChanges {
  private turn: TurnId | null = null;
  private started: Seq | null = null;
  private latest: Seq | null = null;
  private pending = new Map<ToolCallId, EditExcerpt>();
  private edits = new Map<string, EditExcerpt>();
  private writes = new Map<string, Seq>();
  private comparison: Comparison | null = null;

  apply({ body, seq }: Event): void {
    this.latest = seq;
    if ("journal" in body) {
      const j = body.journal;
      if (j.type === "turn_started" || (j.type === "workspace_snapshotted" && j.turn === this.turn)) {
        this.turn = j.type === "turn_started" ? j.turn : null;
        this.started = j.type === "turn_started" ? seq : null;
        this.comparison = null;
        this.pending.clear();
        this.writes.clear();
        this.edits.clear();
      } else if (j.type === "turn_ended" && j.turn === this.turn) {
        // Hold the last observed state until the durable snapshot arrives.
        this.started = null;
        this.pending.clear();
      } else if (j.type === "tool_call_dispatched" && this.started !== null && j.step.turn === this.turn
        && (j.name === "write" || j.name === "edit") && isRecord(j.args) && typeof j.args.path === "string") {
        this.pending.set(j.call, editExcerpt(j.args.path, j.args));
      }
      return;
    }
    const result = body.surface;
    if (result.type !== "tool_result" || result.step.turn !== this.turn) return;
    const edit = this.pending.get(result.call);
    this.pending.delete(result.call);
    if (edit && result.outcome.status === "ok") {
      this.edits.set(edit.path, edit);
      this.writes.set(edit.path, seq);
    }
  }

  observe(turn: TurnId, comparison: Comparison): boolean {
    if (this.turn !== turn || this.started === null || this.latest === null ||
      comparison.through < (this.comparison?.through ?? this.started) || comparison.through > this.latest) return false;
    this.comparison = comparison;
    for (const [path, seq] of this.writes) {
      if (seq <= comparison.through) this.writes.delete(path);
    }
    return true;
  }

  excerpts(): readonly EditExcerpt[] { return [...this.edits.values()]; }

  currentTurn(): TurnId | null {
    return this.started === null ? null : this.turn;
  }

  current(): LivePreview | null {
    if (this.comparison === null && this.writes.size === 0) return null;
    const files = this.comparison?.files ?? [];
    const writes = [...this.writes.keys()].filter((path) => !files.some((file) => file.path === path));
    return { files, writes, omitted: this.comparison?.omitted ?? 0 };
  }
}
