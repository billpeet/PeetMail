import { describe, expect, it } from "vitest";
import { isMailto, parseMailto, unsubscribeMail } from "./mailto";

const empty = { to: "", cc: "", bcc: "", subject: "", body: "" };

describe("parseMailto", () => {
  it("takes an address on its own", () => {
    expect(parseMailto("mailto:sam@x.com")).toEqual({ ...empty, to: "sam@x.com" });
    expect(parseMailto("MAILTO:sam@x.com")).toEqual({ ...empty, to: "sam@x.com" });
    expect(parseMailto("mailto:")).toEqual(empty);
  });

  it("fills in everyone, the subject and the body", () => {
    expect(parseMailto("mailto:sam@x.com,kim@x.com?to=lee@x.com&cc=a@x.com&BCC=b@x.com&subject=Hi%20there%3F&body=One%0D%0ATwo%20%26%20three")).toEqual({
      to: "sam@x.com, kim@x.com, lee@x.com",
      cc: "a@x.com",
      bcc: "b@x.com",
      subject: "Hi there?",
      body: "One\nTwo & three",
    });
  });

  it("keeps plus signs: they're part of addresses, not spaces", () => {
    expect(parseMailto("mailto:sam+news@x.com?subject=1+1")).toEqual({ ...empty, to: "sam+news@x.com", subject: "1+1" });
  });

  it("can't start a header line of its own, and ignores attachments", () => {
    expect(parseMailto("mailto:sam@x.com%0D%0ABcc:evil@x.com?subject=Hi%0ABcc:%20evil@x.com&attach=/etc/passwd")).toEqual({
      ...empty,
      to: "sam@x.com Bcc:evil@x.com",
      subject: "Hi Bcc: evil@x.com",
    });
  });

  it("knows a field by its encoded name", () => {
    expect(parseMailto("mailto:sam@x.com?%73ubject=Hi&%62ody=Hello")).toEqual({ ...empty, to: "sam@x.com", subject: "Hi", body: "Hello" });
  });

  it("copes with bad encoding and &amp;", () => {
    expect(parseMailto("mailto:sam@x.com?subject=100%&amp;body=ok")).toEqual({ ...empty, to: "sam@x.com", subject: "100%", body: "ok" });
  });
});

it("knows an email link", () => {
  expect(isMailto("mailto:a@x.com")).toBe(true);
  expect(isMailto("https://x.com/?mailto:a")).toBe(false);
});

it("an unsubscribe email goes to one address, and stays short", () => {
  expect(unsubscribeMail("mailto:leave@list.example")).toEqual({ to: "leave@list.example", subject: "unsubscribe", body: "unsubscribe" });
  expect(unsubscribeMail("mailto:leave@list.example,boss@x.com?cc=all@x.com&subject=Remove&body=42")).toEqual({ to: "leave@list.example", subject: "Remove", body: "42" });
  const long = unsubscribeMail(`mailto:leave@list.example?subject=${"s".repeat(5000)}&body=${"b".repeat(5000)}`);
  expect([long.subject.length, long.body.length]).toEqual([200, 1000]);
});
