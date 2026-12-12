import "./index.scss";
import { useEffect, useMemo, useRef, useState } from "react";
import type { AmlLyricLineTiming, IBakaAmlLyricLine } from "@/common/amll-lyric";
import { DomLyricPlayer } from "@amll-core/lyric-player/dom/index";
import { MaskObsceneWordsMode } from "@amll-core/lyric-player/index";
import type { LyricLine } from "@amll-core/interfaces";
import { createLyricFrameClock, settlePausedLyricLayout, shouldRunLyricAnimation } from "./animation-state";
import { createLinePlayStateSynchronizer } from "./line-play-state";
import { disposeLyricPlayer, LyricResourceCache } from "./resource-cache";
import { observeLyricAnimationBudget } from "./animation-budget";

interface IAppleMusicLyricPlayerProps {
    active?: boolean;
    lyricLines?: LyricLine[];
    currentTimeMs?: number;
    playing?: boolean;
    speed?: number;
    className?: string;
    style?: React.CSSProperties;
    fontSize?: number | string;
    textColor?: string;
    hoverBackgroundColor?: string;
    placeholder?: React.ReactNode;
    alignAnchor?: "top" | "bottom" | "center";
    alignPosition?: number;
    centerInterludeDots?: boolean;
    enableBlur?: boolean;
    enableScale?: boolean;
    enableSpring?: boolean;
    hidePassedLines?: boolean;
    wordFadeWidth?: number;
    inactiveBrightness?: number;
    markLinePlayState?: boolean;
    /**
     * Fired when a lyric line is activated (AMLL already emits `line-click`).
     * Does not alter AMLL line chrome — only receives the existing event.
     */
    onLineClick?: (line: LyricLine, lineIndex: number) => void;
}

/** Subset of AMLL LyricLineMouseEvent used for seek wiring (no core changes). */
interface IAmlLineClickEvent extends Event {
    lineIndex: number;
    line: {
        getLine: () => LyricLine;
    };
}

interface IAmlLyricLineObject {
    getLine: () => LyricLine;
    getElement: () => HTMLElement;
    teardownContent: () => void;
}

interface IAmlLyricLineGroup {
    element: HTMLElement;
    mainLine: IAmlLyricLineObject;
    bgLine?: IAmlLyricLineObject;
}

interface IAmlLyricPlayerWithLineGroups {
    currentLyricGroups?: IAmlLyricLineGroup[];
}

function getLyricLineTiming(line: LyricLine): AmlLyricLineTiming {
    return (line as IBakaAmlLyricLine).__bakaTiming ?? "line";
}

const linePlayStateSynchronizers = new WeakMap<
    DomLyricPlayer,
    ReturnType<typeof createLinePlayStateSynchronizer<LyricLine>>
>();

function syncLyricLinePlayState(
    player: DomLyricPlayer | null,
    currentTimeMs: number,
    enabled: boolean,
) {
    if (!enabled || !player) {
        return;
    }
    let synchronize = linePlayStateSynchronizers.get(player);
    if (!synchronize) {
        synchronize = createLinePlayStateSynchronizer(getLyricLineTiming);
        linePlayStateSynchronizers.set(player, synchronize);
    }
    synchronize(
        (player as unknown as IAmlLyricPlayerWithLineGroups).currentLyricGroups,
        currentTimeMs,
    );
}

function pruneLyricResources(
    player: DomLyricPlayer,
    cache: LyricResourceCache,
    now: number,
    force = false,
) {
    const groups = (player as unknown as IAmlLyricPlayerWithLineGroups).currentLyricGroups;
    if (groups) {
        cache.prune(groups, now, force);
    }
}

export default function AppleMusicLyricPlayer({
    active = true,
    lyricLines = [],
    currentTimeMs = 0,
    playing = false,
    speed = 1,
    className,
    style,
    fontSize,
    textColor = "#ffffff",
    hoverBackgroundColor = "rgba(255,255,255,0.06)",
    placeholder,
    alignAnchor = "center",
    alignPosition = 0.5,
    centerInterludeDots = false,
    enableBlur = true,
    enableScale = true,
    enableSpring = true,
    hidePassedLines = false,
    wordFadeWidth = 0.68,
    inactiveBrightness = 0.2,
    markLinePlayState = false,
    onLineClick,
}: IAppleMusicLyricPlayerProps) {
    const stageRef = useRef<HTMLDivElement>(null);
    const playerRef = useRef<DomLyricPlayer | null>(null);
    const rafRef = useRef(0);
    const resourceCache = useMemo(() => new LyricResourceCache(), []);
    const anchorTimeRef = useRef(currentTimeMs);
    const anchorFrameTimeRef = useRef(0);
    const lastSyncedTimeRef = useRef(currentTimeMs);
    const lastPropTimeRef = useRef(currentTimeMs);
    const currentTimePropRef = useRef(currentTimeMs);
    const lyricLinesRef = useRef(lyricLines);
    const onLineClickRef = useRef(onLineClick);
    const playingRef = useRef(playing);
    const speedRef = useRef(speed);
    const [documentVisible, setDocumentVisible] = useState(
        document.visibilityState !== "hidden",
    );

    currentTimePropRef.current = currentTimeMs;
    lyricLinesRef.current = lyricLines;
    onLineClickRef.current = onLineClick;

    const renderActive = active && documentVisible;
    const hasLyricLines = lyricLines.length > 0;
    const lineClickEnabled = typeof onLineClick === "function";

    const cssVars = useMemo(() => ({
        ...(style || {}),
        ...(fontSize ? { "--amll-lp-font-size": typeof fontSize === "number" ? `${fontSize}px` : fontSize } : {}),
        "--amll-lp-color": textColor,
        "--amll-lp-hover-bg-color": hoverBackgroundColor,
    } as React.CSSProperties), [fontSize, hoverBackgroundColor, style, textColor]);

    useEffect(() => {
        const handleVisibilityChange = () => {
            setDocumentVisible(document.visibilityState !== "hidden");
        };
        document.addEventListener("visibilitychange", handleVisibilityChange);
        return () => {
            document.removeEventListener("visibilitychange", handleVisibilityChange);
        };
    }, []);

    useEffect(() => {
        const stage = stageRef.current;
        if (!stage || !renderActive) {
            return;
        }

        const player = new DomLyricPlayer();
        lastLyricSignatureRef.current = null;
        resourceCache.clear();
        // AMLL already dispatches `line-click` from its click handler; we only listen.
        const handleLineClick = (event: Event) => {
            const handler = onLineClickRef.current;
            if (!handler) {
                return;
            }
            const lyricEvent = event as IAmlLineClickEvent;
            const line = lyricEvent.line?.getLine?.();
            if (!line || !Number.isFinite(lyricEvent.lineIndex)) {
                return;
            }
            handler(line, lyricEvent.lineIndex);
        };
        playerRef.current = player;
        player.setMaskObsceneWords(MaskObsceneWordsMode.Disabled);
        (player as unknown as EventTarget).addEventListener(
            "line-click",
            handleLineClick,
        );
        stage.appendChild(player.getElement());
        const stopAnimationBudget = observeLyricAnimationBudget(player.getElement());

        return () => {
            cancelAnimationFrame(rafRef.current);
            stopAnimationBudget();
            (player as unknown as EventTarget).removeEventListener(
                "line-click",
                handleLineClick,
            );
            disposeLyricPlayer(player as unknown as Parameters<typeof disposeLyricPlayer>[0]);
            resourceCache.clear();
            playerRef.current = null;
        };
    }, [renderActive, resourceCache]);

    useEffect(() => {
        const player = playerRef.current;
        if (!player) {
            return;
        }

        player.setAlignAnchor(alignAnchor);
        player.setAlignPosition(alignPosition);
        player.setCenterInterludeDots(centerInterludeDots);
        player.setEnableBlur(enableBlur);
        player.setEnableScale(enableScale);
        player.setEnableSpring(enableSpring);
        player.setHidePassedLines(hidePassedLines);
        player.setWordFadeWidth(wordFadeWidth);
        player.setInactiveBrightness(inactiveBrightness);
    }, [renderActive, alignAnchor, alignPosition, centerInterludeDots, enableBlur, enableScale, enableSpring, hidePassedLines, wordFadeWidth, inactiveBrightness]);

    const lyricSignature = useMemo(
        () => lyricLines
            .map((line) => {
                const wordsKey = line.words
                    ?.map((word) => `${word.word}${word.romanWord ?? ""}`)
                    .join("") ?? "";
                return [
                    line.startTime,
                    line.endTime,
                    Number(line.isBG),
                    Number(line.isDuet),
                    wordsKey,
                    line.translatedLyric ?? "",
                    line.romanLyric ?? "",
                ].join("");
            })
            .join(""),
        [lyricLines],
    );
    const lastLyricSignatureRef = useRef<string | null>(null);

    useEffect(() => {
        const player = playerRef.current;
        if (!player || !renderActive) {
            return;
        }

        if (lastLyricSignatureRef.current === lyricSignature) {
            syncLyricLinePlayState(
                player,
                currentTimePropRef.current,
                markLinePlayState,
            );
            if (!playingRef.current) {
                settlePausedLyricLayout((delta) => player.update(delta));
            }
            return;
        }
        lastLyricSignatureRef.current = lyricSignature;

        const nextCurrentTime = currentTimePropRef.current;
        player.setLyricLines(lyricLinesRef.current, nextCurrentTime);
        syncLyricLinePlayState(player, nextCurrentTime, markLinePlayState);
        lastSyncedTimeRef.current = nextCurrentTime;
        lastPropTimeRef.current = nextCurrentTime;
        anchorTimeRef.current = nextCurrentTime;
        anchorFrameTimeRef.current = performance.now();
        // Paint while paused: show()/hide() is driven only by update().
        if (!playingRef.current) {
            settlePausedLyricLayout((delta) => player.update(delta));
        }
        pruneLyricResources(player, resourceCache, performance.now(), true);
    }, [renderActive, lyricSignature, markLinePlayState, resourceCache]);

    useEffect(() => {
        const player = playerRef.current;
        if (!player) {
            playingRef.current = playing;
            return;
        }

        const transitionTime = currentTimePropRef.current;
        anchorTimeRef.current = transitionTime;
        anchorFrameTimeRef.current = performance.now();
        lastSyncedTimeRef.current = transitionTime;

        if (active && playing && documentVisible) {
            // A long pause leaves the previous RAF anchor far in the past. Re-sync
            // before resuming so the first frame cannot extrapolate by the pause duration.
            playingRef.current = false;
            player.setCurrentTime(transitionTime, true);
            syncLyricLinePlayState(player, transitionTime, markLinePlayState);
            player.resume();
            playingRef.current = true;
        } else {
            playingRef.current = false;
            player.pause();
            player.setCurrentTime(transitionTime, true);
            syncLyricLinePlayState(player, transitionTime, markLinePlayState);
            if (active && documentVisible) {
                settlePausedLyricLayout((delta) => player.update(delta));
            }
        }
    }, [active, documentVisible, markLinePlayState, playing]);

    useEffect(() => {
        anchorTimeRef.current = currentTimeMs;
        anchorFrameTimeRef.current = performance.now();

        const player = playerRef.current;
        if (!player || !renderActive) {
            lastPropTimeRef.current = currentTimeMs;
            return;
        }

        const prevPropTime = lastPropTimeRef.current;
        const isSeek = Math.abs(currentTimeMs - prevPropTime) > 1200;
        player.setCurrentTime(currentTimeMs, isSeek || !playingRef.current);
        syncLyricLinePlayState(player, currentTimeMs, markLinePlayState);
        lastSyncedTimeRef.current = currentTimeMs;
        lastPropTimeRef.current = currentTimeMs;
        if (!playingRef.current) {
            settlePausedLyricLayout((delta) => player.update(delta));
        }
        pruneLyricResources(player, resourceCache, performance.now(), isSeek);
    }, [renderActive, currentTimeMs, markLinePlayState, resourceCache]);

    useEffect(() => {
        speedRef.current = speed || 1;
        anchorTimeRef.current = lastSyncedTimeRef.current;
        anchorFrameTimeRef.current = performance.now();
    }, [speed]);

    useEffect(() => {
        if (!active || !shouldRunLyricAnimation(hasLyricLines, playing, documentVisible)) {
            cancelAnimationFrame(rafRef.current);
            rafRef.current = 0;
            return;
        }

        const frameClock = createLyricFrameClock();
        const animate = (timestamp: number) => {
            const player = playerRef.current;
            const delta = frameClock(timestamp);
            if (player && delta !== null) {

                const frameTime = playingRef.current
                    ? anchorTimeRef.current + (timestamp - anchorFrameTimeRef.current) * speedRef.current
                    : anchorTimeRef.current;

                player.setCurrentTime(frameTime);
                syncLyricLinePlayState(player, frameTime, markLinePlayState);
                lastSyncedTimeRef.current = frameTime;
                player.update(delta);
                pruneLyricResources(player, resourceCache, timestamp);
            }

            rafRef.current = requestAnimationFrame(animate);
        };

        rafRef.current = requestAnimationFrame(animate);
        return () => {
            cancelAnimationFrame(rafRef.current);
        };
    }, [active, documentVisible, hasLyricLines, markLinePlayState, playing, resourceCache]);

    const rootClassName = [
        "apple-music-lyric-player",
        lineClickEnabled ? "apple-music-lyric-player--line-seek" : "",
        className || "",
    ].filter(Boolean).join(" ");

    return (
        <div className={rootClassName} style={cssVars}>
            <div ref={stageRef} className="apple-music-lyric-player--stage"></div>
            {!hasLyricLines && placeholder ? (
                <div className="apple-music-lyric-player--placeholder">{placeholder}</div>
            ) : null}
        </div>
    );
}
