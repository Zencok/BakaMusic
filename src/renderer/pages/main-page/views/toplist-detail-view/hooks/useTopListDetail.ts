import PluginManager from "@shared/plugin-manager/renderer";
import { getMediaPrimaryKey } from "@/common/media-util";
import useCursorPage from "@renderer/utils/use-cursor-page";

export default function useTopListDetail(toplist: IMusic.IMusicSheetItem | null, platform: string) {
    const entity = toplist ? { ...toplist, platform, type: "chart", kind: "chart" } : undefined;
    const [snapshot, load] = useCursorPage<IMusic.IMusicItem, IMusic.IMusicSheetItem>(
        entity ? getMediaPrimaryKey(entity) : "",
        async (cursor) => {
            if (!entity) return { items: [], nextCursor: null };
            const page = await PluginManager.invoke(entity, "collections.members", { entity, kind: "music", cursor, limit: 50 });
            return { ...page, items: page.items as IMusic.IMusicItem[] };
        }, entity, entity?.musicList ?? [], Boolean(entity && platform),
    );
    return [snapshot.entity ? { ...snapshot.entity, musicList: snapshot.items } : null, snapshot.status, load, snapshot.error] as const;
}
