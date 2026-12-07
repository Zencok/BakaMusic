import PluginManager from "@shared/plugin-manager/renderer";
import useCursorPage from "@renderer/utils/use-cursor-page";
import { useEffect, useMemo } from "react";
import { RequestStateCode } from "@/common/constant";

export interface RecommendTags {
    pinned?: IMusic.IMusicSheetItem[];
    data?: IMusic.IMusicSheetGroupItem[];
}

export function getRecommendTagGroups(tags: RecommendTags | null | undefined) {
    return [
        ...(tags?.pinned?.length ? [{ title: "", data: tags.pinned }] : []),
        ...(tags?.data ?? []),
    ];
}

interface IFlatRecommendTag extends IMedia.IUnique {
    group?: string;
}

export function normalizeRecommendTagGroups(items: Array<IMusic.IMusicSheetGroupItem | IMusic.IMusicSheetItem | IFlatRecommendTag>) {
    const groups = new Map<string, IMusic.IMusicSheetGroupItem>();
    const singles: IMusic.IMusicSheetItem[] = [];

    for (const item of items) {
        if (Array.isArray((item as IMusic.IMusicSheetGroupItem).data)) {
            const group = item as IMusic.IMusicSheetGroupItem;
            const key = group.title ?? "";
            const existing = groups.get(key);
            if (existing) {
                existing.data.push(...group.data);
            } else {
                groups.set(key, { ...group, data: [...group.data] });
            }
            continue;
        }

        const tag = item as IFlatRecommendTag;
        if (tag.group) {
            const group = groups.get(tag.group) ?? { title: tag.group, data: [] };
            group.data.push({ id: tag.id, title: tag.title ?? "" } as IMusic.IMusicSheetItem);
            groups.set(tag.group, group);
        } else {
            singles.push(item as IMusic.IMusicSheetItem);
        }
    }

    return { data: [...groups.values()], pinned: singles };
}

export default function useRecommendListTags(plugin: IPlugin.IPluginDelegate): RecommendTags | null {
    const supported = plugin.capabilities.includes("discovery.playlistTags");
    const [snapshot, load] = useCursorPage<IMusic.IMusicSheetGroupItem | IMusic.IMusicSheetItem>(
        JSON.stringify([plugin.id, plugin.version]),
        (cursor) => PluginManager.invoke(plugin, "discovery.playlistTags", { cursor, limit: 100 }),
        undefined, [], supported,
    );
    useEffect(() => {
        if (snapshot.status === RequestStateCode.PARTLY_DONE) void load();
    }, [load, snapshot.status]);
    return useMemo(() => {
        if (!supported) return { data: [] };
        // Category discovery is optional. A provider that advertises the
        // endpoint may still reject it for an anonymous or unconfigured
        // account; recommendations must remain usable through the default
        // tag in that case.
        if (snapshot.status === RequestStateCode.ERROR) return { data: [] };
        if (!snapshot.loaded) return null;
        return normalizeRecommendTagGroups(snapshot.items);
    }, [supported, snapshot.items, snapshot.loaded, snapshot.status]);
}
