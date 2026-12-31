// The sandboxed iframe that sanitized HTML (a message, an event description) is shown in.
// No script in it may run, but the page around it listens for keys and clicks in there: the
// shortcuts, links, and the button that unfolds a quote.
//
// Chromium runs those listeners in a frame without `allow-scripts`. WebKit doesn't: once you
// clicked into a message, every shortcut and link was dead. So WebKit gets `allow-scripts`,
// and in every engine the frame's own policy (FRAME_CSP) is what refuses the sender's
// scripts, inline handlers and javascript: links, on top of the app's CSP and the sanitizer.

/** The frame's `sandbox` for the engine with this user agent. */
export function frameSandbox(userAgent: string): string {
  // WebView2 and Android's WebView both say Chrome; WebKitGTK doesn't.
  return /\bChrome\//.test(userAgent) ? "allow-same-origin" : "allow-same-origin allow-scripts";
}

export const FRAME_SANDBOX = frameSandbox(typeof navigator === "undefined" ? "" : navigator.userAgent);

/** Goes first in the frame's head: a policy only covers what comes after it. */
export const FRAME_CSP = `<meta http-equiv="Content-Security-Policy" content="script-src 'none'">`;

/** The frame's document: `body` is sanitized HTML, `style` is ours. */
export const frameDocument = (style: string, body: string) =>
  `<!doctype html><html><head>${FRAME_CSP}<meta charset="utf-8"><style>${style}</style></head><body>${body}</body></html>`;
