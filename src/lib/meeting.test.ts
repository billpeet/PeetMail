import { expect, test } from "vitest";
import { bareSubject, guestsOf } from "./meeting";

const me = (...mine: string[]) => (a: string) => mine.includes(a.toLowerCase());
const p = (address: string | null, name: string | null = null) => ({ name, address });

test("everyone on the message but you is invited; Cc is optional; nobody twice", () => {
  const m = { fromName: "Priya Nair", fromAddress: "priya@x.com", to: [p("Me@x.com", "Me"), p("sam@x.com", "sam@x.com"), p(null, "Undisclosed recipients")], cc: [p("PRIYA@x.com"), p("olu@y.com", "Olu")] };
  expect(guestsOf(m, me("me@x.com"))).toEqual([
    { name: "Priya Nair", address: "priya@x.com", optional: false, response: null },
    { name: null, address: "sam@x.com", optional: false, response: null },
    { name: "Olu", address: "olu@y.com", optional: true, response: null },
  ]);
});

test("a message of your own invites who it was to", () => {
  expect(guestsOf({ fromName: "Me", fromAddress: "me@x.com", to: [p("sam@x.com")], cc: [] }, me("me@x.com", "me@home.example")).map((g) => g.address)).toEqual(["sam@x.com"]);
});

test("the title is the subject without its RE and FW", () => {
  expect(bareSubject("RE: Fwd: re: Budget re: 2027")).toBe("Budget re: 2027");
  expect(bareSubject("Report")).toBe("Report");
});
