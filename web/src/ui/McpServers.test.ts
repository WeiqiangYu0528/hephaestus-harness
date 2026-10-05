// The Settings sheet's "MCP servers" group (the MCP-in-Settings spec, user ruling 2026-10-05): the
// pure decisions (the row model, the draft and what it becomes on the wire, the checks that run
// before Save, `saveDraft`, `formKeyAction`), the markup of the presentational half rendered with
// `react-dom/server`'s `renderToStaticMarkup` (a real renderer that needs no DOM -- Global
// Constraint 13 bans jsdom; `ui/WebSearchKey.test.ts` uses the same pattern) and `createElement`,
// never JSX (this file is `.ts`), and the one property this group exists to keep: a typed
// environment or header value leaves the form when it is submitted, goes out in one request, and
// is on no screen and in no store afterwards.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { createStore } from "../runtime/store";
import type { Connected } from "../runtime/store";
import type { McpScope } from "../wire/generated/McpScope";
import type { McpServerInput } from "../wire/generated/McpServerInput";
import type { McpServerView } from "../wire/generated/McpServerView";
import {
  COMMAND_WHITESPACE_MESSAGE,
  McpServerForm,
  McpServers,
  McpServersView,
  SCOPE_NAME,
  SECRETS_HINT,
  addRow,
  argumentLines,
  canSaveServer,
  changeRow,
  checkDraft,
  draftFromServer,
  emptyDraft,
  formKeyAction,
  removeRow,
  rowOf,
  saveDraft,
  savedInLine,
  serverInputOf,
  summaryLine,
  userServerNames,
} from "./McpServers";
import type { KeyedRow, McpDraft, McpServersViewProps } from "./McpServers";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file.
// ---------------------------------------------------------------------------------------

const SECRET = "hunter2-ENVSECRET-0123456789";
const SECRET_HEADER = "Bearer sk-HEADERSECRET-abcdef";
const PATH = "/Users/me/.hephaestus/mcp.json";

const noop = (): void => undefined;

function server(overrides: Partial<McpServerView> = {}): McpServerView {
  return {
    name: "searxng",
    scope: "user",
    overridden_by: null,
    command: "npx",
    args: ["-y", "mcp-searxng"],
    url: null,
    env_keys: ["SEARXNG_URL"],
    header_keys: [],
    problem: null,
    ...overrides,
  };
}

/** An HTTP server's view. */
function remote(overrides: Partial<McpServerView> = {}): McpServerView {
  return server({ name: "docs", command: null, args: [], url: "https://example.com/mcp", env_keys: [], header_keys: ["Authorization"], ...overrides });
}

function row(overrides: Partial<KeyedRow> & Pick<KeyedRow, "id">): KeyedRow {
  return { name: "", value: "", saved: false, ...overrides };
}

/** A draft, from the empty one. */
function draft(overrides: Partial<McpDraft> = {}): McpDraft {
  return { ...emptyDraft(), ...overrides };
}

/** A command-mode draft that is ready to save. */
function readyDraft(overrides: Partial<McpDraft> = {}): McpDraft {
  return draft({ name: "searxng", command: "npx", args: "-y\nmcp-searxng", ...overrides });
}

function viewProps(overrides: Partial<McpServersViewProps> = {}): McpServersViewProps {
  return {
    servers: null,
    path: null,
    notice: null,
    busy: false,
    draft: null,
    confirming: null,
    onAdd: noop,
    onEdit: noop,
    onRequestRemove: noop,
    onConfirmRemove: noop,
    onCancelRemove: noop,
    onDraftChange: noop,
    onSave: noop,
    onCancel: noop,
    ...overrides,
  };
}

function render(overrides: Partial<McpServersViewProps> = {}): string {
  return renderToStaticMarkup(createElement(McpServersView, viewProps(overrides)));
}

/** Every `<button …>` opening tag in `markup`, in document order. */
function buttonTags(markup: string): string[] {
  return markup.match(/<button\b[^>]*>/g) ?? [];
}

/** The one button whose text is `label`, as its opening tag, or `undefined`. A button that also
 * holds an icon is matched by its trailing text. */
function buttonLabelled(markup: string, label: string): string | undefined {
  const match = new RegExp(`(<button\\b[^>]*>)(?:<svg\\b[^>]*>.*?</svg>)?${label}</button>`).exec(markup);
  return match?.[1];
}

/** Whether an opening tag carries the `disabled` attribute itself -- not merely a `disabled:`
 * Tailwind variant in its class list, which most of these buttons have. */
function isDisabled(tag: string | undefined): boolean {
  return tag !== undefined && /\sdisabled=""/.test(tag);
}

/** Every `<input …>` opening tag. */
function inputTags(markup: string): string[] {
  return markup.match(/<input\b[^>]*>/g) ?? [];
}

/** The one tag of `name` whose opening tag contains `needle`, or `undefined`. */
function tagWith(markup: string, name: string, needle: string): string | undefined {
  return (markup.match(new RegExp(`<${name}\\b[^>]*>`, "g")) ?? []).find((tag) => tag.includes(needle));
}

/** The inner text of the `<p …>` whose opening tag contains `needle`, or `undefined`. */
function paragraphWith(markup: string, needle: string): string | undefined {
  for (const match of markup.matchAll(/<p\b([^>]*)>([^<]*)<\/p>/g)) {
    if ((match[1] ?? "").includes(needle)) {
      return match[2];
    }
  }
  return undefined;
}

// ---------------------------------------------------------------------------------------
// The list: one row model per server.
// ---------------------------------------------------------------------------------------

describe("summaryLine -- the muted line under a server's name", () => {
  it("is the command and its arguments joined by single spaces", () => {
    expect(summaryLine(server())).toBe("npx -y mcp-searxng");
  });

  it("is the bare command when there are no arguments", () => {
    expect(summaryLine(server({ args: [] }))).toBe("npx");
  });

  it("is the URL for an HTTP server", () => {
    expect(summaryLine(remote())).toBe("https://example.com/mcp");
  });

  it("shows both for the one entry shape that has both, and nothing for one with neither", () => {
    expect(summaryLine(server({ url: "https://example.com/mcp" }))).toBe("npx -y mcp-searxng · https://example.com/mcp");
    expect(summaryLine(server({ command: null, args: [], url: null }))).toBe("");
  });

  it("draws the daemon's text through the strict sanitizer: a bidi override or an escape becomes a visible marker", () => {
    expect(summaryLine(server({ command: "np‮x", args: ["a\u001Bb"] }))).toBe("np⟨U+202E⟩x a⟨U+001B⟩b");
    expect(summaryLine(remote({ url: "https://exa​mple.com" }))).toBe("https://exa⟨U+200B⟩mple.com");
  });
});

describe("rowOf -- one list row from what the daemon reported", () => {
  it("names the server, its line and its scope, and offers Edit and Remove for a user server", () => {
    const model = rowOf(server());
    expect(model).toMatchObject({
      name: "searxng",
      scope: "user",
      line: "npx -y mcp-searxng",
      scopeTag: null,
      overridden: false,
      overriddenBy: null,
      problem: null,
      editable: true,
    });
  });

  it("tags a project server 'project' and a flag server '--mcp-config', and offers neither Edit nor Remove", () => {
    expect(rowOf(server({ scope: "project" }))).toMatchObject({ scopeTag: "project", editable: false });
    expect(rowOf(server({ scope: "flag" }))).toMatchObject({ scopeTag: "--mcp-config", editable: false });
  });

  it("marks a server a higher scope replaces as overridden, and says by which", () => {
    expect(rowOf(server({ overridden_by: "project" }))).toMatchObject({ overridden: true, overriddenBy: "project" });
    expect(rowOf(server({ overridden_by: "flag" }))).toMatchObject({ overridden: true, overriddenBy: "--mcp-config" });
    expect(rowOf(server({ overridden_by: null }))).toMatchObject({ overridden: false, overriddenBy: null });
  });

  it("an overridden user server still offers Edit and Remove: its entry is in the file", () => {
    expect(rowOf(server({ overridden_by: "project" })).editable).toBe(true);
  });

  it("lists the environment variable names first, then the header names, each in the daemon's order", () => {
    const model = rowOf(server({ env_keys: ["B", "A"], header_keys: ["X-Two", "X-One"] }));
    expect(model.chips).toEqual([
      { name: "B", kind: "env" },
      { name: "A", kind: "env" },
      { name: "X-Two", kind: "header" },
      { name: "X-One", kind: "header" },
    ]);
    expect(rowOf(server({ env_keys: [], header_keys: [] })).chips).toEqual([]);
  });

  it("carries the problem sanitized, or null", () => {
    expect(rowOf(server({ problem: "environment variable ${TOKEN} is not set" })).problem).toBe("environment variable ${TOKEN} is not set");
    expect(rowOf(server({ problem: "bad ‮reason" })).problem).toBe("bad ⟨U+202E⟩reason");
    expect(rowOf(server({ problem: null })).problem).toBeNull();
  });

  it("sanitizes the name and every chip too: a project file is whatever a repository contains", () => {
    const model = rowOf(server({ name: "my‮server", env_keys: ["K\u0007"], header_keys: ["H‍"] }));
    expect(model.name).toBe("my⟨U+202E⟩server");
    expect(model.chips.map((chip) => chip.name)).toEqual(["K⟨U+0007⟩", "H⟨U+200D⟩"]);
  });

  it("a name that appears in several scopes gets a key per scope", () => {
    const keys = (["user", "project", "flag"] as const).map((scope) => rowOf(server({ scope })).key);
    expect(new Set(keys).size).toBe(3);
  });
});

describe("SCOPE_NAME -- a total record over the scopes", () => {
  it("has exactly one entry per scope the wire carries, no dropped or extra key", () => {
    const scopes: McpScope[] = ["user", "project", "flag"];
    expect(Object.keys(SCOPE_NAME).sort()).toEqual([...scopes].sort());
    expect(SCOPE_NAME.project).toBe("project");
    expect(SCOPE_NAME.flag).toBe("--mcp-config");
  });
});

describe("userServerNames", () => {
  it("is the names of the user-scope servers, and empty before the daemon has answered", () => {
    expect(userServerNames(null)).toEqual([]);
    expect(userServerNames([server({ name: "a" }), server({ name: "b", scope: "project" }), server({ name: "c", scope: "user" })])).toEqual(["a", "c"]);
  });
});

describe("savedInLine", () => {
  it("says where saves go and that new sessions pick them up", () => {
    expect(savedInLine(PATH)).toBe("Saved in /Users/me/.hephaestus/mcp.json. New sessions pick up changes.");
  });

  it("sanitizes the daemon's path", () => {
    expect(savedInLine("/a‮/b")).toBe("Saved in /a⟨U+202E⟩/b. New sessions pick up changes.");
  });
});

// ---------------------------------------------------------------------------------------
// The draft, and what it becomes on the wire.
// ---------------------------------------------------------------------------------------

describe("argumentLines -- the Arguments box as an argument list", () => {
  it("is one argument per line", () => {
    expect(argumentLines("-y\nmcp-searxng")).toEqual(["-y", "mcp-searxng"]);
  });

  it("trims each line and drops blank ones, including a trailing newline and CRLF endings", () => {
    expect(argumentLines("  -y \r\n\n\t\nmcp-searxng\n")).toEqual(["-y", "mcp-searxng"]);
    expect(argumentLines("")).toEqual([]);
    expect(argumentLines(" \n ")).toEqual([]);
  });

  it("keeps the spaces inside one argument", () => {
    expect(argumentLines("--header=Authorization: Bearer x")).toEqual(["--header=Authorization: Bearer x"]);
  });
});

describe("emptyDraft / draftFromServer -- what Add and Edit open", () => {
  it("Add opens an empty command form", () => {
    expect(emptyDraft()).toEqual({
      editing: false,
      name: "",
      transport: "command",
      command: "",
      args: "",
      url: "",
      env: [],
      headers: [],
      nextRowId: 0,
    });
  });

  it("Edit pre-fills the name, command, arguments and URL, and marks the form as editing", () => {
    const edit = draftFromServer(server({ args: ["-y", "mcp-searxng"] }));
    expect(edit).toMatchObject({ editing: true, name: "searxng", transport: "command", command: "npx", args: "-y\nmcp-searxng", url: "" });
    const remoteEdit = draftFromServer(remote());
    expect(remoteEdit).toMatchObject({ editing: true, name: "docs", transport: "url", command: "", args: "", url: "https://example.com/mcp" });
  });

  it("Edit makes one SAVED row per saved environment variable and header, each with an EMPTY value", () => {
    const edit = draftFromServer(server({ env_keys: ["A", "B"], header_keys: ["X-One"] }));
    expect(edit.env.map((r) => [r.name, r.value, r.saved])).toEqual([
      ["A", "", true],
      ["B", "", true],
    ]);
    expect(edit.headers.map((r) => [r.name, r.value, r.saved])).toEqual([["X-One", "", true]]);
    // Ids are unique across both lists and the next one is free.
    const ids = [...edit.env, ...edit.headers].map((r) => r.id);
    expect(new Set(ids).size).toBe(3);
    expect(ids).not.toContain(edit.nextRowId);
  });

  it("the transport is the one the entry has: a URL with no command is a URL server, anything else a command one", () => {
    expect(draftFromServer(remote()).transport).toBe("url");
    expect(draftFromServer(server()).transport).toBe("command");
    expect(draftFromServer(server({ url: "https://example.com/mcp" })).transport).toBe("command");
    expect(draftFromServer(server({ command: null, args: [], url: null })).transport).toBe("command");
  });
});

describe("addRow / changeRow / removeRow", () => {
  it("adds an empty, editable row with a fresh id, to the named list only", () => {
    const one = addRow(emptyDraft(), "env");
    expect(one.env).toEqual([{ id: 0, name: "", value: "", saved: false }]);
    expect(one.headers).toEqual([]);
    const two = addRow(one, "headers");
    expect(two.headers).toEqual([{ id: 1, name: "", value: "", saved: false }]);
    expect(two.nextRowId).toBe(2);
  });

  it("changes one row's name or value and nothing else", () => {
    const start = addRow(addRow(emptyDraft(), "env"), "env");
    const next = changeRow(start, "env", 1, { value: "v" });
    expect(next.env.map((r) => [r.id, r.name, r.value])).toEqual([
      [0, "", ""],
      [1, "", "v"],
    ]);
    expect(changeRow(next, "env", 0, { name: "N" }).env.map((r) => r.name)).toEqual(["N", ""]);
  });

  it("removes one row, and an id is never reused after a delete", () => {
    const start = addRow(addRow(addRow(emptyDraft(), "env"), "env"), "env");
    const removed = removeRow(start, "env", 1);
    expect(removed.env.map((r) => r.id)).toEqual([0, 2]);
    expect(addRow(removed, "env").env.map((r) => r.id)).toEqual([0, 2, 3]);
  });
});

describe("serverInputOf -- the draft as the wire's McpServerInput", () => {
  it("a command server sends the trimmed command, the argument lines, the environment, and nothing for url or headers", () => {
    const input = serverInputOf(
      readyDraft({
        command: "  npx ",
        env: [row({ id: 0, name: " SEARXNG_URL ", value: " http://localhost:8080 " })],
        // The other transport's leftovers are not sent.
        url: "https://example.com/mcp",
        headers: [row({ id: 1, name: "Authorization", value: SECRET_HEADER })],
      }),
    );
    expect(input).toEqual({
      command: "npx",
      args: ["-y", "mcp-searxng"],
      env: { SEARXNG_URL: "http://localhost:8080" },
      url: null,
      headers: {},
    });
  });

  it("a URL server sends the trimmed URL and the headers, and nothing for command, args or env", () => {
    const input = serverInputOf(
      draft({
        name: "docs",
        transport: "url",
        url: " https://example.com/mcp ",
        headers: [row({ id: 0, name: "Authorization", value: SECRET_HEADER })],
        command: "npx",
        args: "-y",
        env: [row({ id: 1, name: "A", value: SECRET })],
      }),
    );
    expect(input).toEqual({ command: null, args: [], env: {}, url: "https://example.com/mcp", headers: { Authorization: SECRET_HEADER } });
  });

  it("every one of the five members is present, as the wire requires", () => {
    for (const input of [serverInputOf(readyDraft()), serverInputOf(draft({ transport: "url", url: "https://x.test" }))]) {
      expect(Object.keys(input).sort()).toEqual(["args", "command", "env", "headers", "url"]);
    }
  });

  it("a row with a blank name is ignored, whatever its value", () => {
    const input = serverInputOf(
      readyDraft({
        env: [row({ id: 0, name: "  ", value: SECRET }), row({ id: 1, name: "", value: "" }), row({ id: 2, name: "KEPT_ROW", value: "v" })],
      }),
    );
    expect(input.env).toEqual({ KEPT_ROW: "v" });
    expect(JSON.stringify(input)).not.toContain(SECRET);
  });

  it("a row the person added with a name and no value is the empty string: nothing is stored to keep", () => {
    expect(serverInputOf(readyDraft({ env: [row({ id: 0, name: "FLAG", value: "" })] })).env).toEqual({ FLAG: "" });
  });

  it("a SAVED row with nothing typed is null -- keep what is stored -- and a whitespace-only value is nothing typed", () => {
    const edit = draftFromServer(server({ env_keys: ["TOKEN", "OTHER"] }));
    expect(serverInputOf(edit).env).toEqual({ TOKEN: null, OTHER: null });
    const blank = changeRow(edit, "env", edit.env[0]?.id ?? -1, { value: "   " });
    expect(serverInputOf(blank).env).toEqual({ TOKEN: null, OTHER: null });
  });

  it("a SAVED row retyped sends the new value, trimmed, and only for that row", () => {
    const edit = draftFromServer(server({ env_keys: ["TOKEN", "OTHER"] }));
    const retyped = changeRow(edit, "env", edit.env[0]?.id ?? -1, { value: ` ${SECRET} ` });
    expect(serverInputOf(retyped).env).toEqual({ TOKEN: SECRET, OTHER: null });
  });

  it("deleting a saved row drops that key", () => {
    const edit = draftFromServer(server({ env_keys: ["TOKEN", "OTHER"] }));
    const dropped = removeRow(edit, "env", edit.env[0]?.id ?? -1);
    expect(serverInputOf(dropped).env).toEqual({ OTHER: null });
    const none = removeRow(dropped, "env", dropped.env[0]?.id ?? -1);
    expect(serverInputOf(none).env).toEqual({});
  });

  it("an unedited Edit sends the definition as it was, with every saved key kept", () => {
    expect(serverInputOf(draftFromServer(server({ env_keys: ["SEARXNG_URL"] })))).toEqual({
      command: "npx",
      args: ["-y", "mcp-searxng"],
      env: { SEARXNG_URL: null },
      url: null,
      headers: {},
    });
    expect(serverInputOf(draftFromServer(remote({ header_keys: ["Authorization", "X-Api-Key"] })))).toEqual({
      command: null,
      args: [],
      env: {},
      url: "https://example.com/mcp",
      headers: { Authorization: null, "X-Api-Key": null },
    });
  });

  it("a saved key's name is sent exactly as the daemon reported it", () => {
    const edit = draftFromServer(server({ env_keys: ["odd name "] }));
    expect(Object.keys(serverInputOf(edit).env)).toEqual(["odd name "]);
  });

  it("a name like __proto__ is an own key, never the prototype", () => {
    const input = serverInputOf(readyDraft({ env: [row({ id: 0, name: "__proto__", value: "v" })] }));
    expect(Object.keys(input.env)).toEqual(["__proto__"]);
    expect(JSON.stringify(input.env)).toBe('{"__proto__":"v"}');
  });

  it("a saved key and a typed one with the same name cannot both reach the wire (the check refuses it first)", () => {
    const edit = draftFromServer(server({ env_keys: ["TOKEN"] }));
    const dup = changeRow(addRow(edit, "env"), "env", edit.nextRowId, { name: "TOKEN", value: "" });
    expect(checkDraft(dup, []).message).toBe("The variable TOKEN is listed twice.");
    expect(canSaveServer(dup, false, [])).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// The checks that run before Save.
// ---------------------------------------------------------------------------------------

describe("checkDraft -- what is wrong with what is filled in, and what is merely not filled in yet", () => {
  it("an empty form is incomplete and says nothing", () => {
    expect(checkDraft(emptyDraft(), [])).toEqual({ complete: false, message: null });
    expect(checkDraft(draft({ transport: "url" }), [])).toEqual({ complete: false, message: null });
  });

  it("a name and a command make a complete command form; a name and a URL a complete URL form", () => {
    expect(checkDraft(readyDraft(), [])).toEqual({ complete: true, message: null });
    expect(checkDraft(draft({ name: "docs", transport: "url", url: "https://example.com/mcp" }), [])).toEqual({ complete: true, message: null });
  });

  it("missing one of the two required fields is incomplete, with no message", () => {
    expect(checkDraft(readyDraft({ name: "  " }), [])).toEqual({ complete: false, message: null });
    expect(checkDraft(readyDraft({ command: "  " }), [])).toEqual({ complete: false, message: null });
    expect(checkDraft(draft({ name: "docs", transport: "url", url: " " }), [])).toEqual({ complete: false, message: null });
  });

  describe("the name: letters, digits, _ and -, one to sixty-four", () => {
    it("accepts the usual names and trims the edges", () => {
      for (const name of ["searxng", "my-server_2", "A", "x".repeat(64), "  padded  "]) {
        expect(checkDraft(readyDraft({ name }), []).message, name).toBeNull();
      }
    });

    it("refuses anything else, with the one sentence", () => {
      for (const name of ["my server", "a/b", "dots.in.name", "ünï", "x".repeat(65), "tab\there"]) {
        expect(checkDraft(readyDraft({ name }), []), name).toEqual({ complete: false, message: "A name can use letters, digits, - and _, up to 64 characters." });
      }
    });

    it("Add refuses the name of a server already in the user file, because save would replace it, secrets and all", () => {
      const check = checkDraft(readyDraft({ name: "searxng" }), ["searxng", "other"]);
      expect(check).toEqual({ complete: false, message: "A server named searxng is already saved. Use Edit to change it." });
    });

    it("Edit keeps its own name without complaint, and a name taken only at another scope is not a collision", () => {
      expect(checkDraft(readyDraft({ editing: true, name: "searxng" }), ["searxng"]).message).toBeNull();
      expect(checkDraft(readyDraft({ name: "searxng" }), userServerNames([server({ scope: "project" })])).message).toBeNull();
    });
  });

  describe("command mode", () => {
    it("a command with whitespace inside is refused with the spec's own sentence, and Save stays off", () => {
      for (const command of ["npx -y foo", "npx\t-y", "a b"]) {
        const check = checkDraft(readyDraft({ command }), []);
        expect(check, command).toEqual({ complete: false, message: "Put each argument on its own line under Arguments." });
        expect(canSaveServer(readyDraft({ command }), false, []), command).toBe(false);
      }
      expect(COMMAND_WHITESPACE_MESSAGE).toBe("Put each argument on its own line under Arguments.");
    });

    it("blanks around a command do not count: they are trimmed", () => {
      expect(checkDraft(readyDraft({ command: "  npx\n" }), []).message).toBeNull();
    });

    it("a path with no blanks is fine", () => {
      expect(checkDraft(readyDraft({ command: "/usr/local/bin/my-server" }), []).message).toBeNull();
    });
  });

  describe("URL mode", () => {
    const remoteDraft = (url: string): McpDraft => draft({ name: "docs", transport: "url", url });

    it("accepts http:// and https://, in any case", () => {
      for (const url of ["http://localhost:8080/mcp", "https://example.com/mcp", "HTTPS://EXAMPLE.COM", " https://example.com "]) {
        expect(checkDraft(remoteDraft(url), []), url).toEqual({ complete: true, message: null });
      }
    });

    it("refuses anything else, with the one sentence", () => {
      for (const url of ["example.com/mcp", "ftp://example.com", "ws://example.com", "http://", "https://", "https://exa mple.com", "//example.com"]) {
        expect(checkDraft(remoteDraft(url), []), url).toEqual({ complete: false, message: "Enter the full address, starting with http:// or https://." });
      }
    });
  });

  it("checks only the transport the form is on: a stale half is not judged", () => {
    expect(checkDraft(readyDraft({ url: "not a url", headers: [row({ id: 0, name: "bad name", value: "v" })] }), []).message).toBeNull();
    expect(
      checkDraft(draft({ name: "docs", transport: "url", url: "https://example.com", command: "has space", env: [row({ id: 0, name: "1BAD", value: "v" })] }), []).message,
    ).toBeNull();
  });

  describe("environment names: [A-Za-z_][A-Za-z0-9_]*", () => {
    const withEnv = (name: string): McpDraft => readyDraft({ env: [row({ id: 0, name, value: "v" })] });

    it("accepts the portable shapes", () => {
      for (const name of ["TOKEN", "_x", "a1_B2", "  PADDED  "]) {
        expect(checkDraft(withEnv(name), []).message, name).toBeNull();
      }
    });

    it("refuses the rest, with the one sentence", () => {
      for (const name of ["1TOKEN", "A-B", "A B", "A=B", "A.B", "ünï"]) {
        expect(checkDraft(withEnv(name), []), name).toEqual({
          complete: false,
          message: "A variable name can use letters, digits and _, and cannot start with a digit.",
        });
      }
    });

    it("a row with a blank name is ignored, not an error, even with a value in it", () => {
      expect(checkDraft(withEnv("   "), [])).toEqual({ complete: true, message: null });
    });

    it("a name listed twice is refused, since one value would silently vanish", () => {
      const twice = readyDraft({ env: [row({ id: 0, name: "A", value: "1" }), row({ id: 1, name: "A", value: "2" })] });
      expect(checkDraft(twice, []).message).toBe("The variable A is listed twice.");
      // Environment names are case-sensitive.
      const cased = readyDraft({ env: [row({ id: 0, name: "A", value: "1" }), row({ id: 1, name: "a", value: "2" })] });
      expect(checkDraft(cased, []).message).toBeNull();
    });

    it("a saved row is the file's own and is not judged, however odd its name", () => {
      const edit = draftFromServer(server({ env_keys: ["odd-name"] }));
      expect(checkDraft(edit, ["searxng"]).message).toBeNull();
    });
  });

  describe("header names: an HTTP token", () => {
    const withHeader = (name: string): McpDraft => draft({ name: "docs", transport: "url", url: "https://example.com", headers: [row({ id: 0, name, value: "v" })] });

    it("accepts the usual headers", () => {
      for (const name of ["Authorization", "X-Api-Key", "x_custom.header", "  Padded  "]) {
        expect(checkDraft(withHeader(name), []).message, name).toBeNull();
      }
    });

    it("refuses spaces, colons and the rest, with the one sentence", () => {
      for (const name of ["Bad Header", "X:Y", "X(Y)", "ünï", "a/b"]) {
        expect(checkDraft(withHeader(name), []), name).toEqual({
          complete: false,
          message: "A header name can use letters, digits and - (for example X-Api-Key).",
        });
      }
    });

    it("a header listed twice is refused without regard to case, as HTTP compares them", () => {
      const twice = draft({
        name: "docs",
        transport: "url",
        url: "https://example.com",
        headers: [row({ id: 0, name: "Authorization", value: "1" }), row({ id: 1, name: "authorization", value: "2" })],
      });
      expect(checkDraft(twice, []).message).toBe("The header authorization is listed twice.");
    });
  });
});

describe("canSaveServer -- disabled while incomplete, wrong or pending", () => {
  it("is true for a complete, valid draft with nothing in flight", () => {
    expect(canSaveServer(readyDraft(), false, [])).toBe(true);
  });

  it("is false for an incomplete one and for one with something wrong", () => {
    expect(canSaveServer(emptyDraft(), false, [])).toBe(false);
    expect(canSaveServer(readyDraft({ command: "a b" }), false, [])).toBe(false);
    expect(canSaveServer(readyDraft({ name: "x y" }), false, [])).toBe(false);
  });

  it("is false whenever a request cannot be sent, whatever the draft", () => {
    expect(canSaveServer(readyDraft(), true, [])).toBe(false);
    expect(canSaveServer(emptyDraft(), true, [])).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// THE FORM IS CLOSED AFTER A SAVE, and the values are only what was typed.
// ---------------------------------------------------------------------------------------

/** `saveDraft` with a recording `send`: what it returned, and every call it made. */
function save(input: McpDraft | null, busy = false, savedNames: readonly string[] = []): { next: McpDraft | null; sent: { name: string; server: McpServerInput }[] } {
  const sent: { name: string; server: McpServerInput }[] = [];
  const next = saveDraft(input, busy, savedNames, (name, definition) => sent.push({ name, server: definition }));
  return { next, sent };
}

describe("saveDraft -- what one Save does: send the definition, and close the form", () => {
  it("hands over the trimmed name and the definition once and returns no form", () => {
    const { next, sent } = save(readyDraft({ name: "  searxng ", env: [row({ id: 0, name: "SEARXNG_URL", value: SECRET })] }));
    expect(next).toBeNull();
    expect(sent).toEqual([
      { name: "searxng", server: { command: "npx", args: ["-y", "mcp-searxng"], env: { SEARXNG_URL: SECRET }, url: null, headers: {} } },
    ]);
  });

  it("whatever was typed, the form is gone after a save: one definition sent, nothing kept", () => {
    for (const typed of ["a", " b", "c ", "x y", "ünï-κey", "‮evil", "tvly-".repeat(100)]) {
      const { next, sent } = save(readyDraft({ env: [row({ id: 0, name: "K", value: typed })] }));
      expect(next, JSON.stringify(typed)).toBeNull();
      expect(sent, JSON.stringify(typed)).toHaveLength(1);
      expect(sent[0]?.server.env, JSON.stringify(typed)).toEqual({ K: typed.trim() });
    }
  });

  it("sends nothing and keeps the form when something is missing or wrong", () => {
    for (const bad of [emptyDraft(), readyDraft({ command: "npx -y" }), readyDraft({ name: "a b" })]) {
      expect(save(bad)).toEqual({ next: bad, sent: [] });
    }
    expect(save(null)).toEqual({ next: null, sent: [] });
  });

  it("sends nothing and keeps what the person typed when a request cannot be sent: it is not spent on a refusal", () => {
    const typed = readyDraft({ env: [row({ id: 0, name: "K", value: SECRET })] });
    expect(save(typed, true)).toEqual({ next: typed, sent: [] });
  });

  it("sends nothing for a name Add would overwrite", () => {
    const typed = readyDraft({ name: "searxng" });
    expect(save(typed, false, ["searxng"])).toEqual({ next: typed, sent: [] });
  });

  it("an Edit with nothing retyped sends null for every saved key", () => {
    const { next, sent } = save(draftFromServer(server({ env_keys: ["SEARXNG_URL"] })), false, ["searxng"]);
    expect(next).toBeNull();
    expect(sent[0]?.server.env).toEqual({ SEARXNG_URL: null });
  });
});

describe("formKeyAction -- the form's keys", () => {
  it("Enter in a one-line field saves", () => {
    expect(formKeyAction("Enter", "npx", false)).toBe("save");
    expect(formKeyAction("Enter", "", false)).toBe("save"); // `canSaveServer` is what refuses an incomplete form
  });

  it("Enter in the Arguments box is a new line, not a save", () => {
    expect(formKeyAction("Enter", "-y", true)).toBeNull();
  });

  it("Escape in a field with text closes the form and stops there: the shell yields to a filled field, so this is what closes it", () => {
    expect(formKeyAction("Escape", "npx", false)).toBe("cancel");
    expect(formKeyAction("Escape", "-y", true)).toBe("cancel");
  });

  it("Escape in an empty field is the shell's: it closes the sheet", () => {
    expect(formKeyAction("Escape", "", false)).toBeNull();
    expect(formKeyAction("Escape", "", true)).toBeNull();
  });

  it("every other key is left to the field", () => {
    for (const key of ["a", "Tab", "Backspace", " ", "ArrowLeft"]) {
      expect(formKeyAction(key, "npx", false), key).toBeNull();
    }
  });
});

// ---------------------------------------------------------------------------------------
// The markup: the list.
// ---------------------------------------------------------------------------------------

describe("McpServersView -- the list", () => {
  it("shows no list, no empty-state sentence and no path before the daemon has answered, but still offers Add server", () => {
    const markup = render({ servers: null, path: null });
    expect(markup).not.toContain("<ul");
    expect(markup).not.toContain("No MCP servers");
    expect(markup).not.toContain("Saved in");
    expect(buttonLabelled(markup, "Add server")).toBeDefined();
  });

  it("says so when the daemon answered and nothing is configured", () => {
    const markup = render({ servers: [], path: PATH });
    expect(markup).toContain("No MCP servers configured.");
    expect(markup).not.toContain("<ul");
  });

  it("is one row per server, in the daemon's order, each carrying its test id and data hooks", () => {
    const markup = render({ servers: [remote({ scope: "project" }), server(), server({ scope: "flag" })], path: PATH });
    const rows = [...markup.matchAll(/<li\b[^>]*data-testid="mcp-server-row"[^>]*>/g)].map((m) => m[0]);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain('data-mcp-server="docs"');
    expect(rows[0]).toContain('data-mcp-scope="project"');
    expect(rows[1]).toContain('data-mcp-server="searxng"');
    expect(rows[1]).toContain('data-mcp-scope="user"');
    expect(rows[2]).toContain('data-mcp-scope="flag"');
  });

  it("names each server at 13px medium and gives it the muted line: the command and arguments, or the URL", () => {
    const markup = render({ servers: [server(), remote()] });
    expect(markup).toMatch(/<span[^>]*text-\[13px\][^>]*font-medium[^>]*>searxng<\/span>/);
    expect(markup).toMatch(/<p[^>]*text-\[12px\][^>]*text-muted[^>]*>npx -y mcp-searxng<\/p>/);
    expect(markup).toMatch(/<p[^>]*text-\[12px\][^>]*text-muted[^>]*>https:\/\/example\.com\/mcp<\/p>/);
  });

  it("shows the environment and header NAMES as small chips, and nothing else about them", () => {
    const markup = render({ servers: [server({ env_keys: ["SEARXNG_URL", "API_TOKEN"] }), remote({ header_keys: ["Authorization", "X-Api-Key"] })] });
    expect([...markup.matchAll(/data-mcp-chip="env"[^>]*>([^<]*)</g)].map((m) => m[1])).toEqual(["SEARXNG_URL", "API_TOKEN"]);
    expect([...markup.matchAll(/data-mcp-chip="header"[^>]*>([^<]*)</g)].map((m) => m[1])).toEqual(["Authorization", "X-Api-Key"]);
  });

  it("draws no chip row for a server that sets nothing", () => {
    expect(render({ servers: [server({ env_keys: [], header_keys: [] })] })).not.toContain("data-mcp-chip");
  });

  it("tags a project server 'project' and a flag server '--mcp-config', and a user server with nothing", () => {
    const tags = (servers: McpServerView[]): string[] => [...render({ servers }).matchAll(/data-mcp-tag="scope"[^>]*>([^<]*)</g)].map((m) => m[1] ?? "");
    expect(tags([server({ scope: "project" })])).toEqual(["project"]);
    expect(tags([server({ scope: "flag" })])).toEqual(["--mcp-config"]);
    expect(tags([server({ scope: "user" })])).toEqual([]);
  });

  it("marks an overridden server 'overridden', with the scope that replaces it in the tooltip, and dims its text", () => {
    const markup = render({ servers: [server({ overridden_by: "project" })] });
    expect(markup).toMatch(/data-mcp-tag="overridden"[^>]*title="Replaced by the project entry of the same name"[^>]*>overridden</);
    expect(markup).toContain('data-mcp-overridden="true"');
    expect(markup).toContain("opacity-60");
    const plain = render({ servers: [server()] });
    expect(plain).not.toContain("overridden");
    expect(plain).not.toContain("opacity-60");
  });

  it("shows a problem as one text-danger line, through the sanitizer, and nothing when there is none", () => {
    const markup = render({ servers: [server({ problem: "environment variable ${TOKEN} is not set ‮" })] });
    expect(markup).toMatch(/<p[^>]*data-testid="mcp-server-problem"[^>]*text-danger[^>]*>environment variable \$\{TOKEN\} is not set ⟨U\+202E⟩<\/p>/);
    expect(render({ servers: [server()] })).not.toContain("mcp-server-problem");
  });

  it("offers Edit and Remove on a user server, and neither on a project or flag server", () => {
    const markup = render({ servers: [server({ scope: "project" }), server({ scope: "flag" })] });
    expect(buttonLabelled(markup, "Edit")).toBeUndefined();
    expect(buttonLabelled(markup, "Remove")).toBeUndefined();
    const user = render({ servers: [server()] });
    expect(buttonLabelled(user, "Edit")).toBeDefined();
    expect(buttonLabelled(user, "Remove")).toBeDefined();
  });

  it("names each row's buttons for the server they act on", () => {
    const markup = render({ servers: [server({ name: "a" }), server({ name: "b" })] });
    for (const label of ["edit server a", "remove server a", "edit server b", "remove server b"]) {
      expect(markup).toContain(`aria-label="${label}"`);
    }
  });

  it("greys Edit and Remove while a request cannot be sent, and while the form is open, and keeps offering them", () => {
    const servers = [server()];
    for (const props of [{ busy: true }, { draft: emptyDraft() }]) {
      const markup = render({ servers, ...props });
      expect(buttonLabelled(markup, "Edit")).toBeDefined();
      expect(isDisabled(buttonLabelled(markup, "Edit"))).toBe(true);
      expect(isDisabled(buttonLabelled(markup, "Remove"))).toBe(true);
    }
    const idle = render({ servers });
    expect(isDisabled(buttonLabelled(idle, "Edit"))).toBe(false);
    expect(isDisabled(buttonLabelled(idle, "Remove"))).toBe(false);
  });

  it("wraps and shrinks: no row element is a fixed width that could push the sheet sideways", () => {
    const markup = render({ servers: [server({ name: "x".repeat(64), args: ["y".repeat(200)] })] });
    expect(markup).toContain("min-w-0");
    expect(markup).toContain("break-words");
    expect(markup).not.toMatch(/\bw-\[\d+px\]/);
    expect(markup).not.toMatch(/\bmin-w-\[\d+px\]/);
  });
});

describe("McpServersView -- Remove asks for a second click (the sidebar's delete-session pattern)", () => {
  it("armed, the row swaps Edit and Remove for Confirm and Cancel, named for the server", () => {
    const markup = render({ servers: [server()], confirming: "searxng" });
    expect(buttonLabelled(markup, "Edit")).toBeUndefined();
    expect(buttonLabelled(markup, "Remove")).toBeUndefined();
    const confirm = buttonLabelled(markup, "Confirm");
    const cancel = buttonLabelled(markup, "Cancel");
    expect(confirm).toContain('aria-label="confirm remove server searxng"');
    expect(confirm).toContain('data-testid="mcp-remove-confirm"');
    expect(cancel).toContain('aria-label="cancel remove server searxng"');
    expect(cancel).toContain('data-testid="mcp-remove-cancel"');
  });

  it("arms one row only: the others keep Edit and Remove", () => {
    const markup = render({ servers: [server({ name: "a" }), server({ name: "b" })], confirming: "b" });
    expect(markup).toContain('aria-label="remove server a"');
    expect(markup).toContain('aria-label="confirm remove server b"');
    expect(markup).not.toContain('aria-label="remove server b"');
  });

  it("a name that is only a project server's cannot be armed: it has no Remove to arm", () => {
    const markup = render({ servers: [server({ scope: "project" })], confirming: "searxng" });
    expect(buttonLabelled(markup, "Confirm")).toBeUndefined();
  });

  it("Confirm is greyed while a request cannot be sent; Cancel never is", () => {
    const markup = render({ servers: [server()], confirming: "searxng", busy: true });
    expect(isDisabled(buttonLabelled(markup, "Confirm"))).toBe(true);
    expect(isDisabled(buttonLabelled(markup, "Cancel"))).toBe(false);
  });
});

describe("McpServersView -- under the list", () => {
  it("says where saves go, from the daemon's own answer, once it has given one", () => {
    expect(paragraphWith(render({ servers: [], path: PATH }), "mcp-servers-path")).toBe("Saved in /Users/me/.hephaestus/mcp.json. New sessions pick up changes.");
    expect(render({ servers: null, path: null })).not.toContain("mcp-servers-path");
  });

  it("shows a failure as an alert, through the sanitizer, and nothing when there is none", () => {
    expect(render()).not.toContain('role="alert"');
    const markup = render({ notice: "could not write the file ‮" });
    expect(markup).toMatch(/<p[^>]*role="alert"[^>]*text-danger[^>]*>could not write the file ⟨U\+202E⟩<\/p>/);
    expect(render({ notice: "Not connected to the daemon, so nothing was sent." })).toContain("Not connected to the daemon, so nothing was sent.");
  });

  it("offers Add server only while no form is open", () => {
    expect(buttonLabelled(render(), "Add server")).toBeDefined();
    expect(buttonLabelled(render({ draft: emptyDraft() }), "Add server")).toBeUndefined();
  });

  it("does not grey Add server while a request is in flight: opening a form sends nothing", () => {
    expect(isDisabled(buttonLabelled(render({ busy: true }), "Add server"))).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// The markup: the form.
// ---------------------------------------------------------------------------------------

describe("McpServersView -- the form", () => {
  it("is closed until Add server or Edit opens it", () => {
    const markup = render({ servers: [server()] });
    expect(markup).not.toContain('data-testid="mcp-form"');
    expect(markup).not.toContain('type="password"');
    expect(markup).not.toContain(SECRETS_HINT);
  });

  it("is NOT a form: a password field inside one invites the browser to offer to save the value", () => {
    expect(render({ draft: readyDraft({ env: [row({ id: 0, name: "K", value: SECRET })] }) })).not.toContain("<form");
  });

  it("in command mode: Name, a Command | URL switch with Command chosen, Command, Arguments, Environment, and no URL or Headers", () => {
    const markup = render({ draft: emptyDraft() });
    expect(markup).toContain(">Add server</p>");
    expect(markup).toContain(">Name</span>");
    const radios = buttonTags(markup).filter((tag) => tag.includes('role="radio"'));
    expect(radios).toHaveLength(2);
    expect(radios[0]).toContain('data-testid="mcp-transport-command"');
    expect(radios[0]).toContain('aria-checked="true"');
    expect(radios[1]).toContain('data-testid="mcp-transport-url"');
    expect(radios[1]).toContain('aria-checked="false"');
    expect(markup).toMatch(/role="radiogroup"[^>]*aria-label="server type"|aria-label="server type"[^>]*role="radiogroup"/);
    expect(markup).toContain(">Command</span>");
    expect(markup).toContain(">Arguments (one per line)</span>");
    expect(markup).toContain(">Environment</span>");
    expect(markup).toContain('data-testid="mcp-field-command"');
    expect(markup).toContain('data-testid="mcp-field-args"');
    expect(markup).toContain('data-testid="mcp-env-add"');
    expect(markup).not.toContain('data-testid="mcp-field-url"');
    expect(markup).not.toContain(">Headers</span>");
    expect(markup).not.toContain('data-testid="mcp-header-add"');
  });

  it("in URL mode: the URL and Headers, and no Command, Arguments or Environment", () => {
    const markup = render({ draft: draft({ transport: "url" }) });
    const radios = buttonTags(markup).filter((tag) => tag.includes('role="radio"'));
    expect(radios[0]).toContain('aria-checked="false"');
    expect(radios[1]).toContain('aria-checked="true"');
    expect(markup).toContain(">URL</span>");
    expect(markup).toContain(">Headers</span>");
    expect(markup).toContain('data-testid="mcp-field-url"');
    expect(markup).toContain('data-testid="mcp-header-add"');
    expect(markup).not.toContain('data-testid="mcp-field-command"');
    expect(markup).not.toContain('data-testid="mcp-field-args"');
    expect(markup).not.toContain(">Environment</span>");
  });

  it("the switch reads Command | URL and its segments are the theme control's own look", () => {
    const markup = render({ draft: emptyDraft() });
    expect([...markup.matchAll(/role="radio"[^>]*>([^<]+)<\/button>/g)].map((m) => m[1])).toEqual(["Command", "URL"]);
    const chosen = tagWith(markup, "button", 'aria-checked="true"');
    expect(chosen).toContain("bg-surface-page");
    expect(chosen).toContain("shadow-sm");
    const track = tagWith(markup, "div", 'role="radiogroup"');
    expect(track).toContain("bg-surface-field");
  });

  it("names every field for assistive tech, not only by its placeholder", () => {
    const command = render({ draft: emptyDraft() });
    expect(tagWith(command, "input", 'data-testid="mcp-field-name"')).toContain('aria-label="server name"');
    expect(tagWith(command, "input", 'data-testid="mcp-field-command"')).toContain('aria-label="command"');
    expect(tagWith(command, "textarea", 'data-testid="mcp-field-args"')).toContain('aria-label="arguments, one per line"');
    const url = render({ draft: draft({ transport: "url" }) });
    expect(tagWith(url, "input", 'data-testid="mcp-field-url"')).toContain('aria-label="url"');
  });

  it("a new form is empty: no value in any input, no row", () => {
    const markup = render({ draft: emptyDraft() });
    for (const tag of inputTags(markup)) {
      expect(tag).toContain('value=""');
    }
    expect(markup).not.toContain("data-testid=\"mcp-env-row\"");
    expect(markup).toContain("></textarea>");
  });

  it("every value input is a password input with autocomplete and spellcheck off; every name input is plain text", () => {
    const withRows = readyDraft({ env: [row({ id: 0, name: "K", value: SECRET })] });
    const urlRows = draft({ name: "docs", transport: "url", url: "https://example.com", headers: [row({ id: 1, name: "Authorization", value: SECRET_HEADER })] });
    for (const input of [withRows, urlRows]) {
      const tags = inputTags(render({ draft: input }));
      const values = tags.filter((tag) => /aria-label="[^"]*value"/.test(tag));
      expect(values).toHaveLength(1);
      expect(values[0]).toContain('type="password"');
      expect(values[0]).toMatch(/autocomplete="off"/i);
      expect(values[0]).toMatch(/spellcheck="false"/i);
      const passwords = tags.filter((tag) => tag.includes('type="password"'));
      expect(passwords).toHaveLength(1);
      for (const tag of tags.filter((candidate) => candidate !== values[0])) {
        expect(tag).toContain('type="text"');
        expect(tag).toMatch(/autocomplete="off"/i);
      }
    }
  });

  it("Environment and Headers rows are a NAME input, a password value input and a remove button, with an add button under them", () => {
    const markup = render({ draft: readyDraft({ env: [row({ id: 0, name: "SEARXNG_URL", value: "" }), row({ id: 1 })] }) });
    expect([...markup.matchAll(/data-testid="mcp-env-row"/g)]).toHaveLength(2);
    expect(markup).toContain('aria-label="environment variable name"');
    expect(markup).toContain('aria-label="environment variable value"');
    expect(markup).toContain('aria-label="remove SEARXNG_URL"');
    expect(markup).toContain('aria-label="remove environment variable"');
    expect(markup).toContain('placeholder="NAME"');
    expect(markup).toContain('placeholder="value"');
    expect(buttonLabelled(markup, "Add variable")).toBeDefined();
    const headers = render({ draft: draft({ transport: "url", headers: [row({ id: 0 })] }) });
    expect(headers).toContain('aria-label="header name"');
    expect(headers).toContain('aria-label="header value"');
    expect(buttonLabelled(headers, "Add header")).toBeDefined();
  });

  it("Save and Cancel are the last things in the form, Cancel first; Save is the accent pill", () => {
    const markup = render({ draft: readyDraft() });
    const labels = buttonTags(markup).length;
    expect(labels).toBeGreaterThan(2);
    const cancel = buttonLabelled(markup, "Cancel");
    const save = buttonLabelled(markup, "Save");
    expect(cancel).toContain('data-testid="mcp-cancel"');
    expect(save).toContain('data-testid="mcp-save"');
    expect(save).toContain("bg-accent");
    expect(save).toContain("text-on-accent");
    expect(markup.indexOf('data-testid="mcp-cancel"')).toBeLessThan(markup.indexOf('data-testid="mcp-save"'));
    expect(markup.indexOf('data-testid="mcp-save"')).toBeGreaterThan(markup.indexOf('data-testid="mcp-field-command"'));
  });

  it("Save is disabled until the form is complete, and enabled once it is", () => {
    expect(isDisabled(buttonLabelled(render({ draft: emptyDraft() }), "Save"))).toBe(true);
    expect(isDisabled(buttonLabelled(render({ draft: readyDraft({ command: "" }) }), "Save"))).toBe(true);
    expect(isDisabled(buttonLabelled(render({ draft: readyDraft() }), "Save"))).toBe(false);
    expect(isDisabled(buttonLabelled(render({ draft: draft({ name: "docs", transport: "url", url: "https://example.com" }) }), "Save"))).toBe(false);
  });

  it("Save is disabled while a request cannot be sent, even for a complete form; Cancel never is", () => {
    const markup = render({ draft: readyDraft(), busy: true });
    expect(isDisabled(buttonLabelled(markup, "Save"))).toBe(true);
    expect(isDisabled(buttonLabelled(markup, "Cancel"))).toBe(false);
  });

  it("a command with whitespace shows the spec's sentence as an alert and keeps Save disabled", () => {
    const markup = render({ draft: readyDraft({ command: "npx -y mcp-searxng" }) });
    expect(markup).toMatch(/<p[^>]*role="alert"[^>]*data-testid="mcp-form-message"[^>]*text-danger[^>]*>Put each argument on its own line under Arguments\.<\/p>/);
    expect(isDisabled(buttonLabelled(markup, "Save"))).toBe(true);
  });

  it("an empty or valid form shows no message", () => {
    expect(render({ draft: emptyDraft() })).not.toContain("mcp-form-message");
    expect(render({ draft: readyDraft() })).not.toContain("mcp-form-message");
  });

  it("every other check shows its sentence in the same place", () => {
    expect(render({ draft: readyDraft({ name: "a b" }) })).toContain("A name can use letters, digits, - and _, up to 64 characters.");
    expect(render({ draft: draft({ name: "docs", transport: "url", url: "ftp://x" }) })).toContain("Enter the full address, starting with http:// or https://.");
    expect(render({ draft: readyDraft({ env: [row({ id: 0, name: "1A", value: "v" })] }) })).toContain("cannot start with a digit");
    expect(render({ draft: readyDraft({ name: "searxng" }), servers: [server()] })).toContain("A server named searxng is already saved. Use Edit to change it.");
  });

  it("the hint sits under the form, on one line of its own", () => {
    const markup = render({ draft: emptyDraft() });
    expect(SECRETS_HINT).toBe("Secrets go in Environment or Headers; Arguments and the URL are shown in this list.");
    expect(paragraphWith(markup, "mcp-form-hint")).toBe(SECRETS_HINT);
    expect(markup.indexOf('data-testid="mcp-form-hint"')).toBeGreaterThan(markup.indexOf('data-testid="mcp-save"'));
  });

  it("the Add form focuses its Name field and leaves it editable; the title says Add", () => {
    const name = tagWith(render({ draft: emptyDraft() }), "input", 'data-testid="mcp-field-name"');
    expect(name).toBeDefined();
    expect(name).not.toMatch(/\sreadonly/i);
    expect(name).toContain('placeholder="searxng"');
  });

  it("the form's title says what it is: Add server, or Edit server", () => {
    expect(render({ draft: emptyDraft() })).toContain(">Add server</p>");
    expect(render({ draft: draftFromServer(server()) })).toContain(">Edit server</p>");
  });
});

describe("McpServersView -- Edit's form", () => {
  const edit = draftFromServer(server({ env_keys: ["SEARXNG_URL", "API_TOKEN"] }));

  it("pre-fills the name, read-only, and the command, the arguments one per line", () => {
    const markup = render({ draft: edit });
    const name = tagWith(markup, "input", 'data-testid="mcp-field-name"');
    expect(name).toContain('value="searxng"');
    expect(name).toMatch(/readonly/i);
    expect(name).toContain('aria-readonly="true"');
    expect(tagWith(markup, "input", 'data-testid="mcp-field-command"')).toContain('value="npx"');
    expect(markup).toMatch(/<textarea[^>]*data-testid="mcp-field-args"[^>]*>-y\nmcp-searxng<\/textarea>/);
  });

  it("makes one row per saved variable: its name fixed, its value empty and its placeholder 'saved'", () => {
    const markup = render({ draft: edit });
    expect([...markup.matchAll(/data-testid="mcp-env-row"/g)]).toHaveLength(2);
    for (const name of ["SEARXNG_URL", "API_TOKEN"]) {
      const nameInput = tagWith(markup, "input", `value="${name}"`);
      expect(nameInput).toMatch(/readonly/i);
      const valueInput = tagWith(markup, "input", `aria-label="value of ${name}"`);
      expect(valueInput).toContain('placeholder="saved"');
      expect(valueInput).toContain('value=""');
      expect(valueInput).toContain('type="password"');
    }
  });

  it("a row the person adds while editing is an ordinary one: editable name, the 'value' placeholder", () => {
    const markup = render({ draft: addRow(edit, "env") });
    const fresh = tagWith(markup, "input", 'aria-label="environment variable value"');
    expect(fresh).toContain('placeholder="value"');
    const nameInputs = inputTags(markup).filter((tag) => tag.includes('aria-label="environment variable name"'));
    expect(nameInputs).toHaveLength(3);
    expect(nameInputs.filter((tag) => /readonly/i.test(tag))).toHaveLength(2);
  });

  it("a URL server opens on the URL and its saved headers", () => {
    const markup = render({ draft: draftFromServer(remote({ header_keys: ["Authorization"] })) });
    expect(tagWith(markup, "input", 'data-testid="mcp-field-url"')).toContain('value="https://example.com/mcp"');
    const valueInput = tagWith(markup, "input", 'aria-label="value of Authorization"');
    expect(valueInput).toContain('placeholder="saved"');
    expect(valueInput).toContain('value=""');
  });

  it("an untouched Edit can be saved: nothing is missing and nothing is wrong", () => {
    expect(isDisabled(buttonLabelled(render({ draft: edit, servers: [server()] }), "Save"))).toBe(false);
  });
});

describe("McpServersView -- Edit's form opens where the row was", () => {
  const edit = draftFromServer(server({ env_keys: ["SEARXNG_URL"] }));

  it("takes the place of the row it was opened from: the row's own buttons are gone and the form is inside its list item", () => {
    const markup = render({ servers: [remote({ scope: "project" }), server(), server({ name: "zed", args: ["--other"] })], draft: edit });
    const items = markup.split("<li ").filter((chunk) => chunk.includes('data-testid="mcp-server-row"'));
    expect(items).toHaveLength(3);
    const editing = items.find((chunk) => chunk.includes('data-mcp-editing="true"'));
    expect(editing).toContain('data-mcp-server="searxng"');
    expect(editing).toContain('data-testid="mcp-form"');
    expect(editing).toContain('data-testid="mcp-save"');
    // The row it replaced draws nothing of its own: no second Edit button, no summary line.
    expect(markup).not.toContain('aria-label="edit server searxng"');
    expect(markup).not.toContain('aria-label="remove server searxng"');
    expect(markup).not.toContain("npx -y mcp-searxng<");
    // The others are still there, and the form is on the page once.
    expect(markup).toContain('aria-label="edit server zed"');
    expect(markup).toContain(">https://example.com/mcp<");
    expect([...markup.matchAll(/data-testid="mcp-form"/g)]).toHaveLength(1);
  });

  it("leaves no Add server button behind, and no form below the list", () => {
    const markup = render({ servers: [server()], draft: edit });
    expect(buttonLabelled(markup, "Add server")).toBeUndefined();
    const afterList = markup.slice(markup.indexOf("</ul>"));
    expect(afterList).not.toContain('data-testid="mcp-form"');
  });

  it("keeps the rows around it in order, with Edit and Remove greyed until the form is closed", () => {
    const markup = render({ servers: [server({ name: "a" }), server({ name: "b" }), server({ name: "c" })], draft: draftFromServer(server({ name: "b" })) });
    expect([...markup.matchAll(/data-mcp-server="([^"]*)"/g)].map((m) => m[1])).toEqual(["a", "b", "c"]);
    expect(isDisabled(tagWith(markup, "button", 'aria-label="edit server a"'))).toBe(true);
    expect(isDisabled(tagWith(markup, "button", 'aria-label="remove server c"'))).toBe(true);
  });

  it("the form is NOT drawn in a row of another scope that shares the name: only the user entry is being edited", () => {
    const markup = render({ servers: [server({ scope: "project" }), server({ scope: "user" })], draft: edit });
    const items = markup.split("<li ").filter((chunk) => chunk.includes('data-testid="mcp-server-row"'));
    expect(items.find((chunk) => chunk.includes('data-mcp-scope="project"'))).not.toContain('data-testid="mcp-form"');
    expect(items.find((chunk) => chunk.includes('data-mcp-scope="user"'))).toContain('data-testid="mcp-form"');
  });

  it("a server that has left the list while its form was open: the form falls back to below the list, still once", () => {
    const markup = render({ servers: [server({ name: "other" })], draft: edit });
    expect([...markup.matchAll(/data-testid="mcp-form"/g)]).toHaveLength(1);
    expect(markup.slice(markup.indexOf("</ul>"))).toContain('data-testid="mcp-form"');
    expect(markup).not.toContain('data-mcp-editing="true"');
  });

  it("an Add form is always below the list, never in it", () => {
    const markup = render({ servers: [server()], draft: emptyDraft() });
    expect(markup).not.toContain('data-mcp-editing="true"');
    expect(markup.slice(markup.indexOf("</ul>"))).toContain('data-testid="mcp-form"');
  });
});

describe("McpServerForm on its own", () => {
  const props = { placement: "below" as const, draft: readyDraft(), savedNames: [], busy: false, onChange: noop, onSave: noop, onCancel: noop };

  it("renders the form with its fields, buttons and hint", () => {
    const markup = renderToStaticMarkup(createElement(McpServerForm, props));
    expect(markup).toContain('data-testid="mcp-form"');
    expect(markup).toContain('data-testid="mcp-save"');
    expect(markup).toContain(SECRETS_HINT);
  });

  it("below the list it is set off by a rule; in the list's own place it is not, the list's dividers do that", () => {
    const below = renderToStaticMarkup(createElement(McpServerForm, props));
    expect(tagWith(below, "div", 'data-testid="mcp-form"')).toContain("border-t");
    const inList = renderToStaticMarkup(createElement(McpServerForm, { ...props, placement: "list" as const }));
    expect(tagWith(inList, "div", 'data-testid="mcp-form"')).not.toContain("border-t");
    // Everything inside is the same.
    expect(inList.replace(/<div data-testid="mcp-form"[^>]*>/, "")).toBe(below.replace(/<div data-testid="mcp-form"[^>]*>/, ""));
  });
});

// ---------------------------------------------------------------------------------------
// Look: tokens only, the popover family.
// ---------------------------------------------------------------------------------------

describe("the look", () => {
  const FULL = (): string =>
    render({
      servers: [server({ problem: "p" }), remote({ scope: "project", overridden_by: "flag" }), server({ scope: "flag", name: "f" })],
      path: PATH,
      notice: "n",
      draft: readyDraft({ env: [row({ id: 0, name: "K", value: "v" }), row({ id: 1, name: "S", saved: true })] }),
      confirming: "searxng",
    });

  it("uses semantic tokens only and no raw colour", () => {
    const markup = FULL();
    expect(markup).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(markup).not.toContain("rgb(");
    expect(markup).not.toMatch(/style="[^"]*color/);
  });

  it("has no uppercase, no letter-spacing and no mono face: sentence case, system type", () => {
    const markup = FULL();
    expect(markup).not.toMatch(/\buppercase\b/);
    expect(markup).not.toContain("tracking-");
    expect(markup).not.toContain("font-mono");
    expect(markup).not.toContain("font-label");
  });

  it("draws its inputs as the key row's: a bg-surface-field well with the focus ring", () => {
    const markup = render({ draft: readyDraft() });
    expect(markup).toContain("bg-surface-field");
    expect(markup).toContain("focus-within:ring-2");
    expect(markup).toContain("focus-within:ring-accent");
  });

  it("uses an icon only through icons.ts: its svgs are decorative, aria-hidden", () => {
    const markup = render({ draft: readyDraft({ env: [row({ id: 0, name: "K" })] }) });
    const svgs = markup.match(/<svg\b[^>]*>/g) ?? [];
    expect(svgs.length).toBeGreaterThan(0);
    for (const svg of svgs) {
      expect(svg).toContain('aria-hidden="true"');
    }
  });
});

// ---------------------------------------------------------------------------------------
// THE VALUES ARE SHOWN NOWHERE BUT THE INPUT THEY WERE TYPED INTO.
// ---------------------------------------------------------------------------------------

describe("typed values are shown nowhere but the input they were typed into", () => {
  const SERVERS = [null, [], [server()], [server(), remote({ scope: "project" })]];
  const NOTICES = [null, "Not connected to the daemon, so nothing was sent.", "could not write the file"];

  it("across every list, notice and busy state, a typed environment value appears once: as its input's value", () => {
    for (const servers of SERVERS) {
      for (const notice of NOTICES) {
        for (const busy of [false, true]) {
          const markup = render({ servers, path: servers === null ? null : PATH, notice, busy, draft: readyDraft({ env: [row({ id: 0, name: "K", value: SECRET })] }) });
          const label = JSON.stringify({ servers: servers?.length ?? null, notice, busy });
          expect(markup.split(SECRET), label).toHaveLength(2);
          expect(markup.replace(`value="${SECRET}"`, ""), label).not.toContain(SECRET);
        }
      }
    }
  });

  it("the same for a typed header value in URL mode, and for both lists at once", () => {
    const urlDraft = draft({
      name: "docs",
      transport: "url",
      url: "https://example.com",
      headers: [row({ id: 0, name: "Authorization", value: SECRET_HEADER })],
      env: [row({ id: 1, name: "K", value: SECRET })],
    });
    const markup = render({ draft: urlDraft });
    expect(markup.split(SECRET_HEADER)).toHaveLength(2);
    expect(markup.replace(`value="${SECRET_HEADER}"`, "")).not.toContain(SECRET_HEADER);
    // The command side's leftover is not drawn in URL mode at all.
    expect(markup).not.toContain(SECRET);
  });

  it("a saved key shows its name and no value: the daemon sends none, and the row's value starts empty", () => {
    const markup = render({ draft: draftFromServer(server({ env_keys: ["TOKEN"] })), servers: [server({ env_keys: ["TOKEN"] })] });
    expect(markup).toContain("TOKEN");
    expect(tagWith(markup, "input", 'aria-label="value of TOKEN"')).toContain('value=""');
  });

  it("the stateful group starts exactly as a closed, un-armed view: nothing is carried in from outside", () => {
    const props = { servers: [server()], path: PATH, notice: null, busy: false, onSave: noop, onRemove: noop };
    expect(renderToStaticMarkup(createElement(McpServers, props))).toBe(render({ servers: [server()], path: PATH }));
  });
});

// ---------------------------------------------------------------------------------------
// The whole path, through the real store: type, Save, answer. The values are in one request.
// ---------------------------------------------------------------------------------------

/** Whether `needle` appears in any string reachable from `value` -- own properties (a class
 * instance's TypeScript-`private` fields included), array elements, and the keys and values of
 * every `Map` and `Set`. The thing a leaked value would be found by. */
function reaches(value: unknown, needle: string, seen: Set<unknown> = new Set()): boolean {
  if (typeof value === "string") {
    return value.includes(needle);
  }
  if (typeof value !== "object" || value === null || seen.has(value)) {
    return false;
  }
  seen.add(value);
  if (value instanceof Map) {
    return [...value].some(([key, entry]) => reaches(key, needle, seen) || reaches(entry, needle, seen));
  }
  if (value instanceof Set) {
    return [...value].some((entry) => reaches(entry, needle, seen));
  }
  return Object.values(value).some((entry) => reaches(entry, needle, seen));
}

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 25,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

/** A real store, past the handshake, with the slot free: an empty model roster ends the entry
 * sequence in `no_provider`, which asks for nothing more -- and which is exactly a state where this
 * group must still work. `sent` collects every effect the store hands out. */
function connectedStore(): { store: ReturnType<typeof createStore>; sent: unknown[] } {
  const sent: unknown[] = [];
  const store = createStore((effect) => sent.push(effect), (callback) => callback());
  store.dispatch({ type: "connection_status", status: { type: "connected" } });
  store.dispatch({ type: "connected", connected: connectedFixture() });
  store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [] } } });
  sent.length = 0;
  return { store, sent };
}

describe("type, Save, answer: the values are in one request and nowhere after it", () => {
  it("closes the form, sends the definition once, and leaves no trace in the store or on the sheet", () => {
    const { store, sent } = connectedStore();

    // What the Save button does (`McpServers`' own `onSave`, wired the way `ui/App.tsx` wires it):
    // `saveDraft` decides, hands the name and definition to the store as a `save` event, and
    // returns the form that is left.
    const typed = readyDraft({
      env: [row({ id: 0, name: "SEARXNG_URL", value: ` ${SECRET} ` })],
    });
    expect(canSaveServer(typed, false, [])).toBe(true);
    const left = saveDraft(typed, false, [], (name, definition) => store.dispatch({ type: "mcp_servers", action: { action: "save", name, server: definition } }));
    expect(left).toBeNull();

    // Exactly one request left, and it carries the value exactly once.
    const lines = sent.map((effect) => JSON.stringify(effect));
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain('"method":"mcp/servers"');
    expect(lines[0]).toContain('"action":"save"');
    expect(lines[0]?.split(SECRET)).toHaveLength(2);

    // While it is in flight: the form is gone, the store holds no value, the sheet shows none.
    expect(reaches(store.getSnapshot(), SECRET)).toBe(false);
    const inFlight = store.getSnapshot();
    const during = render({ servers: inFlight.mcpServers.servers, path: inFlight.mcpServers.path, notice: inFlight.mcpServers.notice, busy: true, draft: left });
    expect(during).not.toContain(SECRET);
    expect(during).not.toContain('data-testid="mcp-form"');

    // The daemon answers with the roster -- names, never values -- and still no value anywhere.
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mcp_servers", path: PATH, servers: [server({ env_keys: ["SEARXNG_URL"] })] } },
    });
    const answered = store.getSnapshot();
    expect(answered.mcpServers.servers).toEqual([server({ env_keys: ["SEARXNG_URL"] })]);
    const after = render({ servers: answered.mcpServers.servers, path: answered.mcpServers.path, notice: answered.mcpServers.notice, draft: left });
    expect(after).toContain("SEARXNG_URL");
    expect(after).toContain("npx -y mcp-searxng");
    expect(after).toContain("Saved in /Users/me/.hephaestus/mcp.json. New sessions pick up changes.");
    expect(after).not.toContain(SECRET);
    expect(reaches(answered, SECRET)).toBe(false);
  });

  it("a refusal from the daemon closes the form all the same, and the sheet shows the daemon's sentence, not the value", () => {
    const { store, sent } = connectedStore();
    const left = saveDraft(readyDraft({ env: [row({ id: 0, name: "K", value: SECRET })] }), false, [], (name, definition) =>
      store.dispatch({ type: "mcp_servers", action: { action: "save", name, server: definition } }),
    );
    expect(left).toBeNull();
    expect(sent).toHaveLength(1);
    store.dispatch({ type: "rpc_reply", outcome: { ok: false, error: { code: -32602, message: "could not write the file", data: null } } });
    const state = store.getSnapshot();
    expect(state.mcpServers.notice).toBe("could not write the file");
    const markup = render({ servers: state.mcpServers.servers, path: state.mcpServers.path, notice: state.mcpServers.notice, draft: left });
    expect(markup).toContain("could not write the file");
    expect(markup).not.toContain(SECRET);
    expect(reaches(state, SECRET)).toBe(false);
  });

  it("Edit then Save sends null for every saved key, so the stored values are kept without ever being seen", () => {
    const { store, sent } = connectedStore();
    store.dispatch({ type: "mcp_servers", action: { action: "list" } });
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mcp_servers", path: PATH, servers: [server({ env_keys: ["SEARXNG_URL", "API_TOKEN"] })] } },
    });
    sent.length = 0;

    const listed = store.getSnapshot().mcpServers.servers ?? [];
    const opened = draftFromServer(listed[0] ?? server());
    const retyped = changeRow(opened, "env", opened.env[1]?.id ?? -1, { value: SECRET });
    const left = saveDraft(retyped, false, userServerNames(listed), (name, definition) =>
      store.dispatch({ type: "mcp_servers", action: { action: "save", name, server: definition } }),
    );
    expect(left).toBeNull();
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({
        type: "send_request",
        body: {
          method: "mcp/servers",
          params: {
            action: "save",
            name: "searxng",
            server: { command: "npx", args: ["-y", "mcp-searxng"], env: { SEARXNG_URL: null, API_TOKEN: SECRET }, url: null, headers: {} },
          },
        },
      }),
    ]);
    expect(reaches(store.getSnapshot(), SECRET)).toBe(false);
  });

  it("Remove sends remove and shows the roster the daemon answers with", () => {
    const { store, sent } = connectedStore();
    store.dispatch({ type: "mcp_servers", action: { action: "remove", name: "searxng" } });
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({ type: "send_request", body: { method: "mcp/servers", params: { action: "remove", name: "searxng" } } }),
    ]);
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "mcp_servers", path: PATH, servers: [] } } });
    const state = store.getSnapshot();
    expect(render({ servers: state.mcpServers.servers, path: state.mcpServers.path })).toContain("No MCP servers configured.");
  });

  it("the sheet's open: the status and the list both get answered, one request at a time, and the list shows", () => {
    const { store, sent } = connectedStore();
    // What `ui/App.tsx`'s `openPanel` does when Settings opens.
    store.dispatch({ type: "websearch_key", action: { action: "status" } });
    store.dispatch({ type: "mcp_servers", action: { action: "list" } });
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({ type: "send_request", body: { method: "websearch/key", params: { action: "status" } } }),
    ]);
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "websearch_key", provider: "tavily", configured: false, source: null } },
    });
    expect(sent).toHaveLength(2);
    expect(JSON.stringify(sent[1])).toContain('"method":"mcp/servers"');
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mcp_servers", path: PATH, servers: [server()] } },
    });
    const state = store.getSnapshot();
    expect(state.mcpServers.notice).toBeNull();
    expect(state.webSearchKey.notice).toBeNull();
    expect(render({ servers: state.mcpServers.servers, path: state.mcpServers.path })).toContain("npx -y mcp-searxng");
  });
});
