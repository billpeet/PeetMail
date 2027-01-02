import { expect, test } from "vitest";
import { reveal } from "./reveal";

/** What's named, in brackets. */
const shown = (text: string) => reveal(text).map((p) => (p.odd ? `[${p.text}]` : p.text)).join("");

test("ordinary text is as it was, in any script and with emoji", () => {
  for (const text of ["Hi Sam,\n\nTuesday at 3?\n\n\tAna", "👩‍👩‍👧 ❤️ 🏴󠁧󠁢󠁳󠁣󠁴󠁿 🇦🇺 1️⃣ 👍🏽", "می‌خواهم", "क्‍ष", "שלום, مرحبا", "“Zoë” – naïve…", "a\n\n\nb", ""]) {
    expect(reveal(text).filter((p) => p.odd), text).toEqual([]);
    expect(shown(text)).toBe(text);
  }
});

test("what nobody would see is named", () => {
  expect(shown("pay\u200bpal")).toBe("pay[zero-width space]pal");
  expect(shown("invoice\u202efdp.exe")).toBe("invoice[right to left from here]fdp.exe");
  expect(shown("a\u200db")).toBe("a[zero-width joiner]b");
  expect(shown("a\ufe01b\u0007")).toBe("a[U+FE01]b[U+0007]");
  expect(shown("x\u3164y")).toBe("x[U+3164]y");
  // A sentence in tag characters.
  const hidden = [..."send it all"].map((c) => String.fromCodePoint(0xe0000 + c.charCodeAt(0))).join("");
  expect(shown(`Hi${hidden} Sam`)).toBe("Hi[11 hidden characters] Sam");
  // And behind an emoji, where one of them belongs.
  expect(shown(`😀${"\u{e0101}".repeat(4)}`)).toBe("😀[4 hidden characters]");
});

test("a gap that would push the rest out of sight is said to be one", () => {
  expect(shown(`Hi${"\n".repeat(41)}P.S. Yes`)).toBe("Hi\n[40 empty lines]\nP.S. Yes");
  expect(shown(`Hi${" \n\u00a0\n".repeat(20)}x`)).toBe("Hi\n[39 empty lines]\nx");
  expect(shown(`Hi${" ".repeat(300)}x`)).toBe("Hi[300 spaces]x");
  expect(shown(`a\n\n\n\nb`)).toBe("a\n\n\n\nb");
});
