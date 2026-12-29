// Email links (RFC 6068): `mailto:sam@x.com?subject=Hi&cc=kim@x.com`. Whoever made the link
// chose what's in it, so it only ever fills in a new message for you to read and send.

export type Mailto = { to: string; cc: string; bcc: string; subject: string; body: string };

export const isMailto = (href: string) => /^mailto:/i.test(href);

/** Percent-decoded, or as it is when that's malformed. A `+` is a plus (it's in addresses). */
function decode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

const oneLine = (s: string) => s.replace(/[\r\n\t]+/g, " ").trim();

/** The composer's address list, from the encoded one: commas between addresses aren't encoded. */
const addresses = (encoded: string) => encoded.split(",").map((a) => oneLine(decode(a))).filter(Boolean);

/** The parts a new message takes. Anything else in the link (attachments, other headers) is ignored. */
export function parseMailto(url: string): Mailto {
  const rest = url.replace(/^mailto:/i, "").replace(/#.*$/, "");
  const q = rest.indexOf("?");
  const to = addresses(q < 0 ? rest : rest.slice(0, q));
  const cc: string[] = [];
  const bcc: string[] = [];
  let subject = "";
  const body: string[] = [];
  // Links written into HTML by hand often have `&amp;` twice encoded.
  for (const field of (q < 0 ? "" : rest.slice(q + 1)).replace(/&amp;/gi, "&").split("&")) {
    const eq = field.indexOf("=");
    if (eq < 0) continue;
    const value = field.slice(eq + 1);
    switch (decode(field.slice(0, eq)).toLowerCase()) {
      case "to": to.push(...addresses(value)); break;
      case "cc": cc.push(...addresses(value)); break;
      case "bcc": bcc.push(...addresses(value)); break;
      case "subject": subject = oneLine(decode(value)); break;
      case "body": body.push(decode(value).replace(/\r\n?/g, "\n")); break;
    }
  }
  return { to: to.join(", "), cc: cc.join(", "), bcc: bcc.join(", "), subject, body: body.join("\n") };
}

/** The email a mailing list's `mailto:` link asks for. The list's sender wrote it and it goes
 * out in your name, so: one recipient, a short text, and the dialog shows all of it first. */
export function unsubscribeMail(url: string): { to: string; subject: string; body: string } {
  const { to, subject, body } = parseMailto(url);
  return { to: to.split(",")[0].trim(), subject: subject.slice(0, 200) || "unsubscribe", body: body.trim().slice(0, 1000) || "unsubscribe" };
}
