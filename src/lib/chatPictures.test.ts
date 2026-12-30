import { expect, it, vi } from "vitest";
import { Pictures } from "./chatPictures";

it("fetches a picture once, then has it without waiting, per account", async () => {
  const fetch = vi.fn(async (id: string, url: string) => `${id}:${url}`);
  const p = new Pictures(fetch);
  expect(p.now("teams:1", "a")).toBeUndefined();
  expect(await Promise.all([p.load("teams:1", "a"), p.load("teams:1", "a")])).toEqual(["teams:1:a", "teams:1:a"]);
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(p.now("teams:1", "a")).toBe("teams:1:a");
  expect(p.now("teams:2", "a")).toBeUndefined();
});

it("drops the ones not seen for longest when it's full", async () => {
  const p = new Pictures(async () => "x".repeat(10), 20);
  await p.load("teams:1", "a");
  await p.load("teams:1", "b");
  p.now("teams:1", "a");
  await p.load("teams:1", "c");
  expect(["a", "b", "c"].map((u) => p.now("teams:1", u) !== undefined)).toEqual([true, false, true]);
});

it("asks again for one that failed", async () => {
  const fetch = vi.fn().mockRejectedValueOnce("offline").mockResolvedValueOnce("data");
  const p = new Pictures(fetch);
  await expect(p.load("teams:1", "a")).rejects.toBe("offline");
  expect(await p.load("teams:1", "a")).toBe("data");
});
