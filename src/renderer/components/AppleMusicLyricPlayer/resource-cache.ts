interface ILyricResourceLine {
    teardownContent(): void;
}

interface ILyricResourceGroup {
    element: { parentElement: unknown };
    mainLine: ILyricResourceLine;
    bgLine?: ILyricResourceLine;
}

/** Retain a small scroll-back working set, rather than every line visited in a song. */
export class LyricResourceCache {
    private retained = new Set<ILyricResourceGroup>();
    private groups: readonly ILyricResourceGroup[] | undefined;
    private lastPrunedAt = -Infinity;

    constructor(private readonly detachedLimit = 8) {}

    prune(groups: readonly ILyricResourceGroup[], now: number, force = false) {
        if (groups !== this.groups) {
            this.groups = groups;
            this.retained.clear();
            force = true;
        }
        if (!force && now - this.lastPrunedAt < 500) {
            return;
        }
        this.lastPrunedAt = now;
        let attached = 0;
        for (const group of groups) {
            if (group.element.parentElement) {
                attached++;
                this.retained.delete(group);
                this.retained.add(group);
            }
        }
        let detached = this.retained.size - attached;
        for (const group of this.retained) {
            if (detached <= this.detachedLimit) {
                break;
            }
            if (!group.element.parentElement) {
                this.retained.delete(group);
                detached--;
            }
        }
        for (const group of groups) {
            if (!group.element.parentElement && !this.retained.has(group)) {
                group.mainLine.teardownContent();
                group.bgLine?.teardownContent();
            }
        }
    }

    clear() {
        this.retained.clear();
        this.groups = undefined;
        this.lastPrunedAt = -Infinity;
    }
}

interface IDisposableLyricPlayer {
    dispose(): void;
    resizeObserver: { disconnect(): void };
}

/** The upstream player disposes lines but leaves its container observer connected. */
export function disposeLyricPlayer(player: IDisposableLyricPlayer) {
    player.resizeObserver.disconnect();
    player.dispose();
}
