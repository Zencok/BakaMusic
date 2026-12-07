import { useEffect, useState } from "react";
import { hostApi, type NowPlayingState, type PlaybackSnapshot } from "@host/index";

export default function MiniApp() {
    const [nowPlaying, setNowPlaying] = useState<NowPlayingState>({});
    const [snapshot, setSnapshot] = useState<PlaybackSnapshot | null>(null);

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

    const track = nowPlaying.track;
    const isPlaying = snapshot?.state === "playing";

    return (
        <div className="baka-mini-window" data-tauri-drag-region>
            <div className="baka-mini-window__cover">
                {track?.artwork ? <img src={track.artwork} alt={track.title} /> : <span>♪</span>}
            </div>
            <div className="baka-mini-window__meta">
                <strong>{track?.title ?? "BakaMusic"}</strong>
                <span>{track?.artist ?? snapshot?.state ?? "idle"}</span>
            </div>
            <div className="baka-mini-window__controls">
                <button
                    type="button"
                    onClick={() =>
                        void hostApi.playbackCommand({
                            operation: isPlaying ? "pause" : "play",
                            sourceId: snapshot?.sourceId ?? "",
                        })
                    }
                >
                    {isPlaying ? "⏸" : "▶"}
                </button>
                <button type="button" onClick={() => void hostApi.windowToggle("main")}>
                    主窗
                </button>
            </div>
        </div>
    );
}
