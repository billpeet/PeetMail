import { describe, expect, it } from "vitest";
import { stepZoom, wheelZoom } from "./zoom";

describe("zoom", () => {
  it("goes up and down a browser's steps, and stops at the ends", () => {
    expect([stepZoom(100, 1), stepZoom(100, -1)]).toEqual([110, 90]);
    expect([stepZoom(300, 1), stepZoom(50, -1)]).toEqual([300, 50]);
    expect([stepZoom(105, 1), stepZoom(105, -1)], "from between two").toEqual([110, 100]);
  });

  it("takes a notch of the wheel as a step, and a trackpad's many small moves as few", () => {
    const steps: number[] = [];
    const on = wheelZoom((by) => steps.push(by));
    let kept = 0;
    const wheel = (deltaY: number, timeStamp: number, over = {}) => on({ ctrlKey: true, deltaY, deltaMode: 0, timeStamp, preventDefault: () => kept++, ...over } as never);
    wheel(-120, 0);
    wheel(100, 10);
    wheel(3, 1000, { deltaMode: 1 });
    expect(steps).toEqual([1, -1, -1]);
    for (let i = 0; i < 12; i++) wheel(-10, 2000 + i * 10);
    expect(steps).toEqual([1, -1, -1, 1, 1]);
    expect(kept, "the window itself never zooms").toBe(15);
    wheel(-120, 9000, { ctrlKey: false });
    expect([steps.length, kept]).toEqual([5, 15]);
  });
});
