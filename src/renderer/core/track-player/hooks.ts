import _trackPlayerStore from "@renderer/core/track-player/store";
import { useCallback, useRef, useSyncExternalStore } from "react";
import useDocumentVisible from "@/hooks/useDocumentVisible";

const {
    musicQueueStore,
    currentMusicStore,
    currentLyricStore,
    repeatModeStore,
    progressStore,
    playerStateStore,
    currentVolumeStore,
    isMuteStore,
    currentSpeedStore,
    currentPitchStore,
    currentQualityStore,
} = _trackPlayerStore;

export const useCurrentMusic = currentMusicStore.useValue;

const subscribeInactiveProgress = () => () => {
    // Inactive consumers have no progress subscription to release.
};

/** Keep the last visible frame and unsubscribe while an offstage view cannot paint. */
export function useProgressWhenActive(active: boolean) {
    const visible = useDocumentVisible();
    const enabled = active && visible;
    const lastProgress = useRef(progressStore.getValue());
    const getSnapshot = useCallback(() => {
        if (enabled) {
            lastProgress.current = progressStore.getValue();
        }
        return lastProgress.current;
    }, [enabled]);
    return useSyncExternalStore(
        enabled ? progressStore.subscribe : subscribeInactiveProgress,
        getSnapshot,
        getSnapshot,
    );
}

export const useProgress = () => useProgressWhenActive(true);

export const usePlayerState = playerStateStore.useValue;

export const useRepeatMode = repeatModeStore.useValue;

export const useMusicQueue = musicQueueStore.useValue;

export const useLyric = currentLyricStore.useValue;

/**
 * 逐字歌词播放时 currentLyricStore 几乎每个 tick 都会换新对象。只需要 parser
 * 或"是否仍在加载"的消费者应该用下面两个 selector，避免整棵子树跟着重渲染。
 */
export const useLyricParser = () => currentLyricStore.useSelector(
    (lyric) => lyric?.parser ?? null,
);

export const useIsLyricLoading = () => currentLyricStore.useSelector(
    (lyric) => lyric === null,
);

/** Offstage lyric views stop observing progress until visible again. */
export const useProgressMsWhenActive = (active: boolean) => {
    const progress = useProgressWhenActive(active);
    return active ? Math.round((progress.currentTime ?? 0) * 1000) : 0;
};

export const useVolume = currentVolumeStore.useValue;

export const useIsMute = isMuteStore.useValue;

export const useSpeed = currentSpeedStore.useValue;

export const usePitch = currentPitchStore.useValue;

export const useQuality = currentQualityStore.useValue;
