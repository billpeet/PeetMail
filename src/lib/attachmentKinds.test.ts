import { describe, expect, it } from "vitest";
import { decodeText, imageType, MAX_TEXT, previewKind } from "./attachmentKinds";

describe("previewKind", () => {
  it("goes by the name, as opening the file would, not by what the sender calls it", () => {
    expect(previewKind("Plan.PDF", "application/octet-stream")).toBe("pdf");
    expect(previewKind("photo.jpeg", "")).toBe("image");
    expect(previewKind("notes.csv", "application/vnd.ms-excel")).toBe("text");
    expect(previewKind("invoice.pdf.exe", "application/pdf")).toBeNull();
    expect(previewKind("invoice.pdf.exe. ", "application/pdf")).toBeNull();
    expect(previewKind("page.html", "text/html"), "a page can look like PeetMail").toBeNull();
    expect(previewKind("report.docx", "")).toBeNull();
  });

  it("asks the type only when the name says nothing", () => {
    expect(previewKind("scan", "application/pdf")).toBe("pdf");
    expect(previewKind("picture", "image/png; name=x")).toBe("image");
    expect(previewKind("body", "text/plain; charset=utf-8")).toBe("text");
    expect(previewKind("page", "text/html")).toBeNull();
    expect([imageType("a.jpg", "application/octet-stream"), imageType("picture", "image/png; name=x")]).toEqual(["image/jpeg", "image/png"]);
  });
});

describe("decodeText", () => {
  const bytes = (...b: number[]) => new Uint8Array(b);
  it("reads UTF-8, UTF-16 and what older Windows programs write", () => {
    expect(decodeText(new TextEncoder().encode("Café ☕"))).toEqual({ text: "Café ☕", cut: false });
    expect(decodeText(bytes(0xff, 0xfe, 0x48, 0, 0x69, 0)).text).toBe("Hi");
    expect(decodeText(bytes(0xfe, 0xff, 0, 0x48, 0, 0x69)).text).toBe("Hi");
    expect(decodeText(bytes(0x43, 0x61, 0x66, 0xe9)).text).toBe("Café");
  });

  it("shows the start of a long file, also when that's in the middle of a character", () => {
    const { text, cut } = decodeText(new TextEncoder().encode("a" + "é".repeat(MAX_TEXT)));
    expect(cut).toBe(true);
    expect(text.length).toBe(MAX_TEXT / 2);
    expect(text.at(-1)).toBe("é");
  });
});
