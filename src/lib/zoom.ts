// How large messages are shown (Ctrl+= and Ctrl+-, Ctrl and the wheel): a browser's steps, in percent.

export const ZOOM_STEPS = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];

/** The next step up or down from `zoom`; the same at either end. */
export function stepZoom(zoom: number, by: 1 | -1): number {
  return (by > 0 ? ZOOM_STEPS.find((z) => z > zoom) : ZOOM_STEPS.findLast((z) => z < zoom)) ?? zoom;
}

/**
 * Turns Ctrl+wheel into steps: a notch of a mouse wheel is one, and so is as much of a
 * trackpad's pinch, which comes as many small moves.
 */
export function wheelZoom(step: (by: 1 | -1) => void): (e: WheelEvent) => void {
  const NOTCH = 50;
  let moved = 0;
  let last = 0;
  return (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault(); // or the whole window would zoom, where the webview does that
    if (e.timeStamp - last > 300 || Math.sign(e.deltaY) !== Math.sign(moved)) moved = 0;
    last = e.timeStamp;
    // Lines or pages, in some engines: each is at least a notch.
    moved += e.deltaMode === 0 ? e.deltaY : Math.sign(e.deltaY) * NOTCH;
    if (Math.abs(moved) < NOTCH) return;
    step(moved < 0 ? 1 : -1);
    moved = 0;
  };
}
