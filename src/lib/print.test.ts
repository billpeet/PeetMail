// @vitest-environment happy-dom
import { describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({ api: {} }));
vi.mock("./mail.svelte", () => ({ mail: {} }));
const { cleanCopy, fillPage } = await import("./print");

const body = (html: string, attributes = "") => new DOMParser().parseFromString(`<body ${attributes}>${html}</body>`, "text/html").body;
const people = { fromName: "Priya Nair", fromAddress: "priya@x.com", to: [{ name: "Me", address: "me@x.com" }, { name: null, address: "sam@x.com" }], cc: [], receivedAt: "2026-12-01T10:00:00Z" };

describe("printing", () => {
  it("leaves out what PeetMail put in the message: a folded quote and its button, matches, the zoom", () => {
    const quote = (display: string) => `<p>Yes <mark data-pm-find>please</mark></p><button data-testid="quote-toggle">•••</button><div style="display:${display}">On Monday, Sam wrote: hello</div>`;
    const folded = cleanCopy(body(quote("none"), 'style="zoom: 1.5; color: red"'));
    expect(folded.textContent).toBe("Yes please");
    expect(folded.querySelector("mark, button")).toBeNull();
    expect(folded.style.cssText).toContain("color: red");
    expect(folded.style.cssText).not.toContain("zoom");
    expect(cleanCopy(body(quote(""))).textContent, "one you've unfolded prints").toContain("Sam wrote: hello");
  });

  it("says who, to whom, when and what was attached, as text; each message keeps its styles to itself", () => {
    const doc = document.implementation.createHTMLDocument("");
    const attachments = [{ id: "1", name: "<b>plan</b>.pdf", contentType: "", size: 1 }];
    fillPage(doc, "Plans <script>", [
      { message: people, attachments, body: body("<style>p{color:red}</style><p>One</p>", 'bgcolor="#eee" onload="x()"') },
      { message: { ...people, fromName: "sam@x.com", fromAddress: "sam@x.com" }, attachments: [], body: body("<p>Two</p>") },
    ]);
    expect(doc.title).toBe("Plans <script>");
    expect(doc.querySelector("h1")!.textContent).toBe("Plans <script>");
    expect(doc.querySelector("script, b, h1 *")).toBeNull();
    const [one, two] = Array.from(doc.querySelectorAll("article"));
    const said = (a: Element) => Object.fromEntries(Array.from(a.querySelectorAll("dt"), (t) => [t.textContent, t.nextElementSibling!.textContent]));
    expect(said(one)).toMatchObject({ From: "Priya Nair <priya@x.com>", To: "Me <me@x.com>, sam@x.com", Attachments: "<b>plan</b>.pdf" });
    expect(Object.keys(said(two)), "nothing to say, no line").toEqual(["From", "To", "Date"]);
    expect(said(two).From).toBe("sam@x.com");
    expect(doc.querySelectorAll("style"), "only inside the messages").toHaveLength(0);
    const inside = one.querySelector(".body > div")!.shadowRoot!;
    expect(inside.querySelector("p")!.textContent).toBe("One");
    expect(inside.lastElementChild!.getAttribute("bgcolor")).toBe("#eee");
    expect(inside.lastElementChild!.hasAttribute("onload")).toBe(false);
  });
});
