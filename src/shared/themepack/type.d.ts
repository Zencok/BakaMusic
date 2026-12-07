export interface IMod {
    initCurrentTheme: (selection: string | null) => Promise<ICommon.IThemePack>;
    loadThemePacks: () => Promise<ICommon.IThemePack[]>;
    readThemeContents: (themeUrl: string) => Promise<{ rawCss: string; iframeHtml: string | null }>;
    installThemePack: (themePackPath: string) => Promise<ICommon.IThemePack>;
    uninstallThemePack: (themePack: ICommon.IThemePack) => Promise<void>;
    installRemoteThemePack: (remoteUrl: string) => Promise<ICommon.IThemePack>;
    setWindowMaterial: (enabled: boolean, scheme?: "light" | "dark") => Promise<boolean>;
}
