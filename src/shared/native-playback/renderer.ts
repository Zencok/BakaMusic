import { installMediaSession } from "./media-session";
import type { IMod } from "./type";

const nativePlayback = window["@shared/native-playback" as never] as unknown as IMod;

installMediaSession(nativePlayback);
export default nativePlayback;
