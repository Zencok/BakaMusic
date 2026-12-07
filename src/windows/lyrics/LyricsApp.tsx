import { useEffect, useState } from "react";
import { hostApi, type PlaybackSnapshot } from "@host/index";

export default function LyricsApp() {
    const [snapshot, setSnapshot] = useState<PlaybackSnapshot | null>(null);
    const [locked, setLocked] = useState(false);

    useEffect(() => {
        void hostApi.playbackSnapshot().then(setSnapshot).catch(() => undefined);
        const unlisten = hostApi.onPlaybackSnapshot(setSnapshot);
        return () => {
            void unlisten.then((fn) => fn());
        };
    }, []);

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
            <p className="baka-lyrics-window__line">
                {snapshot?.state === "playing" ? "正在播放..." : "BakaMusic 桌面歌词"}
            </p>
        </div>
    );
}
