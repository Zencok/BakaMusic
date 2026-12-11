import PluginManager from "@shared/plugin-manager/renderer";
import useCursorPage from "@renderer/utils/use-cursor-page";
import { getMediaPrimaryKey } from "@/common/media-util";

export default function useAlbumDetail(album: IAlbum.IAlbumItem | null) {
    const entity = album ? { ...album, type: "album", kind: "album" } : null;
    const [snapshot, load] = useCursorPage<IMusic.IMusicItem, IAlbum.IAlbumItem>(
        album ? getMediaPrimaryKey(album) : "",
        async (cursor) => {
            if (!entity) return { items: [], nextCursor: null };
            const metadata = cursor === null && PluginManager.isSupportFeatureMethod(entity.platform, "collections.get") ? await PluginManager.invoke(entity, "collections.get", { entity }) : null;
            const page = await PluginManager.invoke(entity, "collections.members", { entity, kind: "music", cursor, limit: 50 });
            return { ...page, items: page.items as IMusic.IMusicItem[], entity: metadata ?? page.entity };
        }, entity ?? undefined, album?.musicList ?? [], Boolean(album?.platform && album.id !== undefined && album.id !== null && album.id !== ""),
    );
    return [snapshot.status, snapshot.entity ?? entity, snapshot.items, load, snapshot.error] as const;
}
