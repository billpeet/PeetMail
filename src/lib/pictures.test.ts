// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import { attached, going, isPicture, sameId, shownWidth, withoutEmbedded } from "./pictures";
import { docToText } from "./richtext";

describe("pictures in the text", () => {
  it("shows them at a width that fits the message, or a logo's box, and never larger than they are", () => {
    expect(shownWidth(2560, 1440)).toBe(640);
    expect(shownWidth(300, 2000)).toBe(300);
    const logo = { width: 600, height: 200 };
    expect(shownWidth(1000, 1000, logo)).toBe(200);
    expect(shownWidth(1200, 100, logo)).toBe(600);
    expect(shownWidth(120, 40, logo)).toBe(120);
  });

  it("only takes types every mail app shows", () => {
    expect(isPicture({ type: "image/jpeg" })).toBe(true);
    for (const type of ["image/heic", "image/svg+xml", "application/pdf", ""]) expect(isPicture({ type })).toBe(false);
  });

  it("aren't listed as attachments, and one taken out of the text again isn't sent", () => {
    const files = [{ id: 1 }, { id: 2, contentId: "a@peetmail" }, { id: 3, contentId: "b@peetmail" }];
    expect(attached(files).map((f) => f.id)).toEqual([1]);
    expect(going(files, '<p><img src="cid:b@peetmail"></p>').map((f) => f.id)).toEqual([1, 3]);
    // Not by the start of another's id, and as HTML writes it.
    expect(going([{ id: 4, contentId: "a" }, { id: 5, contentId: "a&b" }], '<img src="cid:a&amp;b">').map((f) => f.id)).toEqual([5]);
    // However it's written.
    expect(going([{ id: 6, contentId: "pic@host" }], '<img src="cid:pic%40host">')).toHaveLength(1);
    expect(sameId("pic@host", "pic%40host") && sameId("100%", "100%")).toBe(true);
    expect(sameId("pic", "pic@host")).toBe(false);
  });

  it("don't come in with pasted HTML that holds them itself, except the signature's logo", () => {
    const logo = "data:image/png;base64,AAEC";
    const pasted = `<p>Hi <img src="data:image/png;base64,AAAA"><img src=" DATA:image/png;base64,BBBB"><img src="${logo}"><img src="cid:a@peetmail"></p>`;
    expect(withoutEmbedded(pasted, ["", `<p><img src="${logo}"></p>`])).toBe(`<p>Hi <img src="${logo}"><img src="cid:a@peetmail"></p>`);
    expect(withoutEmbedded("<p>a & b</p>", [])).toBe("<p>a & b</p>");
  });

  it("are named in the plain text, but not a signature's logo", () => {
    const p = (...content: { type: string; text?: string }[]) => ({ type: "paragraph", content });
    const picture = { type: "picture" };
    expect(docToText({ type: "doc", content: [p({ type: "text", text: "See " }, picture)] })).toBe("See [picture]");
    expect(docToText({ type: "doc", content: [p({ type: "text", text: "Hi" }), { type: "signature", content: [p({ type: "text", text: "Boris" }), p(picture)] }] })).toBe("Hi\n\n-- \nBoris");
    expect(docToText({ type: "doc", content: [p({ type: "text", text: "Hi" }), { type: "signature", content: [p(picture)] }] })).toBe("Hi\n");
  });
});
