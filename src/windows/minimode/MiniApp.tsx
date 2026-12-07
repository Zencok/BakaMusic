import { useEffect, useState } from "react";
import { hostApi, type PlaybackSnapshot } from "@host/index";

export default function MiniApp() {
    const [snapshot, setSnapshot] = useState<PlaybackSnapshot | null>(null);

    useEffect(() => {
        void hostApi.playbackSnapshot().then(setSnapshot).catch(() => undefined);
        const unlisten = hostApi.onPlaybackSnapshot(setSnapshot);
        return () => {
            void unlisten.then((fn) => fn());
        };
    }, []);

    return (
        <div className="baka-mini-window" data-tauri-drag-region>
            <div className="baka-mini-window__meta">
                <strong>BakaMusic Mini</strong>
                <span>{snapshot?.state ?? "none"}</span>
            </div>
            <div className="baka-mini-window__controls">
                <button
                    type="button"
                    onClick={() =>
                        void hostApi.playbackCommand({
                            operation: snapshot?.state === "playing" ? "pause" : "play",
                            sourceId: snapshot?.sourceId ?? "",
                        })
                    }
                >
                    {snapshot?.state === "playing" ? "暂停" : "播放"}
                </button>
                <button type="button" onClick={() => void hostApi.windowToggle("main")}>
                    主窗口
                </button>
            </div>
        </div>
    );
}
