declare namespace Electron {
    interface Rectangle {
        x: number;
        y: number;
        width: number;
        height: number;
    }
    interface FileFilter {
        name: string;
        extensions: string[];
    }
    interface OpenDialogOptions {
        title?: string;
        defaultPath?: string;
        buttonLabel?: string;
        filters?: FileFilter[];
        properties?: Array<
            | "openFile"
            | "openDirectory"
            | "multiSelections"
            | "showHiddenFiles"
            | "createDirectory"
            | "promptToCreate"
            | "noResolveAliases"
            | "treatPackageAsDirectory"
            | "dontAddToRecent"
        >;
    }
    interface OpenDialogReturnValue {
        canceled: boolean;
        filePaths: string[];
    }
    interface SaveDialogOptions {
        title?: string;
        defaultPath?: string;
        buttonLabel?: string;
        filters?: FileFilter[];
        properties?: string[];
    }
    interface SaveDialogReturnValue {
        canceled: boolean;
        filePath?: string;
    }
}
