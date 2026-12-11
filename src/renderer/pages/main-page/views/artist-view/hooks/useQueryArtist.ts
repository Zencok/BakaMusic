import PluginManager from "@shared/plugin-manager/renderer";
import { getMediaPrimaryKey } from "@/common/media-util";
import useCursorPage from "@renderer/utils/use-cursor-page";

export default function useQueryArtist(artist: IArtist.IArtistItem, kind: IArtist.ArtistMediaType) {
    const entity = { ...artist, type: "artist", kind: "artist" };
    const [snapshot, load] = useCursorPage<IMedia.SupportMediaItem[typeof kind]>(
        JSON.stringify([getMediaPrimaryKey(artist), kind]),
        async (cursor) => {
            const result = await PluginManager.invoke(entity, "collections.members", { entity, kind, cursor, limit: 50 });
            return { ...result, items: result.items as IMedia.SupportMediaItem[typeof kind][] };
        }, undefined, [], Boolean(artist.platform && artist.id !== undefined && artist.id !== null && artist.id !== ""),
    );
    return { data: snapshot.items, state: snapshot.status, error: snapshot.error, load };
}
