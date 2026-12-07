import type { IWebdavConnection } from "./common";

export interface IMod {
    backupToWebdav: (connection: IWebdavConnection, data: string) => Promise<void>;
    restoreFromWebdav: (connection: IWebdavConnection) => Promise<string | null>;
}
