const MAX_BACKGROUND_EDGE = 480;
export const BACKGROUND_FPS = 30;

/** This surface is intentionally blurred; text and covers keep native resolution. */
export function backgroundRenderScale(width: number, height: number, pixelRatio: number) {
    const edge = Math.max(1, width, height);
    const ratio = Number.isFinite(pixelRatio) && pixelRatio > 0 ? pixelRatio : 1;
    // The renderer rounds up. Leave a subpixel margin for floating-point error.
    return Math.min(1, (MAX_BACKGROUND_EDGE - 0.001) / (edge * ratio));
}
