import { useMemo, useState } from "react";
import {
    createFallbackAmlLyricLines,
    estimateLyricClockProgressMs,
    mapLyricLinesToAml,
} from "@/common/amll-lyric";
import ThemeSafeRoundButton from "@/renderer/components/ThemeSafeRoundButton";
import AppleMusicLyricPlayer from "@/renderer/components/AppleMusicLyricPlayer";
import { isPlaybackActive, PlayerState } from "@/common/constant";
import { useDefaultAlbumCover } from "@/renderer/utils/default-album-cover";
import { setFallbackAlbum } from "@/renderer/utils/img-on-error";

import "./index.scss";
import { useTranslation } from "react-i18next";
import useAppConfig from "@/hooks/useAppConfig";
import { appWindowUtil } from "@shared/utils/renderer";
import messageBus, { useAppStatePartial } from "@shared/message-bus/renderer/extension";

export default function MinimodePage() {
    const [hover, setHover] = useState(false);
    const currentMusicItem = useAppStatePartial("musicItem");
    const playerState = useAppStatePartial("playerState");
    const lyricItem = useAppStatePartial("parsedLrc");
    const fullLyric = useAppStatePartial("fullLyric");
    const lyricClock = useAppStatePartial("lyricClock");

    const { t } = useTranslation();
    const showTranslation = useAppConfig("lyric.showTranslation");
    const showRomanization = useAppConfig("lyric.showRomanization");
    const defaultAlbumCover = useDefaultAlbumCover();

    const title = currentMusicItem?.title || t("media.unknown_title");
    const artist = currentMusicItem?.artist || t("media.unknown_artist");
    const artwork = currentMusicItem?.artwork || defaultAlbumCover;
    const currentLyric = lyricItem?.lrc || title;
    const romanization = showRomanization ? lyricItem?.romanization : undefined;
    const translation = showTranslation ? lyricItem?.translation : undefined;
    const isPlaying = isPlaybackActive(playerState);
    const shouldAdvanceLyrics = playerState === PlayerState.Playing;
    const lyricLines = useMemo(() => {
        const mappedLines = mapLyricLinesToAml(fullLyric ?? [], {
            includeTranslation: !!showTranslation,
            includeRomanization: !!showRomanization,
        });

        return mappedLines.length
            ? mappedLines
            : createFallbackAmlLyricLines(currentMusicItem);
    }, [currentMusicItem, fullLyric, showRomanization, showTranslation]);
    const lyricTitle = [romanization, currentLyric, translation]
        .filter((line) => !!line)
        .join("\n");

    const fullTitle = useMemo(() => {
        return `${title} - ${artist}`;
    }, [artist, title]);

    function openMainWindow() {
        appWindowUtil.showMainWindow();
    }

    function closeMinimode() {
        // Main process restores the main window when mini mode is disabled.
        appWindowUtil.setMinimodeWindow(false);
    }

    return (
        <div
            className="minimode-page-container"
            data-hover={hover}
            onMouseEnter={() => {
                setHover(true);
            }}
            onMouseLeave={() => {
                setHover(false);
            }}
            onDoubleClick={openMainWindow}
        >
            <div
                className="minimode-page-backdrop"
                style={{
                    backgroundImage: `url(${artwork})`,
                }}
            ></div>
            <div className="minimode-page-overlay"></div>
            <div className="minimode-page-shell">
                <div
                    className="minimode-cover-wrap"
                    title={fullTitle}
                >
                    <img
                        alt={fullTitle}
                        draggable="false"
                        className="minimode-cover"
                        src={artwork}
                        onError={setFallbackAlbum}
                    ></img>
                </div>

                <div className="minimode-content">
                    <div
                        className="minimode-meta"
                        title={fullTitle}
                    >
                        <div className="minimode-title">{title}</div>
                        <div className="minimode-artist">{artist}</div>
                    </div>
                    <div
                        className="minimode-lyric-block"
                        title={lyricTitle || currentLyric}
                    >
                        <AppleMusicLyricPlayer
                            className="minimode-lyric-player"
                            lyricLines={lyricLines}
                            currentTimeMs={estimateLyricClockProgressMs(lyricClock)}
                            playing={shouldAdvanceLyrics}
                            speed={lyricClock?.speed || 1}
                            fontSize="0.82rem"
                            textColor="#ffffff"
                            hoverBackgroundColor="transparent"
                            alignAnchor="center"
                            alignPosition={0.5}
                            enableBlur={false}
                            enableScale
                            enableSpring
                            wordFadeWidth={0.66}
                            inactiveBrightness={0.35}
                            markLinePlayState
                        ></AppleMusicLyricPlayer>
                    </div>
                </div>

                <div
                    className="minimode-actions"
                    data-no-drag="true"
                    onDoubleClick={(event) => {
                        event.stopPropagation();
                    }}
                >
                    <ThemeSafeRoundButton
                        iconName="x-mark"
                        title={t("common.close")}
                        iconSize={16}
                        size={32}
                        color="rgba(255, 255, 255, 0.74)"
                        background="rgba(255, 255, 255, 0.08)"
                        hoverBackground="rgba(255, 255, 255, 0.16)"
                        borderColor="rgba(255, 255, 255, 0.08)"
                        shadow="inset 0 1px 0 rgba(255, 255, 255, 0.12)"
                        style={{ marginRight: "4px" }}
                        onClick={closeMinimode}
                    ></ThemeSafeRoundButton>
                    <ThemeSafeRoundButton
                        iconName="skip-left"
                        title={t("main.previous_music")}
                        iconSize={18}
                        size={32}
                        color="rgba(255, 255, 255, 0.9)"
                        background="rgba(255, 255, 255, 0.08)"
                        hoverBackground="rgba(255, 255, 255, 0.16)"
                        borderColor="rgba(255, 255, 255, 0.08)"
                        shadow="inset 0 1px 0 rgba(255, 255, 255, 0.12)"
                        onClick={() => {
                            messageBus.sendCommand("SkipToPrevious");
                        }}
                    ></ThemeSafeRoundButton>
                    <ThemeSafeRoundButton
                        iconName={isPlaying ? "pause" : "play"}
                        title={t(isPlaying ? "media.music_state_pause" : "media.music_state_play")}
                        iconSize={20}
                        size={38}
                        color="#0b0b0f"
                        background="rgba(255, 255, 255, 0.96)"
                        hoverBackground="rgba(255, 255, 255, 0.9)"
                        borderColor="rgba(255, 255, 255, 0.5)"
                        shadow="0 10px 24px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.36)"
                        onClick={() => {
                            messageBus.sendCommand("TogglePlayerState");
                        }}
                    ></ThemeSafeRoundButton>
                    <ThemeSafeRoundButton
                        iconName="skip-right"
                        title={t("main.next_music")}
                        iconSize={18}
                        size={32}
                        color="rgba(255, 255, 255, 0.9)"
                        background="rgba(255, 255, 255, 0.08)"
                        hoverBackground="rgba(255, 255, 255, 0.16)"
                        borderColor="rgba(255, 255, 255, 0.08)"
                        shadow="inset 0 1px 0 rgba(255, 255, 255, 0.12)"
                        onClick={() => {
                            messageBus.sendCommand("SkipToNext");
                        }}
                    ></ThemeSafeRoundButton>
                </div>
            </div>
        </div>
    );
}
