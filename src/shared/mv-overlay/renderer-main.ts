import type { IMvOverlaySession, MvOverlayAudioOperation } from "./common";

interface IMvOverlayMainMod {
    open: (session: IMvOverlaySession) => Promise<boolean>;
    onAudioRequest: (
        callback: (operation: MvOverlayAudioOperation) => void | Promise<void>,
    ) => () => void;
}

const mvOverlay = window["@shared/mv-overlay" as never] as unknown as IMvOverlayMainMod;

export default mvOverlay;
