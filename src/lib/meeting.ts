// A meeting made from a conversation (E): its title and who's invited.
import type { EditAttendee, MessageRow, Recipient } from "./api";

/** A subject without the "RE:" and "FW:" in front. */
export const bareSubject = (subject: string) => subject.replace(/^((re|fw|fwd):\s*)+/i, "");

/** Everyone on a message but you: who wrote it and who it's to, then those in Cc as optional. */
export function guestsOf(m: Pick<MessageRow, "fromName" | "fromAddress" | "to" | "cc">, isMe: (address: string) => boolean): EditAttendee[] {
  const seen = new Set<string>();
  const guests = (list: Recipient[], optional: boolean): EditAttendee[] =>
    list.flatMap(({ name, address }) => {
      const key = address?.toLowerCase();
      if (!address || !key || seen.has(key) || isMe(address)) return [];
      seen.add(key);
      return [{ name: name && name.toLowerCase() !== key ? name : null, address, optional, response: null }];
    });
  return [...guests([{ name: m.fromName, address: m.fromAddress }, ...m.to], false), ...guests(m.cc, true)];
}
