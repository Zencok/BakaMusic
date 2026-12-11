import { useCallback, useMemo } from "react";
import Store from "@/common/store";
import type { IMvOverlaySession } from "@shared/mv-overlay/common";
import MvPlayer from "@renderer/components/Modal/templates/MvPlayer";
import trackPlayer from "@renderer/core/track-player";

export const mvOverlaySessionStore = new Store<IMvOverlaySession | null>(null);

let onCloseNotify: (() => void) | null = null;

export function registerMvOverlayCloseHook(cb: () => void) {
    onCloseNotify = cb;
}

export default function MvOverlayModal() {
    const session = mvOverlaySessionStore.useValue();
    const audioSession = useMemo(() => {
        let restored = false;
        return {
            initialVolume: session?.audio.volume ?? 1,
            initialMuted: session?.audio.muted ?? false,
            suspendForVideo: async () => {
                // Also suspend on retries after a failed source restored music output.
                await trackPlayer.suspendForVideo();
                restored = false;
            },
            restoreAfterVideo: () => {
                const current = mvOverlaySessionStore.getValue();
                if (restored || (current && current !== session)) return;
                restored = true;
                onCloseNotify?.();
            },
        };
    }, [session]);
    const close = useCallback(() => {
        if (mvOverlaySessionStore.getValue() !== session) return;
        mvOverlaySessionStore.setValue(null);
        audioSession.restoreAfterVideo();
    }, [audioSession, session]);

    if (!session) return null;
    return <MvPlayer musicItem={session.musicItem} audioSession={audioSession} onClose={close} />;
}
