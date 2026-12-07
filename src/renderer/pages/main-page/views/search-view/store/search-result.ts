/** 搜索状态 */

import { RequestStateCode } from "@/common/constant";
import Store from "@/common/store";

interface ISearchResult<T extends IMedia.SupportMediaType> {
    /** 当前页码 */
    nextCursor?: string | null;
    /** 搜索词 */
    query?: string;
    /** 搜索状态 */
    state: RequestStateCode;
    /** 失败错误信息 */
    error?: string;
    /** 数据 */
    data: IMedia.SupportMediaItem[T][];
}

type ISearchResults<
    T extends keyof IMedia.SupportMediaItem = IMedia.SupportMediaType,
> = {
    [K in T]: Record<string, ISearchResult<K>>;
};

/** 初始值 */
const initSearchResults: ISearchResults = {
    music: {},
    album: {},
    artist: {},
    sheet: {},
    lyric: {},
};

/** key: pluginhash value: searchResult */
const searchResultsStore = new Store(initSearchResults);

const currentMediaTypeStore = new Store<IMedia.SupportMediaType>("music");

export { searchResultsStore, currentMediaTypeStore };
