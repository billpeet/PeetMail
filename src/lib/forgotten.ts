// "You forgot the attachment": whether what you wrote mentions one. English only. It decides
// whether to ask before sending, so it leans towards asking; phrases about someone else's
// attachment ("your attachment", "no attachment") don't count.
import { docToText, type RichNode } from "./richtext";

const NOT_YOURS = /\b(?:no|without|any|your|their|his|her)\s+attachments?\b/gi;
const MENTION = /\b(?:attached|attaching|attachments?|enclosed)\b|\b(?:i|we)(?:['’]ll|\s+will|\s+can|\s+should)?\s+attach\b/i;

export function mentionsAttachment(text: string): boolean {
  return MENTION.test(text.replace(NOT_YOURS, " "));
}

/** The text you wrote: not your signature (a disclaimer often mentions attachments), nor what you quote. */
export function ownText(doc: RichNode): string {
  return docToText({ ...doc, content: doc.content?.filter((n) => n.type !== "signature" && n.type !== "blockquote") });
}
