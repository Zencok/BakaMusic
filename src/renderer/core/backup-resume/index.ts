import MusicSheet from "../music-sheet";
import { parseBackupDocument } from "./format";

/** Validate and restore all sheets in one database transaction. */
async function resume(
    data: string | Record<string, unknown>,
    overwrite = true,
) {
    const parsed = parseBackupDocument(data);
    await MusicSheet.frontend.restoreSheetDetails(parsed.musicSheets, overwrite);
    return parsed;
}

const BackupResume = { resume };
export default BackupResume;
export {
    createBackupFileName,
    createBackupPayload,
    parseBackupPayload,
    parseBackupDocument,
} from "./format";
export type { IBackupPlugin, IParsedBackup } from "./format";
