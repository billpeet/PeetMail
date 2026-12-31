// PDF.js, loaded the first time a PDF is looked at. It draws pages itself, so it's the same in
// every webview: WebView2 has a PDF viewer of its own, the others don't.
//
// The `legacy` build: WebKitGTK is behind Chromium in what its JavaScript has.
import type { PDFDocumentLoadingTask } from "pdfjs-dist";
import workerUrl from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";

/** Its decoders for scans (fax, JBIG2, JPEG 2000) and print colours, which the worker fetches when
 * a page has one. vite.config.js puts them there. */
const DECODERS = import.meta.env.DEV ? "/node_modules/pdfjs-dist/wasm/" : "/pdfjs/";

export async function openPdf(data: ArrayBuffer): Promise<PDFDocumentLoadingTask> {
  const pdfjs = await import("pdfjs-dist/legacy/build/pdf.mjs");
  pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;
  // A copy: the worker takes the bytes for itself. Fonts the file doesn't bring come from the
  // system. Its scripts don't run: that takes a part that isn't loaded. The worker does the
  // fetching: the page itself may only talk to Rust.
  return pdfjs.getDocument({ data: new Uint8Array(data.slice(0)), useSystemFonts: true, wasmUrl: new URL(DECODERS, location.href).href, useWorkerFetch: true, enableXfa: false });
}

/** Why a PDF can't be shown, for people. */
export function pdfError(e: unknown): string {
  const name = (e as { name?: string } | null)?.name;
  if (name === "PasswordException") return "This PDF has a password. Open it in its own app to type it.";
  if (name === "InvalidPDFException") return "This isn't a PDF PeetMail can read. It may be damaged.";
  return `Couldn't show this PDF: ${(e as Error)?.message ?? e}`;
}
