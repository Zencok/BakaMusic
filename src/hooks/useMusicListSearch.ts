import { useDeferredValue, useMemo } from "react";
import { createListSearch } from "@/common/search-matcher";
import useAppConfig from "./useAppConfig";

/** Share filtering and defer query work while the input keeps its urgent update. */
export default function useMusicListSearch(
    musicList: IMusic.IMusicItem[],
    query: string,
    includeLocalPath = false,
) {
    const caseSensitive = useAppConfig("playMusic.caseSensitiveInSearch") === true;
    const deferredQuery = useDeferredValue(query);
    const search = useMemo(() => createListSearch<IMusic.IMusicItem>((item) => [
        item.title,
        item.artist,
        item.album,
        item.platform,
        ...(includeLocalPath ? [item.$$localPath] : []),
    ]), [includeLocalPath]);
    const filterMusicList = useMemo(() => deferredQuery.trim()
        ? search(musicList, deferredQuery, { caseSensitive })
        : null, [musicList, deferredQuery, caseSensitive, search]);

    return { filterMusicList, isPending: query !== deferredQuery };
}
