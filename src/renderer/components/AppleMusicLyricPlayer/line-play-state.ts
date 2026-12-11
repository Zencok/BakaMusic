interface ITimedLine {
    startTime: number;
    endTime: number;
}

interface ILineObject<T extends ITimedLine> {
    getLine: () => T;
    getElement: () => { dataset: DOMStringMap };
}

interface ILineGroup<T extends ITimedLine> {
    mainLine: ILineObject<T>;
    bgLine?: ILineObject<T>;
}

/** Line chrome changes only at line boundaries; avoid walking all lines per frame. */
export function createLinePlayStateSynchronizer<T extends ITimedLine>(
    getTiming: (line: T) => string,
) {
    let previousGroups: ILineGroup<T>[] | undefined;
    let previousTime = Number.NEGATIVE_INFINITY;
    let nextBoundary = Number.NEGATIVE_INFINITY;

    return (groups: ILineGroup<T>[] | undefined, currentTimeMs: number) => {
        if (!groups?.length || !Number.isFinite(currentTimeMs)) {
            return;
        }
        if (
            groups === previousGroups
            && currentTimeMs >= previousTime
            && currentTimeMs < nextBoundary
        ) {
            previousTime = currentTimeMs;
            return;
        }

        previousGroups = groups;
        previousTime = currentTimeMs;
        nextBoundary = Infinity;
        const syncLine = (lineObject: ILineObject<T>) => {
            const line = lineObject.getLine();
            const playState = line.endTime <= currentTimeMs
                ? "played"
                : line.startTime <= currentTimeMs ? "current" : "future";
            const element = lineObject.getElement();
            const timing = getTiming(line);
            if (element.dataset.lyricPlayState !== playState) {
                element.dataset.lyricPlayState = playState;
            }
            if (element.dataset.lyricTiming !== timing) {
                element.dataset.lyricTiming = timing;
            }
            if (line.startTime > currentTimeMs) {
                nextBoundary = Math.min(nextBoundary, line.startTime);
            }
            if (line.endTime > currentTimeMs) {
                nextBoundary = Math.min(nextBoundary, line.endTime);
            }
        };
        for (const group of groups) {
            syncLine(group.mainLine);
            if (group.bgLine) {
                syncLine(group.bgLine);
            }
        }
    };
}
