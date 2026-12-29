import { expect, it } from "vitest";
import { score } from "./fuzzy";

it("needs the letters in order, and prefers them early and together", () => {
  expect(score("Go to Done", "dog")).toBe(0);
  expect(score("Go to Done", "gtd")).toBeGreaterThan(0);
  expect(score("Done", "do")).toBeGreaterThan(score("Go to Done", "do"));
  expect(score("Snooze", "sno")).toBeGreaterThan(score("Send now or later", "sno"));
  expect(score("Anything", "")).toBe(1);
});
