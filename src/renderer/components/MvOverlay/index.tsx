import { useCallback, useEffect, useRef, useState } from "react";
import Store from "@/common/store";
import type { IMvOverlaySession } from "@shared/mv-overlay/common";
import PluginManager from "@shared/plugin-manager/renderer";
import { getMediaPluginDelegate } from "@renderer/core/track-player/plugin-media";
import SvgAsset from "@renderer/components/SvgAsset";
import { useTranslation } from "react-i18next";
import "./index.scss";

export const mvOverlaySessionStore = new Store<IMvOverlaySession | null>(null);

let onCloseNotify: (() => void) | null = null;

export function registerMvOverlayCloseHook(cb: () => void) {
    onCloseNotify = cb;
}

export default function MvOverlayModal() {
    const session = mvOverlaySessionStore.useValue();
    const { t } = useTranslation();
    const videoRef = useRef<HTMLVideoElement | null>(null);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [videoResult, setVideoResult] = useState<IPlugin.IVideoSourceResult | null>(null);
    const [selectedQuality, setSelectedQuality] = useState<string | null>(null);

    const handleClose = useCallback(() => {
        mvOverlaySessionStore.setValue(null);
        setVideoResult(null);
        setError(null);
        setSelectedQuality(null);
        onCloseNotify?.();
    }, []);

    const loadVideo = useCallback(
        async (musicItem: IMusic.IMusicItem, quality?: string | null) => {
            setLoading(true);
            setError(null);
            try {
                const delegate = getMediaPluginDelegate(musicItem);
                const resolved = await PluginManager.invoke(delegate, "media.video", {
                    entity: musicItem,
                    quality: quality ?? null,
                });
                if (!resolved?.url) {
                    throw new Error(t("mv_player.error") || "Failed to resolve MV source");
                }
                setVideoResult(resolved);
                if (resolved.videoQuality) {
                    setSelectedQuality(resolved.videoQuality);
                }
            } catch (err) {
                setError(err instanceof Error ? err.message : String(err));
            } finally {
                setLoading(false);
            }
        },
        [t],
    );

    useEffect(() => {
        if (!session) {
            return;
        }
        void loadVideo(session.musicItem, null);
    }, [session, loadVideo]);

    useEffect(() => {
        if (!session) {
            return;
        }
        const onKeyDown = (evt: KeyboardEvent) => {
            if (evt.key === "Escape") {
                evt.preventDefault();
                handleClose();
            }
        };
        window.addEventListener("keydown", onKeyDown);
        return () => window.removeEventListener("keydown", onKeyDown);
    }, [session, handleClose]);

    useEffect(() => {
        const video = videoRef.current;
        if (!video || !session) return;
        video.volume = session.audio.muted ? 0 : Math.min(1, Math.max(0, session.audio.volume));
    }, [session, videoResult]);

    if (!session) {
        return null;
    }

    const qualities = videoResult?.availableVideoQualities ?? [];

    return (
        <div
            className="mv-overlay-backdrop"
            onClick={(e) => {
                if (e.target === e.currentTarget) {
                    handleClose();
                }
            }}
        >
            <div
                className="mv-overlay-window"
                role="dialog"
                aria-modal="true"
                aria-label={session.musicItem.title}
            >
                <header className="mv-overlay-header">
                    <div className="mv-overlay-title-group">
                        <strong className="mv-overlay-title">{session.musicItem.title}</strong>
                        <span className="mv-overlay-artist">{session.musicItem.artist}</span>
                    </div>
                    <div className="mv-overlay-actions">
                        {qualities.length > 1 ? (
                            <select
                                className="mv-overlay-quality"
                                aria-label="MV Quality"
                                value={selectedQuality ?? videoResult?.videoQuality ?? qualities[0]?.key ?? ""}
                                onChange={(e) => {
                                    const nextKey = e.target.value;
                                    setSelectedQuality(nextKey);
                                    void loadVideo(session.musicItem, nextKey);
                                }}
                            >
                                {qualities.map((q) => (
                                    <option key={q.key} value={q.key}>
                                        {q.label || q.key}
                                    </option>
                                ))}
                            </select>
                        ) : null}
                        <button
                            type="button"
                            className="mv-overlay-close"
                            onClick={handleClose}
                            aria-label={t("common.close") || "Close"}
                        >
                            <SvgAsset iconName="x-mark" size={18}></SvgAsset>
                        </button>
                    </div>
                </header>

                <div className="mv-overlay-stage">
                    {loading ? (
                        <div className="mv-overlay-status">{t("common.loading") || "Loading MV…"}</div>
                    ) : error ? (
                        <div className="mv-overlay-status mv-overlay-error">
                            <span>{error}</span>
                            <button
                                type="button"
                                className="mv-overlay-retry"
                                onClick={() => void loadVideo(session.musicItem, selectedQuality)}
                            >
                                {t("common.retry") || "Retry"}
                            </button>
                        </div>
                    ) : videoResult?.url ? (
                        <video
                            ref={videoRef}
                            className="mv-overlay-video"
                            src={videoResult.url}
                            controls
                            autoPlay
                            playsInline
                            onError={() => {
                                const backup = videoResult.backupUrls?.[0];
                                if (backup && videoRef.current && videoRef.current.src !== backup) {
                                    videoRef.current.src = backup;
                                    void videoRef.current.play().catch(() => undefined);
                                } else {
                                    setError(t("mv_player.error") || "Video playback failed");
                                }
                            }}
                        >
                            <track kind="captions" />
                        </video>
                    ) : null}
                </div>
            </div>
        </div>
    );
}
