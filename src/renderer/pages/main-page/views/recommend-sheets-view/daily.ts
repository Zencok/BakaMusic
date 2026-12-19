export interface DailyResult {
    state: IPlugin.DailyPage["state"] | "error" | "loading";
    sheet?: IMusic.IMusicSheetItem;
    refreshAt?: number;
    title?: string;
}

export function dailyResult(page: IPlugin.DailyPage, platform: string, now = Date.now()): DailyResult {
    if (page.state !== "ready") return { state: page.state };
    const { sheetItem, refreshAt } = page;
    if (sheetItem?.id == null || sheetItem.id === "" || !refreshAt || !Number.isFinite(refreshAt)) {
        return { state: "error" };
    }
    if (refreshAt <= now) return { state: "updating" };

    // The host stamps top-level items, but not nested sheets or tracks.
    const source = { platform, $pluginDelegateHash: platform };
    const tracks = sheetItem.musicList?.length ? sheetItem.musicList
        : page.nextCursor == null ? page.items : [];
    return {
        state: "ready",
        refreshAt,
        title: typeof page.title === "string" ? page.title : undefined,
        sheet: {
            ...sheetItem,
            ...source,
            musicList: tracks?.length
                ? tracks.map((track) => ({ ...(track as IMusic.IMusicItem), ...source }))
                : undefined,
        },
    };
}

export function retainLeaving(previous: IPlugin.IPluginDelegate[], active: IPlugin.IPluginDelegate[]) {
    const rows = [...active];
    previous.forEach((plugin, index) => {
        if (!active.some((item) => item.id === plugin.id)) rows.splice(index, 0, plugin);
    });
    return rows;
}

interface DailySession {
    revision: number;
    result: DailyResult;
    expires: number;
    pending?: Promise<void>;
}

// Keep requests alive across route changes. Registry revisions include account
// changes, plugin replacement and changes to provider settings.
const sessions = new Map<string, DailySession>();

export function dailySession(
    id: string,
    revision: number,
    load: () => Promise<IPlugin.DailyPage>,
    force = false,
): DailySession {
    for (const [key, session] of sessions) {
        if (session.revision !== revision) sessions.delete(key);
    }
    const old = sessions.get(id);
    if (!force && old?.revision === revision && (old.pending || old.expires > Date.now())) {
        return old;
    }
    // Keep status cards in place during background revalidation. Never
    // carry expired recommendations or results from another account forward.
    const result: DailyResult = !force && old && old.result.state !== "ready"
        ? old.result : { state: "loading" };
    const session: DailySession = { revision, result, expires: 0 };
    sessions.set(id, session);
    session.pending = load()
        .then((page) => {
            session.result = dailyResult(page, id);
        })
        .catch(() => {
            session.result = { state: "error" };
        })
        .finally(() => {
            session.expires = session.result.refreshAt ?? Date.now() + 60000;
            session.pending = undefined;
        });
    return session;
}
