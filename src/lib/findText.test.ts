// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import { MARK, markText, unmark } from "./findText";

/** The text of each match, its pieces joined with "|". */
function find(html: string, query: string): string[] {
  document.body.innerHTML = html;
  const found = markText(document.body, query).map((m) => m.map((x) => x.textContent).join("|"));
  unmark(document.body);
  expect(document.body.innerHTML, "taken out again").toBe(html);
  return found;
}

describe("finding text in a message", () => {
  it("without case or accents, in order", () => {
    expect(find("<p>Budget and BUDGET</p><p>the budgets</p>", "budget")).toEqual(["Budget", "BUDGET", "budget"]);
    expect(find("<p>Café, cafe</p>", "CAFÉ")).toEqual(["Café", "cafe"]);
    expect(find("<p>각 가 간</p>", "각")).toEqual(["각"]);
    expect(find("<p>Cafe\u0301 au lait</p>", "café au")).toEqual(["Cafe\u0301 au"]);
  });

  it("across formatting, but not from one line or cell to the next", () => {
    expect(find("<p>the <b>final</b> plan</p>", "the final plan")).toEqual(["the |final| plan"]);
    expect(find("<p>the final</p><p>plan</p>", "final plan")).toEqual([]);
    expect(find("<table><tbody><tr><td>final</td><td>plan</td></tr></tbody></table>", "finalplan")).toEqual([]);
    expect(find("final<br>plan", "final plan")).toEqual([]);
  });

  it("with spaces as they show, and past characters nobody sees", () => {
    expect(find("<p>the\n    final&nbsp;plan</p>", " the  final plan ")).toEqual(["the\n    final\u00a0plan"]);
    expect(find("<p>un\u00adsub\u200bscribe</p>", "unsubscribe")).toEqual(["un\u00adsub\u200bscribe"]);
  });

  it("not in styles, and nothing for an empty search", () => {
    expect(find("<style>.plan{}</style><p>x</p>", "plan")).toEqual([]);
    expect(find("<p>plan</p>", "  ")).toEqual([]);
  });

  it("matches that follow each other don't overlap", () => {
    expect(find("<p>aaaa</p>", "aa")).toEqual(["aa", "aa"]);
  });

  it("marks can be told from the sender's own", () => {
    document.body.innerHTML = "<p><mark>plan</mark></p>";
    markText(document.body, "plan");
    expect(document.querySelectorAll(`[${MARK}]`)).toHaveLength(1);
    unmark(document.body);
    expect(document.body.innerHTML).toBe("<p><mark>plan</mark></p>");
  });
});
