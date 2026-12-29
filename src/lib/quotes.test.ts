// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import { foldQuote, isForward } from "./quotes";

/** What's folded away and what still shows, or null if nothing was folded. */
function fold(html: string): { hidden: string; shown: string } | null {
  document.body.innerHTML = html;
  const folded = foldQuote(document.body);
  if (!folded) return null;
  const held = folded.button.nextElementSibling as HTMLElement;
  expect(held.style.display).toBe("none");
  const text = (el: Element) => el.textContent!.replace(/\s+/g, " ").trim();
  const hidden = text(held);
  folded.show(true);
  expect(held.style.display).toBe("");
  held.remove();
  folded.button.remove();
  return { hidden, shown: text(document.body) };
}

const OUTLOOK_HEAD = `<b>From:</b> Sam<br><b>Sent:</b> Monday<br><b>To:</b> Boris<br><b>Subject:</b> Plan`;

describe("folding quoted text", () => {
  it("Gmail", () => {
    const out = fold(`<div dir="ltr">Yes, Friday.</div><br><div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">On 2 Nov, Sam wrote:<br></div><blockquote class="gmail_quote"><div>Friday?</div></blockquote></div>`);
    expect(out).toEqual({ hidden: "On 2 Nov, Sam wrote:Friday?", shown: "Yes, Friday." });
  });

  it("not with an answer above the attribution, inside the quote", () => {
    for (const attr of ['<div class="gmail_attr">On 2 Nov, Sam wrote:<br></div>', "<div>On 2 Nov, Sam wrote:</div>"]) {
      expect(fold(`<div>Hi Sam</div><div class="gmail_quote"><div>Please cancel the order.</div>${attr}<blockquote class="gmail_quote">Go ahead?</blockquote></div>`)).toBeNull();
    }
    // An introduction on two lines is still only that.
    expect(fold(`<div>Yes</div><div class="gmail_quote">On 2 Nov 2026 at 10:00,<br>Sam wrote:<blockquote>Go ahead?</blockquote></div>`)?.shown).toBe("Yes");
  });

  it("not when a line of its own says the answers are below", () => {
    expect(fold(`<div class="WordSection1"><p>Hello</p><p>See below</p><p>Sam</p><div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div><p>Go ahead? Please cancel the order.</p></div>`)).toBeNull();
  });

  it("our own replies from Gmail accounts", () => {
    const out = fold(`<div>Yes</div><br><div class="peetmail_quote"><div>On 2 Nov, Sam wrote:</div><blockquote>Friday?</blockquote></div>`);
    expect(out).toEqual({ hidden: "On 2 Nov, Sam wrote:Friday?", shown: "Yes" });
  });

  it("Apple Mail and Thunderbird", () => {
    expect(fold(`Yes<div><br><blockquote type="cite"><div>On 2 Nov, Sam wrote:</div><div>Friday?</div></blockquote></div>`)?.shown).toBe("Yes");
    expect(fold(`<p>Yes</p><div class="moz-cite-prefix">On 2 Nov, Sam wrote:<br></div><blockquote type="cite">Friday?</blockquote>`)).toEqual({ hidden: "On 2 Nov, Sam wrote:Friday?", shown: "Yes" });
  });

  it("Outlook on the web, by name or by its line", () => {
    const web = (id: string) => `<div>Yes</div><div><hr style="display:inline-block;width:98%"><div${id} dir="ltr">${OUTLOOK_HEAD}</div><div>Friday?</div></div><p>older still</p>`;
    for (const html of [web(' id="divRplyFwdMsg"'), web("")]) {
      const out = fold(html)!;
      expect(out.shown).toBe("Yes");
      expect(out.hidden).toMatch(/^From: Sam.*Friday\?older still$/);
    }
  });

  it("Outlook on the desktop, inside its wrapper", () => {
    const out = fold(`<div class="WordSection1"><p class="MsoNormal">Yes</p><div><div style="border:none;border-top:solid #E1E1E1 1.0pt;padding:3.0pt 0cm 0cm 0cm"><p>${OUTLOOK_HEAD}</p></div></div><p>Friday?</p></div>`)!;
    expect(out.shown).toBe("Yes");
    expect(out.hidden).toContain("Friday?");
  });

  it("takes the outermost quote when mail clients are mixed", () => {
    const gmail = `<div class="gmail_quote"><div>On 1 Nov, Ana wrote:</div><blockquote>First</blockquote></div>`;
    expect(fold(`<p>Third</p><div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div><p>Second</p>${gmail}`)?.shown).toBe("Third");
    expect(fold(`<p>Third</p><div class="gmail_quote"><div>On 2 Nov, Sam wrote:</div><blockquote>Second<div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div>First</blockquote></div>`)?.shown).toBe("Third");
  });

  it("plain text, with an introduction that wrapped", () => {
    expect(fold(`<pre>Yes\n\nSam\n\nOn Mon, 2 Nov 2026 at 10:00, Sam Someone\n&lt;sam@x.com&gt; wrote:\n&gt; Friday?\n&gt;\n&gt; Sam\n</pre>`)).toEqual({
      hidden: "On Mon, 2 Nov 2026 at 10:00, Sam Someone <sam@x.com> wrote: > Friday? > > Sam",
      shown: "Yes Sam",
    });
    expect(fold(`<div class="PlainText">Yes<br>\n<br>\nOn 2 Nov, Sam wrote:<br>\n&gt; See <a href="https://x.com">https://x.com</a> first<br>\n&gt; Friday?</div>`)).toEqual({
      hidden: "On 2 Nov, Sam wrote: > See https://x.com first > Friday?",
      shown: "Yes",
    });
    expect(fold(`<pre>Yes\n\n-----Original Message-----\nFrom: Sam\nSent: Monday\nTo: Boris\nSubject: Plan\n\nFriday?</pre>`)?.shown).toBe("Yes");
  });

  it("Yahoo", () => {
    const quoted = `<div class="yahoo_quoted"><div style="font-size:13px"><div>On Monday, 2 November 2026, Sam &lt;sam@x.com&gt; wrote:</div><div><br></div><div>Friday?</div></div></div>`;
    expect(fold(`<div>Yes</div><div><br></div>${quoted}`)).toEqual({ hidden: "On Monday, 2 November 2026, Sam <sam@x.com> wrote:Friday?", shown: "Yes" });
    expect(fold(`<div>Yes</div>${quoted}<div>PS: Lunch?</div>`)?.shown).toBe("YesPS: Lunch?");
  });

  it("other languages", () => {
    expect(fold(`<pre>Ja\n\nAm 02.11.2026 um 10:00 schrieb Sam:\n&gt; Freitag?</pre>`)?.shown).toBe("Ja");
    const de = `<b>Von:</b> Sam<br><b>Gesendet:</b> Montag<br><b>An:</b> Boris<br><b>Betreff:</b> Plan`;
    expect(fold(`<p>Ja</p><div id="divRplyFwdMsg">${de}</div><p>Freitag?</p>`)?.shown).toBe("Ja");
  });

  it("Gmail's introduction, wrapped or in any language", () => {
    for (const attr of ["On Mon, 2 Nov 2026 at 10:00, Sam Someone<br>&lt;sam@x.com&gt; wrote:<br>", "2026年11月2日(月) 10:00 Sam &lt;sam@x.com&gt;:<br>", "2026年11月2日 Sam 写道："]) {
      expect(fold(`<p>Yes</p><div class="gmail_quote"><div class="gmail_attr">${attr}</div><blockquote>Friday?</blockquote></div>`)?.shown).toBe("Yes");
    }
  });

  it("only the text it's in, when more follows", () => {
    expect(fold(`<div class="PlainText">Yes<br>\nOn 2 Nov, Sam wrote:<br>\n&gt; Friday?</div><p>And one more thing</p>`)?.shown).toBe("YesAnd one more thing");
  });

  it("a quote above the answer, which stays", () => {
    expect(fold(`<blockquote type="cite">Friday?</blockquote><p>Yes</p>`)).toEqual({ hidden: "Friday?", shown: "Yes" });
  });

  it.each([
    ["no quote", `<p>Hello</p><blockquote>To be or not to be</blockquote>`],
    ["a message with nothing of its own", `<div><br></div><div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div><p>Friday?</p>`],
    ["a Gmail forward", `<p>FYI</p><div class="gmail_quote"><div class="gmail_attr">---------- Forwarded message ---------<br>From: Sam</div><p>Friday?</p></div>`],
    ["answers between quoted parts", `<p>See below</p><blockquote type="cite">Friday?</blockquote><p>Yes</p><blockquote type="cite">Lunch?</blockquote><p>No</p>`],
    ["answers inside a Gmail quote", `<p>See below</p><div class="gmail_quote"><div>On 2 Nov, Sam wrote:</div><blockquote>Friday?</blockquote><div>Yes</div><blockquote>Lunch?</blockquote><div>No</div></div>`],
    ["answers between plain-text quotes", `<pre>See below\n&gt; Friday?\nYes\n&gt; Lunch?\nNo</pre>`],
    ["a plain-text answer below the quote", `<pre>&gt; Friday?\nYes</pre>`],
    ["a design's own lines", `<p>Sale</p><hr style="width:98%"><div style="border-top:solid #e1e1e1 1px">Terms</div>`],
    ["a line without a header block under it", `<p>Hi</p><hr style="display:inline-block;width:98%"><p>The second half of my message</p>`],
    ["a named place with no header block", `<p>Hi</p><div id="divRplyFwdMsg"><p>My own text</p></div>`],
    ["Outlook's empty marker", `<p>Hi</p><div id="appendonsend"></div>`],
    ["an answer that says it's in Outlook's quote", `<p>Hi Sam, answers below in red.</p><div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div><p>Friday?</p><p style="color:red">Yes</p>`],
    ["comments the sender mentions", `<p>See my comments inline</p><div class="gmail_quote"><div>On 2 Nov, Sam wrote:</div><blockquote>Friday? Yes</blockquote></div>`],
    ["an answer the sender speaks of over two lines", `<p>Hi Sam,<br>Responses in<br>red.</p><div id="divRplyFwdMsg">${OUTLOOK_HEAD}</div><p>Friday?</p><p style="color:red">Yes</p>`],
    ["an answer under Gmail's introduction, in the same element", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">On 2 Nov, Sam wrote:<br>Yes, Friday</div><blockquote>Friday?</blockquote></div>`],
    ["an answer above it", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">Yes, Friday<br>On 2 Nov, Sam wrote:</div><blockquote>Friday?</blockquote></div>`],
    ["an answer before it, on its line", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">Yes, Friday. On 2 Nov, Sam wrote:</div><blockquote>Friday?</blockquote></div>`],
    ["an answer before an introduction without a name", `<p>Hi</p><div class="gmail_quote"><div>Yes, Friday. On 2 Nov, Sam wrote:</div><blockquote>Friday?</blockquote></div>`],
    ["a picture under it", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">On 2 Nov, Sam wrote:<br><img src="data:,"></div><blockquote>Friday?</blockquote></div>`],
    ["a picture under an introduction without a name", `<p>Hi</p><div class="gmail_quote"><div>On 2 Nov, Sam wrote:</div><img src="data:,"><blockquote>Friday?</blockquote></div>`],
    ["an answer after it, on its line", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">On 2 Nov, Sam wrote: Yes, Friday</div><blockquote>Friday?</blockquote></div>`],
    ["an answer before the quote, in its container", `<p>Hi</p><div class="gmail_quote"><div class="gmail_attr">On 2 Nov, Sam wrote:</div><div>Yes, Friday</div><blockquote>Friday?</blockquote></div>`],
    ["a Gmail forward with a quote in it", `<p>FYI</p><div class="gmail_quote"><div class="gmail_attr">---------- Forwarded message ---------<br>From: Sam</div><blockquote>Friday?</blockquote></div>`],
    ["an Apple Mail forward", `<p>FYI</p><blockquote type="cite">Begin forwarded message:<br>From: Sam<br>Friday?</blockquote>`],
    ["a Yahoo quote that doesn't say so", `<p>Hi</p><div class="yahoo_quoted"><div>My own text</div></div>`],
    ["amounts in plain text", `<pre>We only take orders of\n&gt; €500</pre>`],
    ["the sender's own list and its introduction", `<pre>Our prices from 2 Nov 2026:\n&gt; €500\n&gt; €600</pre>`],
    ["an Original Message line that's only talked about", `<pre>It says\n-----Original Message-----\nabove every reply</pre>`],
    ["an ordinary element with an id", `<p>Sale</p><div id="x" style="color:red">Terms</div>`],
  ])("leaves %s alone", (_, html) => {
    expect(fold(html)).toBeNull();
    expect(document.body.innerHTML).toContain(html.slice(0, 12)); // untouched
  });

  it("a picture counts as something of its own", () => {
    expect(fold(`<img src="data:,"><blockquote type="cite">Friday?</blockquote>`)?.hidden).toBe("Friday?");
  });
});

it("knows forwards by their subject", () => {
  expect(["FW: Plan", "Fwd: Plan", "WG: Plan", " fw: x"].every(isForward)).toBe(true);
  expect(["RE: FW: Plan", "Plan", "Forward: march"].some(isForward)).toBe(false);
});
