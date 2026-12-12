import { installMediaSession } from "./media-session";
import type { mod } from "./preload-video";

const videoPlayback = window["@shared/native-playback" as never] as unknown as typeof mod;
installMediaSession(videoPlayback);
export default videoPlayback;
