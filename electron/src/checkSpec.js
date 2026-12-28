// Only user-entered local development pages are eligible. No session URL,
// credentials, search strings, tokens in fragments or implicit navigation.
const roles = new Set(["navigation", "complementary", "main", "heading", "button", "textbox", "link"]);

/** @typedef {{url: string, role: string, name: string, click: string, check: string}} CheckInput */
/** @param {CheckInput} data @param {string} appUrl */
export function validateCheck(data, appUrl) {
  if (!/^http:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(?:\/[^\\?#\s]*)?$/u.test(data.url)) {
    throw Error("Enter a local HTTP URL without credentials, a query or a fragment.");
  }
  const url = new URL(data.url);
  const app = new URL(appUrl);
  if (url.port === app.port && app.protocol === "http:") {
    throw Error("Choose a separate development server. This app’s session is private.");
  }
  if (!roles.has(data.role) || !["visible","edges"].includes(data.check) ||
      data.name.length > 200 || data.click.length > 200) throw Error("Invalid check settings.");
  return { ...data, url: url.href };
}

/** @param {string} origin @param {string} address @param {string} method */
export function permittedResource(origin, address, method) {
  if (method !== "GET" && method !== "HEAD") return false;
  try {
    const url = new URL(address);
    return url.protocol === "http:" && url.origin === origin && !url.username && !url.password;
  } catch { return false; }
}

/** @param {number[]} quad @param {number} width @param {number} height @param {string} mode */
export function inspectBox(quad, width, height, mode) {
  const xs = quad.filter((_, i) => i % 2 === 0);
  const ys = quad.filter((_, i) => i % 2 === 1);
  const x = Math.min(...xs), y = Math.min(...ys);
  const right = Math.max(...xs), bottom = Math.max(...ys);
  const visible = quad.length === 8 && quad.every(Number.isFinite) &&
    right > x && bottom > y && x < width && y < height && right > 0 && bottom > 0;
  const passed = visible && (mode === "visible" || (mode === "edges" && x === 0 && y === 0 && bottom === height));
  return { passed, x, y, width: right-x, height: bottom-y };
}
