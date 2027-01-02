// Text an agent wrote, for its user to approve: characters nobody sees are named, ones that turn
// the direction of text around too, and a long gap is said to be one. Otherwise a card could look
// like it shows all of a message when it doesn't.

/** `odd`: it stands for something that wouldn't show, and isn't in the message as such. */
export type Part = { text: string; odd: boolean };

/** More empty lines or spaces than this in a row are said, not shown. */
const LINES = 3;
const SPACES = 20;

// Cf without the signs of Arabic, which do show.
const UNSEEN = String.raw`[\p{Cc}\p{Zl}\p{Zp}\p{Co}\p{Cn}\u034F\u115F\u1160\u17B4\u17B5\u2800\u3164\uFFA0\uFE00-\uFE0F\u{E0100}-\u{E01EF}]|(?![\u0600-\u0605\u06DD\u070F\u08E2])\p{Cf}`;
const FLAG = String.raw`\u{1F3F4}[\u{E0061}-\u{E007A}]+\u{E007F}`;
/** Emoji are made with these, and Persian and the scripts of India write with the joiners. */
const EMOJI = String.raw`(?:\p{Extended_Pictographic}|[\u{1F1E6}-\u{1F1FF}]|[0-9#*](?=\uFE0F?\u20E3))\p{Emoji_Modifier}?\uFE0F?`;
const JOINED = String.raw`[\p{Script=Arabic}\p{Script=Devanagari}\p{Script=Bengali}\p{Script=Gurmukhi}\p{Script=Gujarati}\p{Script=Oriya}\p{Script=Tamil}\p{Script=Telugu}\p{Script=Kannada}\p{Script=Malayalam}\p{Script=Sinhala}]\p{M}*[\u200C\u200D]?`;
const PIECES = new RegExp(String.raw`(${FLAG}|${EMOJI}(?:\u200D${EMOJI})*|${JOINED})|((?:[^\S\n]*\n){${LINES + 2},})|([^\S\n]{${SPACES + 1},})|(${UNSEEN})`, "gu");

const NAMES: Record<number, string> = {
  0xad: "hidden hyphen",
  0x200b: "zero-width space",
  0x200c: "zero-width non-joiner",
  0x200d: "zero-width joiner",
  0x200e: "left-to-right mark",
  0x200f: "right-to-left mark",
  0x202a: "left to right from here",
  0x202b: "right to left from here",
  0x202c: "end of direction",
  0x202d: "left to right from here",
  0x202e: "right to left from here",
  0x2066: "left to right from here",
  0x2067: "right to left from here",
  0x2068: "own direction from here",
  0x2069: "end of direction",
  0xfeff: "zero-width space",
};

export function reveal(text: string): Part[] {
  const parts: Part[] = [];
  const add = (text: string, odd: boolean) => {
    const last = parts.at(-1);
    if (last && !last.odd && !odd) last.text += text;
    else if (text) parts.push({ text, odd });
  };
  let at = 0;
  const normal = text.replace(/\r\n/g, "\n");
  for (const m of normal.matchAll(PIECES)) {
    add(normal.slice(at, m.index), false);
    at = m.index + m[0].length;
    const [all, fine, lines, spaces] = m;
    if (fine !== undefined || all === "\n" || all === "\t") add(all, false);
    else if (lines !== undefined) {
      add("\n", false);
      add(`${lines.split("\n").length - 2} empty lines`, true);
      add("\n", false);
    } else if (spaces !== undefined) add(`${[...spaces].length} spaces`, true);
    else {
      const code = all.codePointAt(0)!;
      add(NAMES[code] ?? `U+${code.toString(16).toUpperCase().padStart(4, "0")}`, true);
    }
  }
  add(normal.slice(at), false);
  return inOne(parts);
}

/** A text spelled out in characters that don't show is one remark, not hundreds. */
function inOne(parts: Part[]): Part[] {
  const out: (Part & { n: number })[] = [];
  for (const p of parts) {
    const last = out.at(-1);
    if (p.odd && last?.odd) last.text = `${++last.n} hidden characters`;
    else out.push({ ...p, n: 1 });
  }
  return out.map(({ text, odd }) => ({ text, odd }));
}
