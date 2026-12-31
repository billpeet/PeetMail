// Which attachments PeetMail shows itself, and as what. The name decides, as it would when the
// file is opened; the type the sender gave only counts when the name says nothing.

export type PreviewKind = "image" | "pdf" | "text";

const IMAGES: Record<string, string> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", jfif: "image/jpeg", gif: "image/gif", webp: "image/webp",
  bmp: "image/bmp", ico: "image/x-icon", avif: "image/avif",
  // In an <img> it can't run scripts or load anything.
  svg: "image/svg+xml",
};
/** Shown as they are, HTML and scripts too: as text nothing in them does anything. */
const TEXT = new Set(["txt", "text", "log", "md", "markdown", "csv", "tsv", "json", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf", "ics", "vcf", "eml", "sql", "diff", "patch", "css", "ts", "js", "py", "rs", "cs", "java", "c", "h", "cpp", "sh", "ps1", "bat"]);

const extension = (name: string) => /\.([^.\s]+)[.\s]*$/.exec(name)?.[1].toLowerCase() ?? "";

export function previewKind(name: string, contentType: string): PreviewKind | null {
  const ext = extension(name);
  if (ext in IMAGES) return "image";
  if (ext === "pdf") return "pdf";
  if (TEXT.has(ext)) return "text";
  if (ext) return null;
  const type = contentType.split(";")[0].trim().toLowerCase();
  if (Object.values(IMAGES).includes(type)) return "image";
  if (type === "application/pdf") return "pdf";
  return type === "text/plain" || type === "text/csv" ? "text" : null;
}

/** The type to give an image's data. */
export const imageType = (name: string, contentType: string) => IMAGES[extension(name)] ?? contentType.split(";")[0].trim().toLowerCase();

/** The largest file shown here: it's in memory several times over (mail.rs has the same limit). */
export const MAX_PREVIEW = 50 * 1024 * 1024;

/** The most of a text file that's shown: more would freeze the page. */
export const MAX_TEXT = 500_000;

/** A text file's text: UTF-8, UTF-16 with its mark, or else Windows' Western encoding. */
export function decodeText(bytes: Uint8Array): { text: string; cut: boolean } {
  const cut = bytes.length > MAX_TEXT;
  const some = cut ? bytes.subarray(0, MAX_TEXT) : bytes;
  const utf16 = some[0] === 0xff && some[1] === 0xfe ? "utf-16le" : some[0] === 0xfe && some[1] === 0xff ? "utf-16be" : null;
  if (utf16) return { text: new TextDecoder(utf16).decode(some), cut };
  try {
    // `stream`: cut in the middle of a character isn't an error.
    return { text: new TextDecoder("utf-8", { fatal: true }).decode(some, { stream: cut }), cut };
  } catch {
    return { text: new TextDecoder("windows-1252").decode(some), cut };
  }
}
