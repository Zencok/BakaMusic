import { useEffect, useState } from "react";
import { hostApi, type NowPlayingState, type PlaybackSnapshot } from "@host/index";

export default function LyricsApp() {
    const [nowPlaying, setNowPlaying] = useState<NowPlayingState>({});
    const [snapshot, setSnapshot] = useState<PlaybackSnapshot | null>(null);
    const [locked, setLocked] = useState(false);

    useEffect(() => {
        void hostApi.playbackGetNowPlaying().then(setNowPlaying).catch(() => undefined);
        void hostApi.playbackSnapshot().then(setSnapshot).catch(() => undefined);
        const unlistenNow = hostApi.onNowPlaying(setNowPlaying);
        const unlistenSnap = hostApi.onPlaybackSnapshot(setSnapshot);
        return () => {
            void unlistenNow.then((fn) => fn());
            void unlistenSnap.then((fn) => fn());
        };
    }, []);

    const mainLine =
        nowPlaying.currentLyricLine ||
        (nowPlaying.track
            ? `${nowPlaying.track.title} - ${nowPlaying.track.artist ?? ""}`
            : snapshot?.state === "playing"
                ? "正在播放..."
                : "BakaMusic 桌面歌词");

    return (
        <div className="baka-lyrics-window" data-tauri-drag-region>
            <div className="baka-lyrics-window__toolbar">
                <button
                    type="button"
                    onClick={() => {
                        const next = !locked;
                        setLocked(next);
                        void hostApi.setLyricsClickThrough(next);
                    }}
                >
                    {locked ? "已锁定穿透" : "锁定穿透"}
                </button>
            </div>
            <p className="baka-lyrics-window__line">{mainLine}</p>
            {nowPlaying.currentLyricTranslation ? (
                <p className="baka-lyrics-window__sub">{nowPlaying.currentLyricTranslation}</p>
            ) : null}
        </div>
    );
}
