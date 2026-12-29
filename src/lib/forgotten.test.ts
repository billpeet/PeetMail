import { describe, expect, it } from "vitest";
import { mentionsAttachment, ownText } from "./forgotten";

describe("mentionsAttachment", () => {
  it.each(["Files attached.", "I've attached the quote", "See attachment", "Please find the drawings enclosed", "I'll attach it", "I’ll attach it", "We can attach the plan", "ATTACHED: plan"])("asks about %j", (text) => {
    expect(mentionsAttachment(text)).toBe(true);
  });
  it.each(["See you Friday", "Thanks for your attachment", "There was no attachment", "Sent without attachments", "Can you attach your CV?", "The attache called", "Reattach the hose"])("doesn't ask about %j", (text) => {
    expect(mentionsAttachment(text)).toBe(false);
  });
  it("still asks when only one of two is someone else's", () => {
    expect(mentionsAttachment("I got your attachment, mine is attached")).toBe(true);
  });
});

describe("ownText", () => {
  const p = (text: string) => ({ type: "paragraph", content: [{ type: "text", text }] });
  it("leaves out the signature and quotes", () => {
    const doc = { type: "doc", content: [p("Hello"), { type: "blockquote", content: [p("see attached")] }, { type: "signature", content: [p("Attachments may contain viruses")] }] };
    expect(ownText(doc)).toBe("Hello");
  });
});
