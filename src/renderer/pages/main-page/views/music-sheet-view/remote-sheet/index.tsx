import MusicSheet from "@/renderer/core/music-sheet";
import { useLocation, useParams } from "react-router-dom";
import usePluginSheetMusicList from "./hooks/usePluginSheetMusicList";
import MusicSheetlikeView from "@/renderer/components/MusicSheetlikeView";
import MusicSheetFavoriteOption from "@/renderer/components/MusicSheetFavoriteOption";

export default function RemoteSheet() {
    const { platform, id } = useParams() ?? {};
    const location = useLocation();
    const routeState = location.state as {
        sheetItem?: IMusic.IMusicSheetItem;
    } | null;

    const starredSheets = MusicSheet.frontend.useAllStarredSheets();
    const targetId = routeState?.sheetItem?.id ?? id;
    const savedSheet = starredSheets.find((item) => item.platform === platform && item.id === targetId) as IMusic.IMusicSheetItem | undefined;
    const importedSheet = savedSheet?.isImported ? savedSheet : routeState?.sheetItem;

    const [state, sheetItem, musicList, getSheetDetail, error] = usePluginSheetMusicList(
        platform ?? "",
        id ?? "",
        importedSheet,
    );
    return (
        <MusicSheetlikeView
            musicSheet={sheetItem}
            musicList={musicList}
            state={state}
            error={error}
            onLoadMore={() => {
                getSheetDetail();
            }}
            options={sheetItem ? (
                <MusicSheetFavoriteOption
                    musicSheet={sheetItem}
                    type="sheet"
                ></MusicSheetFavoriteOption>
            ) : null}
        />
    );
}
