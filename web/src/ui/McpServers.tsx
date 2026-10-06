// The Settings sheet's "MCP servers" group (the MCP-in-Settings spec, user ruling 2026-10-05): the
// servers the daemon is configured with, and the form that adds, edits and removes the ones in the
// USER-scope file, `~/.hephaestus/mcp.json`. Nothing about any particular server is built in -- a
// person adds their own here, and the model finds whatever is configured only through the
// `mcp_search`/`mcp_call` tools it already has. The daemon applies a saved change to NEW sessions;
// an open session keeps the tool list it started with, which is why the group says so.
//
// One row per server, as the daemon reports it: the name, a muted line (`command args…` or the URL),
// small chips naming the environment variables and headers it sets, a tag for a server that comes
// from the project's `.mcp.json` ("project") or a `--mcp-config` file, and "overridden" for one a
// higher scope is hiding. Only the user-scope file is this group's to write, so only a user row has
// Edit and Remove; Remove asks for a second click, the sidebar's delete-session pattern. Every
// string a row shows was written by someone else -- the project's file is whatever a repository
// contains -- so each goes through the same strict sanitizer the transcript uses (`sanitize`), and
// `problem`, the reason the daemon cannot run a server, is drawn as one danger line exactly as
// `ui/WebSearchKey.tsx` draws a failure.
//
// WRITE-ONLY BY CONSTRUCTION, as `ui/WebSearchKey.tsx` is, and for the same reasons. A response has
// no member an environment or header VALUE could ride in -- the list carries NAMES -- so nothing
// this file draws from the daemon can show one, and it has no way to ask for one back. The typed
// values live in exactly two places and only until Save: the inputs, and the one `useState` that
// controls them. Save hands the whole definition to `onSave` (one `mcp_servers` event, which the
// reducer turns into one request and keeps nowhere -- `runtime/mcpServers.ts`) and closes the form
// in the same breath, whatever the daemon later says; Cancel and Escape close it too. A saved key
// comes back as a row with an empty value and the placeholder "saved", and is sent as `null` --
// "keep what is stored" -- unless the person retypes it. Nothing is ever put in `localStorage`, a
// URL, a log or a console line, and no input is inside a `<form>`: a password field in a form is
// what makes a browser offer to save it in its own password manager, which would be a copy of the
// secret this client cannot see or erase.
//
// Look (the Settings sheet's own popover family, `ui/SettingsSheet.tsx`): 13px names, 12px muted
// lines, `bg-surface-field` inputs with the sidebar search field's focus ring (the key row's own),
// the accent "Save" pill, and the two-way Command | URL switch drawn like the theme control. It has
// to fit the sheet's 288px of content and the phone-width sheet, so every flex child can shrink and
// every server-authored string can break.
//
// Split in two, like `ui/WebSearchKey.tsx`: {@link McpServersView} is a pure function of its props
// (so a no-DOM test can render the list, the form and every state of both), {@link McpServers}
// owns the form's draft and the armed Remove. The pure decisions -- the row model, the draft and
// what it becomes on the wire, the checks that run before Save -- are exported for the same reason.
import type { KeyboardEvent, ReactElement } from "react";
import { useState } from "react";

import { sanitize } from "../runtime/store";
import type { McpServersState } from "../runtime/store";
import type { McpScope } from "../wire/generated/McpScope";
import type { McpServerInput } from "../wire/generated/McpServerInput";
import type { McpServerView } from "../wire/generated/McpServerView";
import { ICON_STROKE, IconClose, IconPlus } from "./icons";
import { focusOnMount } from "./Sidebar";

// ---------------------------------------------------------------------------------------
// The list: one row model per `McpServerView`.
// ---------------------------------------------------------------------------------------

/** What each scope is called on screen, as a total record (this codebase's closed-set convention):
 * a dropped or extra `McpScope` is a compile error here, not a silently blank tag. The user scope
 * is the file this group writes, so it gets no tag of its own ({@link rowOf}).
 *
 * PROVENANCE: NONE -- display copy, not a tuned value. The spellings are the spec's own: "project"
 * is the project's `.mcp.json`, "--mcp-config" the flag that names the third file
 * (docs/design/mcp.md §4.2). */
export const SCOPE_NAME: { readonly [K in McpScope]: string } = {
  user: "user",
  project: "project",
  flag: "--mcp-config",
};

/** One chip: the NAME of an environment variable or a header a server sets. */
export interface McpChip {
  readonly name: string;
  readonly kind: "env" | "header";
}

/** One list row, derived from what the daemon reported. Every string that came from the daemon is
 * already sanitized here, so the view cannot forget to. */
export interface McpRowModel {
  /** Unique within a list: a name appears once per scope. */
  readonly key: string;
  readonly name: string;
  readonly scope: McpScope;
  /** `command args…`, the URL, or both when an entry (wrongly) has both; empty when it has neither. */
  readonly line: string;
  /** Environment variable names first, then header names, each in the order the daemon gave them. */
  readonly chips: readonly McpChip[];
  /** "project" or "--mcp-config"; `null` for a user row. */
  readonly scopeTag: string | null;
  readonly overridden: boolean;
  /** Which scope's entry replaces this one, in words, for the tag's tooltip; `null` when none does. */
  readonly overriddenBy: string | null;
  /** Why the entry cannot run, sanitized; `null` when it can. */
  readonly problem: string | null;
  /** Whether Edit and Remove are offered: only the user-scope file is this group's to write. */
  readonly editable: boolean;
}

function clean(text: string): string {
  return sanitize(text, "strict").text;
}

/** The muted line under a server's name: its command and arguments joined by single spaces (no
 * quoting -- the Edit form shows one argument per line), or its URL, or both separated by " · "
 * for the one entry shape that has both (the daemon reports that as a problem). */
export function summaryLine(server: McpServerView): string {
  const parts: string[] = [];
  if (server.command !== null) {
    parts.push([server.command, ...server.args].map(clean).join(" ").trim());
  }
  if (server.url !== null) {
    parts.push(clean(server.url));
  }
  return parts.filter((part) => part !== "").join(" · ");
}

/** The row for one server. */
export function rowOf(server: McpServerView): McpRowModel {
  return {
    key: `${server.scope}:${server.name}`,
    name: clean(server.name),
    scope: server.scope,
    line: summaryLine(server),
    chips: [
      ...server.env_keys.map((name): McpChip => ({ name: clean(name), kind: "env" })),
      ...server.header_keys.map((name): McpChip => ({ name: clean(name), kind: "header" })),
    ],
    scopeTag: server.scope === "user" ? null : SCOPE_NAME[server.scope],
    overridden: server.overridden_by !== null,
    overriddenBy: server.overridden_by === null ? null : SCOPE_NAME[server.overridden_by],
    problem: server.problem === null ? null : clean(server.problem),
    editable: server.scope === "user",
  };
}

/** The names of the servers in the user-scope file -- the ones Edit and Remove act on, and the ones
 * a new server's name must not repeat. Empty before the daemon has answered. */
export function userServerNames(servers: readonly McpServerView[] | null): string[] {
  return servers === null ? [] : servers.filter((server) => server.scope === "user").map((server) => server.name);
}

/** The line under the list: where saves go, and when they take effect. The second sentence is a
 * fact, not decoration: a session's tool list is fixed when the session is created -- the same
 * reason the key row's status says "New sessions can search the web" -- so the daemon applies a
 * change saved now to NEW sessions only, and an open session keeps what it started with. `path` is
 * the daemon's own answer, sanitized.
 *
 * PROVENANCE: NONE -- display copy; the spec's own wording. */
export function savedInLine(path: string): string {
  return `Saved in ${clean(path)}. New sessions pick up changes.`;
}

/** The line under an open form. Not a rule the client enforces -- it cannot know what is secret --
 * but the reason the form has the two places it has: the list above shows Arguments and the URL in
 * the clear, and only Environment and Headers values are kept out of it.
 *
 * PROVENANCE: NONE -- display copy; the spec's own wording. */
export const SECRETS_HINT = "Secrets go in Environment or Headers; Arguments and the URL are shown in this list.";

/** Shown instead of the list when the daemon has answered and nothing is configured.
 *
 * PROVENANCE: NONE -- display copy. */
const EMPTY_LIST = "No MCP servers configured.";

// ---------------------------------------------------------------------------------------
// The form's draft, and what it becomes on the wire.
// ---------------------------------------------------------------------------------------

/** Which kind of server the form describes: a program the daemon starts (`command`, `args`, `env`)
 * or an HTTP endpoint it connects to (`url`, `headers`). The wire infers the transport from which
 * of the two is present, so the form offers exactly one at a time. */
export type McpTransport = "command" | "url";

/** The form's two lists of NAME + value rows. */
export type RowList = "env" | "headers";

/** One Environment or Headers row. `saved` marks a key that is already in the file (the form was
 * opened by Edit and this row was made from `env_keys`/`header_keys`): its name is fixed -- a
 * renamed key would be a new key with no stored value to keep -- and a blank value means "keep the
 * stored one", sent as `null`. A row the person added has `saved: false`: its name is theirs to
 * type, and what it holds is what is stored. `id` keeps React's keys stable when a row in the
 * middle is deleted. */
export interface KeyedRow {
  readonly id: number;
  readonly name: string;
  readonly value: string;
  readonly saved: boolean;
}

/** Everything the form holds: the typed values included, which is why it is only ever component
 * state, and is dropped -- not blanked -- on Save and Cancel. The inactive transport's fields keep
 * what was typed, so switching Command | URL and back loses nothing; they are not sent. */
export interface McpDraft {
  /** `true` when opened by Edit: the name is the file's key for this server and is read-only. */
  readonly editing: boolean;
  readonly name: string;
  readonly transport: McpTransport;
  readonly command: string;
  /** The Arguments box's text, one argument per line. */
  readonly args: string;
  readonly url: string;
  readonly env: readonly KeyedRow[];
  readonly headers: readonly KeyedRow[];
  /** The id the next added row takes. */
  readonly nextRowId: number;
}

/** The form "Add server" opens: nothing typed, a program rather than an endpoint (the common case
 * for the servers people publish). */
export function emptyDraft(): McpDraft {
  return { editing: false, name: "", transport: "command", command: "", args: "", url: "", env: [], headers: [], nextRowId: 0 };
}

/** The form Edit opens for a user-scope server: its name (read-only), command, arguments, URL, and
 * one row per saved environment variable and header with an EMPTY value -- the daemon never sends
 * a value, and the row says "saved" instead. */
export function draftFromServer(server: McpServerView): McpDraft {
  const env: KeyedRow[] = server.env_keys.map((name, index) => ({ id: index, name, value: "", saved: true }));
  const headers: KeyedRow[] = server.header_keys.map((name, index) => ({ id: env.length + index, name, value: "", saved: true }));
  return {
    editing: true,
    name: server.name,
    transport: server.command === null && server.url !== null ? "url" : "command",
    command: server.command ?? "",
    args: server.args.join("\n"),
    url: server.url ?? "",
    env,
    headers,
    nextRowId: env.length + headers.length,
  };
}

function withRows(draft: McpDraft, list: RowList, rows: readonly KeyedRow[]): McpDraft {
  return list === "env" ? { ...draft, env: rows } : { ...draft, headers: rows };
}

/** `draft` with one more empty, editable row in `list`. */
export function addRow(draft: McpDraft, list: RowList): McpDraft {
  const row: KeyedRow = { id: draft.nextRowId, name: "", value: "", saved: false };
  return { ...withRows(draft, list, [...draft[list], row]), nextRowId: draft.nextRowId + 1 };
}

/** `draft` with row `id` of `list` changed. */
export function changeRow(draft: McpDraft, list: RowList, id: number, change: Partial<Pick<KeyedRow, "name" | "value">>): McpDraft {
  return withRows(draft, list, draft[list].map((row) => (row.id === id ? { ...row, ...change } : row)));
}

/** `draft` without row `id` of `list` -- for a saved row, that is what drops the key from the file. */
export function removeRow(draft: McpDraft, list: RowList, id: number): McpDraft {
  return withRows(draft, list, draft[list].filter((row) => row.id !== id));
}

/** The Arguments box as the argument list: one per line, each trimmed (a password-style paste hides
 * nothing here, but a trailing blank on `-y ` would reach the program), and a blank line is not an
 * argument. */
export function argumentLines(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "");
}

/** The rows as the wire's `{ NAME: value | null }`. A row with a blank name is ignored (a row the
 * person opened and never filled in); a value is trimmed, since the password input hides the blanks
 * a paste carries; and a SAVED row with nothing typed is `null`, "keep what is stored". An unsaved
 * row with nothing typed is the empty string -- there is nothing stored to keep. A saved key's name
 * is used exactly as the daemon reported it. */
function keyedValues(rows: readonly KeyedRow[]): { [key: string]: string | null } {
  return Object.fromEntries(
    rows
      .filter((row) => row.saved || row.name.trim() !== "")
      .map((row): [string, string | null] => {
        const value = row.value.trim();
        return [row.saved ? row.name : row.name.trim(), row.saved && value === "" ? null : value];
      }),
  );
}

/** What the form sends for Save: the definition of the ACTIVE transport and nothing of the other
 * (the wire rejects both, and the file would keep a stale half). The command is trimmed; the
 * arguments are {@link argumentLines}; the URL is trimmed. */
export function serverInputOf(draft: McpDraft): McpServerInput {
  if (draft.transport === "command") {
    return { command: draft.command.trim(), args: argumentLines(draft.args), env: keyedValues(draft.env), url: null, headers: {} };
  }
  return { command: null, args: [], env: {}, url: draft.url.trim(), headers: keyedValues(draft.headers) };
}

// ---------------------------------------------------------------------------------------
// The checks that run before Save. The daemon re-checks everything; these only keep a person from
// sending what it is certain to refuse, and say why.
// ---------------------------------------------------------------------------------------

/** PROVENANCE: the spec's own rule for a server's name -- the key in the file's `mcpServers` object
 * and the name the model sees: letters, digits, `_` and `-`, 1 to 64 of them. */
const NAME_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;

/** PROVENANCE: the spec's own rule for an environment variable's name: the POSIX portable shape. */
const ENV_NAME_PATTERN = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** PROVENANCE: RFC 9110 §5.6.2's `token` -- the characters an HTTP header name can carry, which is
 * what the daemon's own check asks for ("header names HTTP can carry"). */
const HEADER_NAME_PATTERN = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;

/** PROVENANCE: the spec's own rule for a server's address: `http://` or `https://`, with something
 * after it and no blanks. */
const URL_PATTERN = /^https?:\/\/\S+$/i;

/** PROVENANCE: NONE -- display copy for each refusal below; the command one is the spec's own
 * sentence, verbatim. */
export const COMMAND_WHITESPACE_MESSAGE = "Put each argument on its own line under Arguments.";
const NAME_MESSAGE = "A name can use letters, digits, - and _, up to 64 characters.";
const URL_MESSAGE = "Enter the full address, starting with http:// or https://.";
const ENV_NAME_MESSAGE = "A variable name can use letters, digits and _, and cannot start with a digit.";
const HEADER_NAME_MESSAGE = "A header name can use letters, digits and - (for example X-Api-Key).";

/** What is wrong with a draft, if anything. */
export interface DraftCheck {
  /** Whether the fields that must be filled in are: a name, and the command (or the URL). An empty
   * form is not an error, only not done yet, so this alone says nothing on screen. */
  readonly complete: boolean;
  /** One sentence about the first thing wrong with what IS filled in; `null` when nothing is. */
  readonly message: string | null;
}

/** The first thing wrong with the rows of the active transport: a name that is not one (a row
 * with a blank name is ignored, a saved row is the file's own and is not judged), or one listed
 * twice -- which would silently drop a value, and for a typed copy of a saved key would overwrite
 * the `null` that keeps it. Header names are compared without regard to case, as HTTP does. */
function rowsMessage(rows: readonly KeyedRow[], list: RowList): string | null {
  const pattern = list === "env" ? ENV_NAME_PATTERN : HEADER_NAME_PATTERN;
  const seen = new Set<string>();
  for (const row of rows) {
    const name = row.saved ? row.name : row.name.trim();
    if (!row.saved && name === "") {
      continue;
    }
    if (!row.saved && !pattern.test(name)) {
      return list === "env" ? ENV_NAME_MESSAGE : HEADER_NAME_MESSAGE;
    }
    const identity = list === "headers" ? name.toLowerCase() : name;
    if (seen.has(identity)) {
      return list === "env" ? `The variable ${name} is listed twice.` : `The header ${name} is listed twice.`;
    }
    seen.add(identity);
  }
  return null;
}

/** Checks `draft`. `savedNames` is the user-scope file's server names: Add refuses one of them,
 * because `save` REPLACES a server of that name, secrets and all, and the way to change a saved
 * server is Edit, which keeps what was not retyped. A project or `--mcp-config` server of the same
 * name is not in `savedNames` and is not a collision -- a user entry may sit under one. */
export function checkDraft(draft: McpDraft, savedNames: readonly string[]): DraftCheck {
  const name = draft.name.trim();
  if (name !== "" && !NAME_PATTERN.test(name)) {
    return { complete: false, message: NAME_MESSAGE };
  }
  if (name !== "" && !draft.editing && savedNames.includes(name)) {
    return { complete: false, message: `A server named ${name} is already saved. Use Edit to change it.` };
  }
  let complete = name !== "";
  if (draft.transport === "command") {
    const command = draft.command.trim();
    if (command === "") {
      complete = false;
    } else if (/\s/.test(command)) {
      return { complete: false, message: COMMAND_WHITESPACE_MESSAGE };
    }
  } else {
    const url = draft.url.trim();
    if (url === "") {
      complete = false;
    } else if (!URL_PATTERN.test(url)) {
      return { complete: false, message: URL_MESSAGE };
    }
  }
  const message = rowsMessage(draft.transport === "command" ? draft.env : draft.headers, draft.transport === "command" ? "env" : "headers");
  return { complete: message === null && complete, message };
}

/** Whether Save is enabled: the draft is complete and has nothing wrong with it, and a request can
 * be sent right now. `busy` is the reducer's own refusal predicate (`mcpServersBusy`), so the button
 * is greyed in exactly the states a request would be declined -- the person is never offered a
 * button that spends the values they typed on a refusal. */
export function canSaveServer(draft: McpDraft, busy: boolean, savedNames: readonly string[]): boolean {
  if (busy) {
    return false;
  }
  const check = checkDraft(draft, savedNames);
  return check.complete && check.message === null;
}

/** One Save, in full: decide, send, and say what the form holds afterwards. When the draft can be
 * sent ({@link canSaveServer}) the name and the definition are handed to `send` -- name and values
 * trimmed, the inactive transport left out -- and the form left behind is CLOSED (`null`), whatever
 * the daemon later answers: the values are in the request now and in the inputs no longer. When it
 * cannot (something is missing or wrong, or a request would be refused) nothing is sent and the
 * draft is returned as it was, so what a person typed is never spent on a refusal. The component
 * stores the result as its draft, which is the one line of glue this function leaves untested by a
 * no-DOM suite. */
export function saveDraft(
  draft: McpDraft | null,
  busy: boolean,
  savedNames: readonly string[],
  send: (name: string, server: McpServerInput) => void,
): McpDraft | null {
  if (draft === null || !canSaveServer(draft, busy, savedNames)) {
    return draft;
  }
  send(draft.name.trim(), serverInputOf(draft));
  return null;
}

/** What a key pressed in one of the form's fields does. `save` for Enter in a one-line field (the
 * form is deliberately not a `<form>`, so Enter has no submit of its own; in the Arguments box it
 * is a new line). `cancel` for Escape in a field that has text: the shell's own Escape listener
 * yields to a filled field inside an overlay (`ui/App.tsx`'s `isFilledFieldInOverlay`), so this is
 * the handler that must close the form -- wiping what was typed -- and the NEXT Escape, with no
 * filled field under it, is the shell's, and closes the sheet. `null` for every other key, left to
 * the field. */
export type FormKeyAction = "save" | "cancel";

export function formKeyAction(key: string, text: string, multiline: boolean): FormKeyAction | null {
  if (key === "Enter" && !multiline) {
    return "save";
  }
  if (key === "Escape" && text !== "") {
    return "cancel";
  }
  return null;
}

// ---------------------------------------------------------------------------------------
// The markup.
// ---------------------------------------------------------------------------------------

/** One pill button's shared shape (the secondary register: `ui/WebSearchKey.tsx`'s own), semantic
 * tokens only. */
const PILL = "shrink-0 rounded-full px-3 py-1 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

/** A row's small buttons (Edit, Remove, Confirm, Cancel): the sidebar's confirm strip's own size.
 * Exported for the remembered approvals' rows (`ui/RememberedApprovals.tsx`), which carry the same
 * two-step Remove and so the same buttons: one definition, so the two sections cannot drift.
 *
 * PROVENANCE: NONE -- a class string, not a tuned value; the 11px type, 7px radius and `px-2`
 * padding are the sidebar's delete-confirm strip's own (`ui/Sidebar.tsx`), the 22px height a
 * Settings row's. */
export const ROW_BUTTON =
  "h-[22px] shrink-0 rounded-[7px] px-2 text-[11px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

/** The field shell: a `bg-surface-field` well with the sidebar search field's focus ring, which is
 * the key row's own (`ui/WebSearchKey.tsx`). */
const FIELD = "flex h-[28px] min-w-0 items-center rounded-[7px] bg-surface-field px-2 focus-within:ring-2 focus-within:ring-accent";

/** The input inside a {@link FIELD}. The ink is chosen, never stacked: two `text-*` colour utilities
 * on one element are decided by the order Tailwind writes them in the stylesheet, not by their order
 * in the attribute, so a muted input is `text-muted` INSTEAD of `text-body`. */
function inputClass(muted: boolean): string {
  return "h-full min-w-0 flex-1 bg-transparent text-[13px] outline-none placeholder:text-faint " + (muted ? "text-muted" : "text-body");
}

/** The Command | URL switch's segments: the theme control's own look (`ui/SettingsSheet.tsx`), a
 * `bg-surface-field` track with the chosen segment lifted onto the page surface. */
const SEGMENT = "flex-1 rounded-[6px] px-3 py-1 text-center text-[12px] transition-colors duration-(--dur-fast) ease-(--ease)";

/** A scope or "overridden" tag: a hairline outline, so it reads as a label of the row and not as one
 * of the filled name chips beside it. */
const TAG = "shrink-0 rounded-chip border border-rule-strong px-1 text-[10px] leading-[14px] text-muted";

/** A name chip (an environment variable or a header the server sets): the sidebar's "hidden" chip's
 * own fill. */
const CHIP = "max-w-full break-all rounded-chip bg-surface-field px-1.5 text-[11px] leading-[16px] text-muted";

/** The two lists' wording: what one row is called, in the placeholder, the labels and the buttons. */
const ROWS_COPY: { readonly [K in RowList]: { readonly caption: string; readonly noun: string; readonly add: string; readonly placeholder: string; readonly testid: string } } = {
  env: { caption: "Environment", noun: "environment variable", add: "Add variable", placeholder: "NAME", testid: "env" },
  headers: { caption: "Headers", noun: "header", add: "Add header", placeholder: "Header-Name", testid: "header" },
};

type FieldKeyDown = (event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => void;

function Caption({ children }: { readonly children: string }): ReactElement {
  return <span className="mb-1 block text-[12px] text-muted">{children}</span>;
}

interface RowsEditorProps {
  readonly list: RowList;
  readonly draft: McpDraft;
  readonly onChange: (draft: McpDraft) => void;
  readonly onKeyDown: FieldKeyDown;
}

/** The Environment or Headers rows: NAME + value, a remove button, and the add button under them.
 * A SAVED row shows its name as fixed text and "saved" as the placeholder of its empty value. */
function RowsEditor({ list, draft, onChange, onKeyDown }: RowsEditorProps): ReactElement {
  const copy = ROWS_COPY[list];
  return (
    <div role="group" aria-label={copy.caption.toLowerCase()} className="mt-2.5">
      <Caption>{copy.caption}</Caption>
      {draft[list].map((row) => (
        <div key={row.id} data-testid={`mcp-${copy.testid}-row`} data-mcp-row-saved={row.saved ? "true" : undefined} className="mb-1.5 flex items-center gap-1.5">
          <span className={FIELD + " flex-[3]"}>
            <input
              type="text"
              aria-label={`${copy.noun} name`}
              placeholder={copy.placeholder}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              readOnly={row.saved}
              tabIndex={row.saved ? -1 : undefined}
              value={row.name}
              onChange={(event) => onChange(changeRow(draft, list, row.id, { name: event.target.value }))}
              onKeyDown={onKeyDown}
              className={inputClass(row.saved)}
            />
          </span>
          <span className={FIELD + " flex-[2]"}>
            <input
              type="password"
              aria-label={row.saved ? `value of ${row.name}` : `${copy.noun} value`}
              placeholder={row.saved ? "saved" : "value"}
              autoComplete="off"
              spellCheck={false}
              value={row.value}
              onChange={(event) => onChange(changeRow(draft, list, row.id, { value: event.target.value }))}
              onKeyDown={onKeyDown}
              className={inputClass(false)}
            />
          </span>
          <button
            type="button"
            aria-label={`remove ${row.name === "" ? copy.noun : row.name}`}
            onClick={() => onChange(removeRow(draft, list, row.id))}
            className="flex h-[28px] w-6 shrink-0 items-center justify-center rounded-full text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-field hover:text-strong"
          >
            <IconClose size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
      ))}
      <button
        type="button"
        data-testid={`mcp-${copy.testid}-add`}
        onClick={() => onChange(addRow(draft, list))}
        className="flex items-center gap-1 text-[12px] text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:text-strong"
      >
        <IconPlus size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
        {copy.add}
      </button>
    </div>
  );
}

export interface McpServerFormProps {
  /** Where the form sits. `below`: under the list, where the Add server button was -- a rule above it
   * sets it off from the rows. `list`: in the place of the row an Edit opened it from, so the form
   * opens where the person clicked and Save or Cancel puts the row back -- the list's own dividers
   * already set it off. */
  readonly placement: "below" | "list";
  readonly draft: McpDraft;
  /** The user-scope file's server names ({@link userServerNames}). */
  readonly savedNames: readonly string[];
  /** Whether a request cannot be sent right now -- see {@link canSaveServer}. */
  readonly busy: boolean;
  readonly onChange: (draft: McpDraft) => void;
  /** Save pressed, or Enter in a one-line field. The form decides whether it can proceed. */
  readonly onSave: () => void;
  readonly onCancel: () => void;
}

/** The inline form, as a pure function of its props. */
export function McpServerForm({ placement, draft, savedNames, busy, onChange, onSave, onCancel }: McpServerFormProps): ReactElement {
  const check = checkDraft(draft, savedNames);
  const canSave = canSaveServer(draft, busy, savedNames);
  const onKeyDown: FieldKeyDown = (event) => {
    // Enter that confirms an IME composition is the composition's, not a Save.
    if (event.nativeEvent.isComposing) {
      return;
    }
    const action = formKeyAction(event.key, event.currentTarget.value, event.currentTarget.tagName === "TEXTAREA");
    if (action === null) {
      return;
    }
    event.preventDefault();
    if (action === "cancel") {
      // The key stops here: nothing outside this field should also act on this Escape.
      event.stopPropagation();
      onCancel();
    } else if (canSave) {
      onSave();
    }
  };
  const textAttributes = { autoComplete: "off", autoCapitalize: "off", autoCorrect: "off", spellCheck: false } as const;
  return (
    <div data-testid="mcp-form" className={placement === "below" ? "mt-3 border-t border-rule pt-3" : ""}>
      <p className="mb-2 text-[13px] font-medium text-strong">{draft.editing ? "Edit server" : "Add server"}</p>
      <label className="block">
        <Caption>Name</Caption>
        <span className={FIELD}>
          <input
            type="text"
            data-testid="mcp-field-name"
            aria-label="server name"
            placeholder="searxng"
            {...textAttributes}
            autoFocus={!draft.editing}
            readOnly={draft.editing}
            aria-readonly={draft.editing ? true : undefined}
            value={draft.name}
            onChange={(event) => onChange({ ...draft, name: event.target.value })}
            onKeyDown={onKeyDown}
            className={inputClass(draft.editing)}
          />
        </span>
      </label>
      <div role="radiogroup" aria-label="server type" className="mt-2.5 flex gap-0.5 rounded-[8px] bg-surface-field p-0.5">
        {(["command", "url"] as const).map((transport) => (
          <button
            key={transport}
            type="button"
            role="radio"
            aria-checked={draft.transport === transport}
            data-testid={`mcp-transport-${transport}`}
            onClick={() => onChange({ ...draft, transport })}
            className={SEGMENT + (draft.transport === transport ? " bg-surface-page font-medium text-strong shadow-sm" : " text-muted hover:text-body")}
          >
            {transport === "command" ? "Command" : "URL"}
          </button>
        ))}
      </div>
      {draft.transport === "command" ? (
        <>
          <label className="mt-2.5 block">
            <Caption>Command</Caption>
            <span className={FIELD}>
              <input
                type="text"
                data-testid="mcp-field-command"
                aria-label="command"
                placeholder="npx"
                {...textAttributes}
                autoFocus={draft.editing}
                value={draft.command}
                onChange={(event) => onChange({ ...draft, command: event.target.value })}
                onKeyDown={onKeyDown}
                className={inputClass(false)}
              />
            </span>
          </label>
          <label className="mt-2.5 block">
            <Caption>Arguments (one per line)</Caption>
            <span className="block rounded-[7px] bg-surface-field px-2 py-1.5 focus-within:ring-2 focus-within:ring-accent">
              <textarea
                data-testid="mcp-field-args"
                aria-label="arguments, one per line"
                rows={3}
                placeholder={"-y\nmcp-searxng"}
                {...textAttributes}
                value={draft.args}
                onChange={(event) => onChange({ ...draft, args: event.target.value })}
                onKeyDown={onKeyDown}
                className="block w-full min-w-0 resize-y bg-transparent text-[13px] leading-[18px] text-body outline-none placeholder:text-faint"
              />
            </span>
          </label>
          <RowsEditor list="env" draft={draft} onChange={onChange} onKeyDown={onKeyDown} />
        </>
      ) : (
        <>
          <label className="mt-2.5 block">
            <Caption>URL</Caption>
            <span className={FIELD}>
              <input
                type="text"
                inputMode="url"
                data-testid="mcp-field-url"
                aria-label="url"
                placeholder="https://example.com/mcp"
                {...textAttributes}
                autoFocus={draft.editing}
                value={draft.url}
                onChange={(event) => onChange({ ...draft, url: event.target.value })}
                onKeyDown={onKeyDown}
                className={inputClass(false)}
              />
            </span>
          </label>
          <RowsEditor list="headers" draft={draft} onChange={onChange} onKeyDown={onKeyDown} />
        </>
      )}
      {check.message !== null ? (
        <p role="alert" data-testid="mcp-form-message" className="mt-2.5 break-words text-[12px] leading-[16px] text-danger">
          {check.message}
        </p>
      ) : null}
      <div className="mt-3 flex items-center justify-end gap-2">
        <button
          type="button"
          data-testid="mcp-cancel"
          onClick={onCancel}
          className={PILL + " bg-surface-field text-body hover:bg-surface-selected"}
        >
          Cancel
        </button>
        <button
          type="button"
          data-testid="mcp-save"
          disabled={!canSave}
          onClick={onSave}
          className={PILL + " bg-accent text-on-accent enabled:hover:bg-accent-hover disabled:bg-surface-field disabled:text-faint"}
        >
          Save
        </button>
      </div>
      <p data-testid="mcp-form-hint" className="mt-2 text-[12px] leading-[16px] text-muted">
        {SECRETS_HINT}
      </p>
    </div>
  );
}

export interface McpServersViewProps {
  /** The daemon's last answer; `null` before it has given one. */
  readonly servers: readonly McpServerView[] | null;
  /** The user-scope file's absolute path, from the same answer; `null` before it. */
  readonly path: string | null;
  /** The last request's failure sentence (a refusal or a daemon error), `null` when there is none. */
  readonly notice: string | null;
  /** Whether a request cannot be sent right now -- see {@link canSaveServer}. */
  readonly busy: boolean;
  /** The open form, or `null` when there is none. */
  readonly draft: McpDraft | null;
  /** The user server whose Remove has been clicked once and awaits its second click. */
  readonly confirming: string | null;
  readonly onAdd: () => void;
  readonly onEdit: (server: McpServerView) => void;
  readonly onRequestRemove: (name: string) => void;
  readonly onConfirmRemove: (name: string) => void;
  readonly onCancelRemove: () => void;
  readonly onDraftChange: (draft: McpDraft) => void;
  readonly onSave: () => void;
  readonly onCancel: () => void;
}

interface McpServerRowProps extends Pick<McpServersViewProps, "onEdit" | "onRequestRemove" | "onConfirmRemove" | "onCancelRemove"> {
  readonly server: McpServerView;
  readonly view: McpRowModel;
  /** Whether a request cannot be sent right now -- Edit and Remove are greyed on it, so a row is
   * never edited from a list a reply in flight is about to replace. */
  readonly busy: boolean;
  /** Whether the form is open: a half-typed form is never discarded by a click on another row, so
   * Edit and Remove wait for Save or Cancel. */
  readonly formOpen: boolean;
  /** Whether this row's Remove has been clicked once and awaits its second click. */
  readonly confirming: boolean;
}

/** One server's row. */
function McpServerRow({ server, view, busy, formOpen, confirming, onEdit, onRequestRemove, onConfirmRemove, onCancelRemove }: McpServerRowProps): ReactElement {
  return (
    <li
      data-testid="mcp-server-row"
      data-mcp-server={view.name}
      data-mcp-scope={view.scope}
      data-mcp-overridden={view.overridden ? "true" : undefined}
      className="py-2 first:pt-0 last:pb-0"
    >
      <div className="flex items-start gap-2">
        {/* A server a higher scope replaces is dimmed, never hidden: Settings shows what is being
            hidden as well as what is in effect (the sidebar dims a hidden session the same way). */}
        <div className={"min-w-0 flex-1" + (view.overridden ? " opacity-60" : "")}>
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
            <span className="min-w-0 break-words text-[13px] font-medium text-strong">{view.name}</span>
            {view.scopeTag !== null ? (
              <span data-mcp-tag="scope" className={TAG}>
                {view.scopeTag}
              </span>
            ) : null}
            {view.overriddenBy !== null ? (
              <span data-mcp-tag="overridden" title={`Replaced by the ${view.overriddenBy} entry of the same name`} className={TAG}>
                overridden
              </span>
            ) : null}
          </div>
          {view.line !== "" ? <p className="mt-0.5 break-words text-[12px] leading-[16px] text-muted">{view.line}</p> : null}
          {view.chips.length > 0 ? (
            <ul role="list" aria-label="variables and headers" className="mt-1 flex flex-wrap gap-1">
              {view.chips.map((chip) => (
                <li key={`${chip.kind}:${chip.name}`} data-mcp-chip={chip.kind} title={chip.kind === "env" ? "environment variable" : "header"} className={CHIP}>
                  {chip.name}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
        {view.editable ? (
          confirming ? (
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                data-testid="mcp-remove-confirm"
                aria-label={`confirm remove server ${view.name}`}
                disabled={busy}
                onClick={() => onConfirmRemove(server.name)}
                className={ROW_BUTTON + " bg-surface-field text-strong enabled:hover:bg-surface-selected disabled:opacity-40"}
              >
                Confirm
              </button>
              <button
                type="button"
                data-testid="mcp-remove-cancel"
                aria-label={`cancel remove server ${view.name}`}
                ref={focusOnMount}
                onClick={onCancelRemove}
                className={ROW_BUTTON + " text-muted hover:text-strong"}
              >
                Cancel
              </button>
            </div>
          ) : (
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                data-testid="mcp-edit"
                aria-label={`edit server ${view.name}`}
                disabled={busy || formOpen}
                onClick={() => onEdit(server)}
                className={ROW_BUTTON + " bg-surface-field text-body enabled:hover:bg-surface-selected disabled:opacity-40"}
              >
                Edit
              </button>
              <button
                type="button"
                data-testid="mcp-remove"
                aria-label={`remove server ${view.name}`}
                disabled={busy || formOpen}
                onClick={() => onRequestRemove(server.name)}
                className={ROW_BUTTON + " bg-surface-field text-body enabled:hover:bg-surface-selected disabled:opacity-40"}
              >
                Remove
              </button>
            </div>
          )
        ) : null}
      </div>
      {view.problem !== null ? (
        <p data-testid="mcp-server-problem" className="mt-1 break-words text-[12px] leading-[16px] text-danger">
          {view.problem}
        </p>
      ) : null}
    </li>
  );
}

/** The group, as a pure function of its props. */
export function McpServersView(props: McpServersViewProps): ReactElement {
  const { servers, path, notice, busy, draft, confirming } = props;
  const savedNames = userServerNames(servers);
  // The row an Edit form replaces: the user-scope server the draft is editing, while it is still
  // listed. A draft whose server has left the list (another client removed it) has no row to take the
  // place of, and its form falls back to below the list like Add's.
  const edited =
    draft !== null && draft.editing && servers !== null ? servers.find((server) => server.scope === "user" && server.name === draft.name) : undefined;
  const form = (placement: McpServerFormProps["placement"], open: McpDraft): ReactElement => (
    <McpServerForm placement={placement} draft={open} savedNames={savedNames} busy={busy} onChange={props.onDraftChange} onSave={props.onSave} onCancel={props.onCancel} />
  );
  return (
    <div data-testid="mcp-servers">
      {servers !== null && servers.length === 0 ? <p className="text-[12px] leading-[16px] text-muted">{EMPTY_LIST}</p> : null}
      {servers !== null && servers.length > 0 ? (
        <ul role="list" aria-label="configured servers" className="divide-y divide-rule">
          {servers.map((server) => {
            const view = rowOf(server);
            if (server === edited && draft !== null) {
              return (
                <li
                  key={view.key}
                  data-testid="mcp-server-row"
                  data-mcp-server={view.name}
                  data-mcp-scope={view.scope}
                  data-mcp-editing="true"
                  className="py-2 first:pt-0 last:pb-0"
                >
                  {form("list", draft)}
                </li>
              );
            }
            return (
              <McpServerRow
                key={view.key}
                server={server}
                view={view}
                busy={busy}
                formOpen={draft !== null}
                confirming={view.editable && confirming === server.name}
                onEdit={props.onEdit}
                onRequestRemove={props.onRequestRemove}
                onConfirmRemove={props.onConfirmRemove}
                onCancelRemove={props.onCancelRemove}
              />
            );
          })}
        </ul>
      ) : null}
      {draft === null ? (
        <button
          type="button"
          data-testid="mcp-add"
          onClick={props.onAdd}
          className={PILL + " mt-3 inline-flex items-center gap-1 bg-surface-field text-body hover:bg-surface-selected"}
        >
          <IconPlus size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
          Add server
        </button>
      ) : edited === undefined ? (
        form("below", draft)
      ) : null}
      {path !== null ? (
        <p data-testid="mcp-servers-path" className="mt-2 break-words text-[12px] leading-[16px] text-muted">
          {savedInLine(path)}
        </p>
      ) : null}
      {notice !== null ? (
        <p role="alert" data-testid="mcp-servers-notice" className="mt-2 break-words text-[12px] leading-[16px] text-danger">
          {sanitize(notice, "strict").text}
        </p>
      ) : null}
    </div>
  );
}

export interface McpServersProps extends McpServersState {
  /** Whether a request cannot be sent right now (`mcpServersBusy`, computed by `ui/App.tsx`). */
  readonly busy: boolean;
  /** Called with the trimmed name and the definition when Save (or Enter) is accepted; the form is
   * closed right after, whatever happens next. */
  readonly onSave: (name: string, server: McpServerInput) => void;
  /** Called when a row's Remove has been confirmed. */
  readonly onRemove: (name: string) => void;
}

/** The group with its form: the only state in it, and the only place a typed value is kept. */
export function McpServers({ servers, path, notice, busy, onSave, onRemove }: McpServersProps): ReactElement {
  const [draft, setDraft] = useState<McpDraft | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const savedNames = userServerNames(servers);
  return (
    <McpServersView
      servers={servers}
      path={path}
      notice={notice}
      busy={busy}
      draft={draft}
      // An armed Remove is honoured only while its row is still there: a name that left the list
      // and came back must not return already armed.
      confirming={confirming !== null && savedNames.includes(confirming) ? confirming : null}
      onAdd={() => {
        setConfirming(null);
        setDraft(emptyDraft());
      }}
      onEdit={(server) => {
        setConfirming(null);
        setDraft(draftFromServer(server));
      }}
      onRequestRemove={setConfirming}
      onConfirmRemove={(name) => {
        setConfirming(null);
        onRemove(name);
      }}
      onCancelRemove={() => setConfirming(null)}
      onDraftChange={setDraft}
      onSave={() => setDraft(saveDraft(draft, busy, savedNames, onSave))}
      onCancel={() => setDraft(null)}
    />
  );
}
