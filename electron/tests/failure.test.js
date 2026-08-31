// @ts-check
// Layer-1 tests for `failure.js` (electron-shell-plan.md Task 4). Pure — no Electron, no
// filesystem, no network. `main.js`'s own use of `failureDocument` is exercised only by Task 5's
// Playwright test (this task's own text).
import assert from "node:assert/strict";
import { test } from "node:test";

import { failureDocument } from "../src/failure.js";

const DATA_URL_PREFIX = "data:text/html;charset=utf-8,";

/**
 * @param {string} dataUrl
 * @returns {string}
 */
function decodeDataUrl(dataUrl) {
  assert.ok(
    dataUrl.startsWith(DATA_URL_PREFIX),
    `expected a well-formed "${DATA_URL_PREFIX}" data: URL, got: ${dataUrl.slice(0, 40)}`,
  );
  return decodeURIComponent(dataUrl.slice(DATA_URL_PREFIX.length));
}

test("failureDocument escapes <, >, &, \", and ' in all three fields", () => {
  const url = failureDocument({
    title: `<b>title & "quoted" 'apostrophe'</b>`,
    message: `<script>alert(1)</script> & "quoted" 'apostrophe'`,
    detail: `<img src=x onerror=alert(1)> & "quoted" 'apostrophe'`,
  });
  const html = decodeDataUrl(url);

  // None of the raw metacharacter sequences survive unescaped.
  assert.ok(!html.includes("<b>"), "raw <b> tag leaked into the document");
  assert.ok(!html.includes("<script>"), "raw <script> tag leaked into the document");
  assert.ok(!html.includes("<img"), "raw <img> tag leaked into the document");

  // Every entity form is present somewhere in the document (the fields interpolate three times
  // each: title/h1/message/detail), proving `&`, `<`, `>`, `"`, and `'` were each escaped.
  assert.ok(html.includes("&lt;"), "missing &lt; entity");
  assert.ok(html.includes("&gt;"), "missing &gt; entity");
  assert.ok(html.includes("&amp;"), "missing &amp; entity");
  assert.ok(html.includes("&quot;"), "missing &quot; entity");
  assert.ok(html.includes("&#39;"), "missing &#39; entity");
});

test("failureDocument output contains no <script, and the data: URL is well-formed", () => {
  const url = failureDocument({
    title: "hephaestus gui failed",
    message: "could not find the hephaestus binary",
    detail: "checked $HEPHAESTUS_BIN and $PATH",
  });

  assert.ok(url.startsWith(DATA_URL_PREFIX), "data: URL missing the expected prefix");
  const html = decodeDataUrl(url);

  assert.ok(!html.toLowerCase().includes("<script"), "output contains a <script tag");
  assert.ok(html.includes("hephaestus gui failed"));
  assert.ok(html.includes("could not find the hephaestus binary"));
  assert.ok(html.includes("checked $HEPHAESTUS_BIN and $PATH"));
});

test("a message containing a URL-with-fragment does not reproduce the fragment", () => {
  // A syntactically valid, but obviously fake, 64-hex secret -- never a real credential.
  const fakeSecret = "a".repeat(64);
  const url = failureDocument({
    title: "hephaestus gui failed",
    message: `rejected navigation to http://127.0.0.1:9999/#k=${fakeSecret}`,
    detail: `see http://127.0.0.1:9999/#k=${fakeSecret} in the log for context`,
  });
  const html = decodeDataUrl(url);

  assert.ok(!html.includes(fakeSecret), "the fragment's secret leaked into the document");
  assert.ok(!html.includes("k="), "the fragment's credential marker leaked into the document");
  // The rest of the message survives -- only the fragment itself is stripped.
  assert.ok(html.includes("rejected navigation to"));
  assert.ok(html.includes("http://127.0.0.1:9999/"));
});
