import { describe, expect, it } from "vitest";
import { mergeFiles } from "./draftFiles";

const file = (id: number, contentId?: string) => ({ id, name: `${id}.txt`, mime: "", size: 1, contentId });
const [a, b, c, d] = [1, 2, 3, 4].map((id) => file(id));

describe("mergeFiles", () => {
  it("takes what was attached or taken out elsewhere, and keeps what was done here", () => {
    expect(mergeFiles([a, b], [a, b], [a, b, c])).toEqual({ files: [a, b, c], came: [c] });
    expect(mergeFiles([a, b], [a, b], [b])).toEqual({ files: [b], came: [] });
    // Here `a` was taken out and `d` attached; elsewhere `c` came.
    expect(mergeFiles([b, d], [a, b], [a, b, c])).toEqual({ files: [b, d, c], came: [c] });
  });

  it("is nothing when nothing changed elsewhere", () => {
    expect(mergeFiles([b, d], [a, b], [a, b])).toBeNull();
  });

  it("leaves pictures to the text", () => {
    const picture = file(5, "pic@host");
    expect(mergeFiles([picture], [picture], [file(6, "other@host")])).toBeNull();
  });
});
