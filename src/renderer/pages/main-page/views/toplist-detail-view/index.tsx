import useTopListDetail from "./hooks/useTopListDetail";
import { useLocation, useParams } from "react-router-dom";
import MusicSheetlikeView from "@/renderer/components/MusicSheetlikeView";
import MusicSheetFavoriteOption from "@/renderer/components/MusicSheetFavoriteOption";

export default function TopListDetailView() {
    const params = useParams();
    const location = useLocation();
    const routeToplist = (location.state as { toplist?: IMusic.IMusicSheetItem } | null)?.toplist
        ?? (history.state as { usr?: { toplist?: IMusic.IMusicSheetItem } } | null)?.usr?.toplist
        ?? null;
    const [topListDetail, state, loadMore, error] = useTopListDetail(
        routeToplist,
        params?.platform ?? "",
    );
    const musicSheet = topListDetail ?? {
        platform: params?.platform ?? "",
        id: "",
        title: "",
        musicList: [],
    };

    return (
        <div id="page-container" className="page-container">
            <MusicSheetlikeView
                musicSheet={musicSheet}
                musicList={topListDetail?.musicList ?? []}
                state={state}
                error={error}
                onLoadMore={loadMore}
                options={topListDetail ? (
                    <MusicSheetFavoriteOption
                        musicSheet={topListDetail}
                        type="toplist"
                    ></MusicSheetFavoriteOption>
                ) : null}
            />
        </div>
    );
}
