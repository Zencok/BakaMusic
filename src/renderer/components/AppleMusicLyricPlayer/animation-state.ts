export function shouldRunLyricAnimation(
    hasLyricLines: boolean,
    playing: boolean,
    documentVisible: boolean,
): boolean {
    return hasLyricLines && playing && documentVisible;
}

/** Bound DOM/spring work on high-refresh displays without changing the media clock. */
export function createLyricFrameClock() {
    const interval = 1000 / 60;
    let previous: number | null = null;
    let next = 0;
    return (timestamp: number): number | null => {
        if (previous !== null && timestamp < next - 0.5) {
            return null;
        }
        const delta = previous === null ? 0 : Math.max(0, timestamp - previous);
        previous = timestamp;
        // Preserve the phase between display frames. After a stall, schedule
        // from now rather than executing a burst of obsolete catch-up frames.
        next = Math.max(next + interval, timestamp);
        if (next <= timestamp) {
            next = timestamp + interval;
        }
        return delta;
    };
}

/**
 * Advance AMLL springs enough for in-sight lines to enter the DOM while paused.
 * LyricLineGroup only calls show() from update(); without this, startup restore
 * leaves lyrics blank until the play-state RAF loop starts.
 */
export function settlePausedLyricLayout(
    update: (delta: number) => void,
    steps = 8,
    stepDeltaMs = 32,
): void {
    for (let i = 0; i < steps; i++) {
        update(stepDeltaMs);
    }
}
