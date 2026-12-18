import { createPortal } from "react-dom";
import { appWindowUtil } from "@shared/utils/renderer";
import { musicDetailShownStore } from "@renderer/components/MusicDetail/store";
import { useEffect, useRef, useState } from "react";
import Base from "../Base";
import "./index.scss";
import SvgAsset from "@/renderer/components/SvgAsset";
import { hideModal, showModal } from "../..";

import trackPlayer from "@renderer/core/track-player";
import MusicSheet from "@renderer/core/music-sheet";
import {
    cancelRecognizeSystemAudio,
    prepareRecognizeMatchForPlayback,
    recognizeSystemAudio,
    recognitionProviders,
    recognitionSeconds,
    releaseRecognitionStream,
    RECOGNIZE_CANCELLED,
    type RecognizeMatch,
} from "@renderer/utils/song-recognition";
import { useTranslation } from "react-i18next";

type RecognitionStatus = "idle" | "recording" | "recognizing" | "success" | "failed";

function useRecognitionWindow() {
    const [popup, setPopup] = useState<Window | null | undefined>(undefined);
    useEffect(() => {
        const child = window.open("about:blank", "baka-recognition", "popup,width=340,height=320");
        setPopup(child);
        if (!child) return;
        child.document.title = document.title;
        child.document.documentElement.lang = document.documentElement.lang;
        for (const style of document.querySelectorAll("style, link[rel=stylesheet]")) {
            child.document.head.appendChild(style.cloneNode(true));
        }
        child.document.body.style.cssText = "margin:0;background:transparent;overflow:hidden";
        child.document.documentElement.style.cssText = "background:transparent";
        child.addEventListener("pagehide", hideModal);
        return () => {
            child.removeEventListener("pagehide", hideModal);
            if (!child.closed) child.close();
        };
    }, []);
    return popup;
}

export default function SongRecognition() {
    const { t } = useTranslation();
    const [status, setStatus] = useState<RecognitionStatus>("idle");
    const [seconds, setSeconds] = useState(0);
    const [matches, setMatches] = useState<RecognizeMatch[]>([]);
    const [error, setError] = useState("");
    const [preparingMatchKey, setPreparingMatchKey] = useState<string | null>(null);
    const [, setFavoriteTick] = useState(0);
    const operation = useRef(0);
    const available = recognitionProviders();
    const [preferred, setSelected] = useState(localStorage.getItem("recognition.source"));
    const [source, setSource] = useState<"mic" | "system">("mic");
    const [folded, setFolded] = useState(false);
    const [level, setLevel] = useState(0);
    const active = available.find(item => item.id === preferred) ?? available[0];
    const selected = active?.id;
    const duration = recognitionSeconds(selected);
    const busy = status === "recording" || status === "recognizing";
    useEffect(() => () => {
        operation.current += 1;
        cancelRecognizeSystemAudio();
        releaseRecognitionStream();
    }, []);
    const popup = useRecognitionWindow();
    useEffect(() => {
        if (!popup) return;
        const element = popup.document.body.firstElementChild;
        if (!element) return;
        const resize = () => popup.resizeTo(folded ? 58 : 340, folded ? 58 : Math.ceil(element.getBoundingClientRect().height));
        // Observe in the portal's own document even when the main window is hidden.
        const observer = new (popup as Window & typeof globalThis).ResizeObserver(resize);
        observer.observe(element);
        resize();
        element.addEventListener("animationend", resize);
        return () => {
            observer.disconnect();
            element.removeEventListener("animationend", resize);
        };
    }, [popup, folded]);
    function reset() {
        stopRecognition();
        setMatches([]);
        setError("");
    }
    async function startRecognition(mode = source) {
        if (busy) return;
        if (!active) {
            setError(t("song_recognition.no_plugin"));
            setStatus("failed");
            return;
        }
        const currentOperation = ++operation.current;
        setPreparingMatchKey(null);
        setMatches([]);
        setError("");
        setSeconds(0);
        setLevel(0);
        setStatus("recording");
        try {
            localStorage.setItem("recognition.source", active.id);
            const result = await recognizeSystemAudio({
                id: active.id, source: mode, keepAlive: true,
                devices: popup?.navigator?.mediaDevices,
                progress(elapsed, peak) {
                    if (currentOperation !== operation.current) return;
                    setLevel(peak);
                    setSeconds(Math.floor(elapsed));
                    if (elapsed >= duration) setStatus("recognizing");
                },
            });
            if (currentOperation !== operation.current) return;
            setMatches(result);
            setStatus(result.length ? "success" : "failed");
            if (!result.length) setError(t("song_recognition.no_result"));
        } catch (reason) {
            if (currentOperation !== operation.current) return;
            if (reason instanceof Error && reason.message === RECOGNIZE_CANCELLED) {
                setStatus("idle");
                return;
            }
            setError(reason instanceof Error ? reason.message : t("song_recognition.failed"));
            setStatus("failed");
        }
    }

    function stopRecognition() {
        operation.current += 1;
        cancelRecognizeSystemAudio();
        setSeconds(0);
        setStatus("idle");
    }

    async function playMatch(match: RecognizeMatch, open = false) {
        const matchKey = JSON.stringify([match.platform, match.musicItem.id]);
        if (preparingMatchKey) return;
        const currentOperation = operation.current;
        setPreparingMatchKey(matchKey);
        try {
            const preparedMatch = await prepareRecognizeMatchForPlayback(match);
            if (currentOperation !== operation.current) return;
            setMatches((currentMatches) => currentMatches.map((item) =>
                JSON.stringify([item.platform, item.musicItem.id]) === matchKey
                    ? preparedMatch
                    : item,
            ));
            await trackPlayer.playMusic(preparedMatch.musicItem);
            if (currentOperation === operation.current && open) {
                appWindowUtil.showMainWindow();
                musicDetailShownStore.setValue(true);
                hideModal();
            }
        } catch (reason) {
            if (currentOperation !== operation.current) return;
            setError(reason instanceof Error ? reason.message : t("song_recognition.failed"));
            setStatus("failed");
        } finally {
            if (currentOperation === operation.current) setPreparingMatchKey(null);
        }
    }

    async function toggleFavorite(match: RecognizeMatch) {
        if (MusicSheet.frontend.isFavoriteMusic(match.musicItem)) {
            await MusicSheet.frontend.removeMusicFromFavorite(match.musicItem);
        } else {
            await MusicSheet.frontend.addMusicToFavorite(match.musicItem);
        }
        setFavoriteTick((value) => value + 1);
    }

    if (popup === undefined) return null;
    const content = folded ? (
        <button type="button" className="recognition-ball" title={t("song_recognition.title")} onClick={() => setFolded(false)}>
            <SvgAsset iconName="song-recognition" size={28} />
        </button>
    ) : (
        <div className="modal--song-recognition-container">
            <header>
                <strong>{t("song_recognition.title")}</strong>
                {popup && <button type="button" title={t("song_recognition.fold")} onClick={() => setFolded(true)}>−</button>}
                <button type="button" title={t("song_recognition.close")} onClick={() => hideModal()}>×</button>
            </header>
            <div className="audio-modes">
                <button type="button" disabled={busy} aria-pressed={source === "mic"} onClick={() => {
                    releaseRecognitionStream();
                    reset();
                    setSource("mic");
                }}>{t("song_recognition.mic")}</button>
                <button type="button" disabled={busy} aria-pressed={source === "system"} onClick={() => {
                    setSource("system");
                    void startRecognition("system");
                }}>{t("song_recognition.system")}</button>
            </div>
            <div className="platforms">
                {available.map(plugin => <button type="button" key={plugin.id} disabled={busy}
                    aria-pressed={plugin.id === selected} title={plugin.name}
                    onClick={() => {
                        reset();
                        setSelected(plugin.id);
                    }}>
                    {t("song_recognition." + plugin.id.split(".").pop())}
                </button>)}
            </div>
            <button type="button" className="recognize" disabled={!active}
                title={t(busy ? "song_recognition.stop" : "song_recognition.start")}
                style={{ transform: busy ? `scale(${1 + Math.min(level, .8) * .12})` : undefined }}
                onClick={() => busy ? stopRecognition() : void startRecognition()}>
                <SvgAsset iconName={status === "recognizing" ? "rolling-1s" : "song-recognition"} size={30} />
            </button>
            <div className="status" role="status">
                {!active ? t("song_recognition.no_plugin")
                    : status === "recording" ? t("song_recognition.listening", { seconds, max: duration })
                        : status === "recognizing" ? t("song_recognition.recognizing")
                            : status === "failed" ? error
                                : status === "success" ? t("song_recognition.result_count", { count: matches.length })
                                    : t(source === "mic" ? "song_recognition.hint" : "song_recognition.help")}
            </div>
            {status === "success" && (
                <div className="song-recognition-results">
                    <ul>
                        {matches.map((match, index) => {
                            const favorite = MusicSheet.frontend.isFavoriteMusic(match.musicItem);
                            const matchKey = JSON.stringify([match.platform, match.musicItem.id]);
                            const preparing = preparingMatchKey === matchKey;
                            return (
                                <li key={`${JSON.stringify([match.platform, match.musicItem.id])}-${index}`}>
                                    <button type="button" className="result-play" title={t("song_recognition.play")} disabled={preparingMatchKey !== null} onClick={() => void playMatch(match)}>
                                        <div className="song-recognition-cover">
                                            {match.musicItem.artwork
                                                ? <img src={match.musicItem.artwork} alt="" referrerPolicy="no-referrer"></img>
                                                : <SvgAsset iconName="musical-note" size={26}></SvgAsset>}
                                        </div>
                                        <div className="song-recognition-info">
                                            <strong>{match.musicItem.title}</strong>
                                            <span>{match.musicItem.artist || t("song_recognition.unknown_artist")}{match.musicItem.album ? ` · ${match.musicItem.album}` : ""}</span>

                                        </div>
                                    </button>
                                    <div className="song-recognition-actions">
                                        <button type="button" disabled={preparingMatchKey !== null} title={t("song_recognition.open")} onClick={() => void playMatch(match, true)}>
                                            {preparing ? "…" : "↗"}
                                        </button>
                                        <button type="button" className={favorite ? "is-favorite" : ""} title={favorite ? t("song_recognition.unfavorite") : t("song_recognition.favorite")} aria-label={favorite ? t("song_recognition.unfavorite") : t("song_recognition.favorite")} onClick={() => void toggleFavorite(match)}>
                                            <SvgAsset iconName="heart" size={16}></SvgAsset>
                                        </button>
                                        <button type="button" title={t("song_recognition.add_to_sheet")} aria-label={t("song_recognition.add_to_sheet")} onClick={() => {
                                            appWindowUtil.showMainWindow();
                                            showModal("AddMusicToSheet", { musicItems: match.musicItem });
                                        }}>
                                            <SvgAsset iconName="plus" size={16}></SvgAsset>
                                        </button>
                                    </div>
                                </li>
                            );
                        })}
                    </ul>
                </div>
            )}
        </div>
    );
    return popup ? createPortal(content, popup.document.body) : <Base withBlur={false} defaultClose>{content}</Base>;
}
