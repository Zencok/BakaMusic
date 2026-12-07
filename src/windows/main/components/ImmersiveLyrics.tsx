import { useEffect, useRef } from "react";
import { appStore, useAppStore } from "@/stores/app-store";

export default function ImmersiveLyrics() {
    const store = useAppStore();
    const activeLineRef = useRef<HTMLButtonElement | null>(null);
    const track = store.queue[store.currentIndex] ?? null;
    const lines = store.lyrics?.lines ?? [];

    useEffect(() => {
        if (store.immersiveOpen && activeLineRef.current) {
            activeLineRef.current.scrollIntoView({ behavior: "smooth", block: "center" });
        }
    }, [store.activeLyricIndex, store.immersiveOpen]);

    if (!store.immersiveOpen) return null;

    const currentMs = store.snapshot.currentTime * 1000;

    return (
        <div className="baka-immersive" role="dialog" aria-label="沉浸式歌词页">
            {track?.artwork ? (
                <div
                    className="baka-immersive__backdrop"
                    style={{ backgroundImage: `url(${track.artwork})` }}
                />
            ) : null}

            <div className="baka-immersive__topbar">
                <button
                    type="button"
                    className="baka-ghost-btn"
                    onClick={() => appStore.setImmersiveOpen(false)}
                >
                    ↓ 收起歌词页
                </button>
                <span className="baka-badge">
                    {store.lyrics?.parserBackend === "rust" ? "Rust lyric_native 逐字解析" : "AMLL 视图"}
                </span>
            </div>

            <div className="baka-immersive__body">
                <div className="baka-immersive__artwork-col">
                    <div className="baka-immersive__cover">
                        {track?.artwork ? (
                            <img src={track.artwork} alt={track.title} />
                        ) : (
                            <span className="baka-cover-placeholder">♪</span>
                        )}
                    </div>
                    <h2>{track?.title ?? "未在播放"}</h2>
                    <p>{track?.artist ?? ""}{track?.album ? ` · ${track.album}` : ""}</p>
                </div>

                <div className="baka-immersive__lyrics-col">
                    {lines.length === 0 ? (
                        <p className="baka-muted">暂无同步歌词</p>
                    ) : (
                        lines.map((line, idx) => {
                            const isActive = idx === store.activeLyricIndex;
                            return (
                                <button
                                    key={`${line.startTime}-${idx}`}
                                    ref={isActive ? activeLineRef : null}
                                    type="button"
                                    className={`baka-lyric-row ${isActive ? "is-active" : ""} ${line.isDuet ? "is-duet" : ""} ${line.isBackground ? "is-bg" : ""}`}
                                    onClick={() => void appStore.seek(line.startTime / 1000)}
                                >
                                    <span className="baka-lyric-row__main">
                                        {line.words && line.words.length > 0
                                            ? line.words.map((word, wIdx) => {
                                                const lit = isActive && currentMs >= word.startTime;
                                                return (
                                                    <span
                                                        key={`${word.startTime}-${wIdx}`}
                                                        className={lit ? "is-lit" : ""}
                                                    >
                                                        {word.word}
                                                    </span>
                                                );
                                            })
                                            : line.text}
                                    </span>
                                    {line.translation ? (
                                        <span className="baka-lyric-row__sub">{line.translation}</span>
                                    ) : null}
                                    {line.romanization ? (
                                        <span className="baka-lyric-row__roma">{line.romanization}</span>
                                    ) : null}
                                </button>
                            );
                        })
                    )}
                </div>
            </div>
        </div>
    );
}
