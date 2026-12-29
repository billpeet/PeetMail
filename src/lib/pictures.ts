// Pictures in the text: what can be one, the size it shows at, and logos made small enough
// for a signature. The editor's node is pictureNode.ts; how they're sent, pictures.rs.

/** The types every mail app shows. Anything else (HEIC, TIFF, SVG) is attached. */
export const PICTURE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/** For a file input. */
export const PICTURE_ACCEPT = PICTURE_TYPES.join(",");

export const isPicture = (file: { type: string }) => PICTURE_TYPES.includes(file.type);

/** The widest a picture shows in a message (the whole of it is sent): Outlook doesn't fit pictures to the window. */
const MAX_WIDTH = 640;
/** The box a signature's logo has to fit. */
const LOGO = { width: 600, height: 200 };
/** The most a logo may be, in bytes: it's kept in the signature, which settings sync carries. */
export const LOGO_BYTES = 100 * 1024;

/** The width a picture of `w` × `h` shows at in a box, never larger than it is. */
export function shownWidth(w: number, h: number, box: { width: number; height?: number } = { width: MAX_WIDTH }): number {
  const scale = Math.min(1, box.width / w, (box.height ?? Infinity) / h);
  return Math.max(1, Math.round(w * scale));
}

/** A picture's size, or null if it can't be shown. */
export async function pictureSize(file: Blob): Promise<{ width: number; height: number } | null> {
  try {
    const bitmap = await createImageBitmap(file);
    const size = { width: bitmap.width, height: bitmap.height };
    bitmap.close();
    return size.width && size.height ? size : null;
  } catch {
    return null;
  }
}

function dataUri(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(r.result as string);
    r.onerror = () => reject(r.error);
    r.readAsDataURL(blob);
  });
}

/**
 * A logo for a signature, as a data URI with the width to show it at. A large one is made
 * smaller (kept at twice its size on screen, for sharp displays). Throws if that isn't enough.
 */
export async function logo(file: File): Promise<{ src: string; width: number }> {
  const size = isPicture(file) ? await pictureSize(file) : null;
  if (!size) throw new Error(`${file.name} isn't a picture that can go in a signature. Use a PNG, JPEG or GIF.`);
  const width = shownWidth(size.width, size.height, LOGO);
  if (file.size <= LOGO_BYTES) return { src: await dataUri(file), width };

  const bitmap = await createImageBitmap(file);
  try {
    for (const scale of [2, 1]) {
      const w = Math.min(size.width, width * scale);
      const h = Math.max(1, Math.round((size.height * w) / size.width));
      for (const type of ["image/png", "image/jpeg"]) {
        const canvas = new OffscreenCanvas(w, h);
        const ctx = canvas.getContext("2d")!;
        if (type === "image/jpeg") {
          // It has no transparency: white, as the mail it's in most likely is.
          ctx.fillStyle = "#fff";
          ctx.fillRect(0, 0, w, h);
        }
        ctx.drawImage(bitmap, 0, 0, w, h);
        const blob = await canvas.convertToBlob({ type, quality: 0.85 });
        if (blob.size <= LOGO_BYTES) return { src: await dataUri(blob), width };
      }
    }
  } finally {
    bitmap.close();
  }
  throw new Error(`${file.name} is too detailed for a signature. Use a simpler or smaller picture.`);
}

/** The composer's attachments that go as files, not as pictures in the text. */
export const attached = <T extends { contentId?: string }>(files: T[]): T[] => files.filter((f) => !f.contentId);

function decoded(cid: string): string {
  try {
    return decodeURIComponent(cid);
  } catch {
    return cid;
  }
}

/** Whether the text's `cid:` reference is to this picture: another mail app can write the same id
 * differently (percent-encoded) when it saves a draft. */
export const sameId = (reference: string, contentId: string): boolean =>
  reference === contentId || decoded(reference) === contentId || decoded(reference) === decoded(contentId);

/** The files a message goes with: not the pictures that were taken out of its text again. */
export function going<T extends { contentId?: string }>(files: T[], html: string): T[] {
  const shown = [...html.matchAll(/"cid:([^"]*)"/g)].map((m) => m[1].replaceAll("&amp;", "&"));
  return files.filter((f) => !f.contentId || shown.some((s) => sameId(s, f.contentId!)));
}

/**
 * HTML about to be pasted into a message, without the pictures kept in the HTML itself: they'd
 * be saved again with every change, and count for no limit. A signature's logo (in `known`,
 * other HTML) is one, and stays.
 */
export function withoutEmbedded(html: string, known: string[]): string {
  if (!/<img/i.test(html)) return html;
  const doc = new DOMParser().parseFromString(html, "text/html");
  for (const img of doc.querySelectorAll("img")) {
    const src = img.getAttribute("src") ?? "";
    if (/^\s*data:/i.test(src) && !known.some((k) => k.includes(src))) img.remove();
  }
  return doc.body.innerHTML;
}
