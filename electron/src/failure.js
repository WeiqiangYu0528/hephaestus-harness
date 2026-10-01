// @ts-check
// The failure document (electron-shell-plan.md Task 4; electron-shell.md §4.5, §1.3 item 1).
// Pure: no Electron import, no filesystem, no network. `failureDocument` is the one thing a
// spawn failure (Task 2) or a renderer crash (main.js) ever shows the user — spec §4.5's
// ruling that a shell which cannot produce a URL shows the reason in a window, never a blank
// one. The window that loads this document uses the SAME `webPreferences` as any other (Global
// Constraint 2, `window.js`'s own comment) and this module ships no HTML file on disk (spec
// §1.3 item 1: the shell ships no renderer assets) — the document is a `data:` URL built at
// call time and nothing else.
//
// ui-mac-native-plan.md decision 4, Task 8 (2026-10-01): this document now sits under the same
// hidden-but-inset title bar every other window does (`chrome.js`, `window.js`), so it reserves
// the same 44px top strip as a drag region — still inert: an inline-styled `<div>`, no `<script>`,
// nothing that executes, the same ruling this file's header already states.

/**
 * @typedef {{
 *   title: string,
 *   message: string,
 *   detail: string,
 * }} FailureDocumentInput
 */

/**
 * Escapes the five HTML metacharacters that matter for text placed inside element content and
 * double-quoted attributes: `&` first (so it does not double-escape the entities produced by the
 * other four), then `<`, `>`, `"`, `'`. Every interpolated value in {@link failureDocument} goes
 * through this — Task 4's own test 1.
 *
 * @param {string} value
 * @returns {string}
 */
function escapeHtml(value) {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/**
 * Removes anything that looks like a URL fragment — `#` through the next whitespace — from
 * `text`, BEFORE escaping. Global Constraint 3 at this boundary (Task 4's own test 3): the
 * shell's failure paths never see a credential fragment by construction (`gui.js`'s
 * `redactForLog`/`scrubAnyCredentialFragment` already strip one from anything `spawnGui` can
 * produce), but a failure document is the one place a raw, unscrubbed string could still end up
 * quoted verbatim inside a message — e.g. a future caller embedding the URL `hephaestus gui`
 * rejected. Stripping here too means that can never start to reproduce a fragment, without
 * relying on every future caller of `failureDocument` to have scrubbed it first.
 *
 * @param {string} text
 * @returns {string}
 */
function stripUrlFragments(text) {
  return text.replace(/#\S*/g, "");
}

/**
 * @param {string} value
 * @returns {string}
 */
function sanitize(value) {
  return escapeHtml(stripUrlFragments(value));
}

/**
 * Pure. Builds an inert HTML document — no `<script>`, no external resource, nothing that
 * executes — and returns it as a `data:` URL. `title`, `message`, and `detail` are each escaped
 * (Task 4's own test 1) and scrubbed of anything fragment-shaped (test 3) before they are
 * interpolated. Loaded into a window with `window.js`'s own `webPreferences` (Global
 * Constraint 2) and never written to disk (spec §1.3 item 1).
 *
 * Task 8: the body carries a fixed, 44px-tall top strip marked `app-region: drag` (PROVENANCE:
 * `constants.js`'s own `TRAFFIC_LIGHT_POSITION` comment — the same screenshot measurement, the same
 * figure `window.js`'s traffic lights use) so the window stays draggable by its empty title-bar
 * area even on this inert page, plus matching top padding on the body so the title text below it
 * clears the inset traffic lights rather than sitting underneath them.
 *
 * @param {FailureDocumentInput} input
 * @returns {string}
 */
export function failureDocument({ title, message, detail }) {
  const safeTitle = sanitize(title);
  const safeMessage = sanitize(message);
  const safeDetail = sanitize(detail);

  const html =
    "<!doctype html>\n" +
    '<html lang="en">\n' +
    "<head>\n" +
    '<meta charset="utf-8">\n' +
    `<title>${safeTitle}</title>\n` +
    "</head>\n" +
    '<body style="padding-top:44px;">\n' +
    '<div style="position:fixed;top:0;left:0;right:0;height:44px;-webkit-app-region:drag;app-region:drag;"></div>\n' +
    `<h1>${safeTitle}</h1>\n` +
    `<p>${safeMessage}</p>\n` +
    `<pre>${safeDetail}</pre>\n` +
    "</body>\n" +
    "</html>\n";

  // `encodeURIComponent` (not base64) so the document is decodable back to the exact HTML by
  // any caller — Task 4's own test 2 — with no extra codec step.
  return `data:text/html;charset=utf-8,${encodeURIComponent(html)}`;
}
