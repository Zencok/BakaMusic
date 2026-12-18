# BakaMusic

**English** | [简体中文](README.zh-CN.md)

[![Stars](https://badgen.net/github/stars/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/stargazers)
[![Latest Release](https://badgen.net/github/release/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/releases/latest)
[![Downloads](https://badgen.net/github/assets-dl/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/releases)
[![Issues](https://badgen.net/github/issues/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/issues)
[![License](https://badgen.net/badge/license/AGPL-3.0-only/blue)](LICENSE)
[![TG Channel](https://badgen.net/badge/Telegram/Channel/0088cc)](https://t.me/bakaisu)
[![TG Group](https://badgen.net/badge/Telegram/Group/0088cc)](https://t.me/mvscute)

**Ad-free, with no bundled online music sources. Extend it with plugins.**

BakaMusic is a cross-platform desktop music player built with Electron, React and TypeScript. It supports online music, local media, music videos, word-by-word lyrics, downloads and custom themes, connecting to content services you choose through plugins.

> Read the [legal notice and disclaimer](#legal-notice-and-disclaimer) before use. BakaMusic does not bundle online music sources. Its open-source license does not grant rights to third-party music, lyrics, artwork or other content. Respect copyright and support authorized releases.

## Features

- **Two player layouts**: Switch between an immersive record-style player and an AMLL-style two-column layout, with animated backgrounds, word-by-word lyrics, fullscreen mode and complete playback controls.
- **Chromium playback with Rust decoding**: Chromium outputs audio and music videos; Rust supplies supplementary audio decoding. Supports local media, HTTP/HTTPS streams, custom request headers and multiple quality levels.
- **Format-aware playback**: Rust supplies APE, WavPack, E-AC-3, AC-4 and AV3A decoding to PCM. Dolby Vision Profile 5/8 in supported MP4 files uses hardware HEVC decoding and GPU tone mapping to SDR. Other video compatibility depends on Chromium and the operating system. Dolby bitstream passthrough, exclusive audio output and DTS decoding are not available.
- **Music videos on every platform**: Playback, audio/video switching, speed controls, fullscreen mode and downloads on Windows, macOS and Linux. Media state integrates with Windows SMTC, macOS MediaPlayer and Linux MPRIS2.
- **V2 plugins**: Providers supply search, playlists, charts, lyrics, music videos, downloads and recognition through declared capabilities. Compatible resolvers can be explicitly bound to providers for playback. Existing LX scripts, including obfuscated scripts, remain importable without rewriting; select LX explicitly when automatic detection cannot identify the format. Legacy Baka/MusicFree plugins are retired.
- **Rich lyrics**: Supports TTML, LRC, YRC, QRC and ESLRC, with word timing, translations, romanization, Ruby annotations and backing vocals, plus desktop lyrics and mini mode.
- **Local library and downloads**: Scan supported local audio and media containers; browse by album, artist or folder; manage playlists and download tasks; write tags and artwork; schedule playback to stop; optionally transcode after downloading. APE supports format versions 3.98–3.99 with mono/stereo integer PCM. WavPack supports lossless integer/float PCM with standard speaker layouts; hybrid/correction files and WavPack DSD are not supported. WMA and tracker audio are not currently supported for local playback. Downloads retain the original recognized file extension independently of playback compatibility. Tag writing preserves originals on failure; WMA, DFF and FLAC with leading ID3 tags are read-only. Tag writes above 256 MiB are supported only for FLAC and DSF.
- **Personalization and data**: Glass and flat interfaces, automatic system light/dark themes, V2 theme packs, playlists, listening statistics, WebDAV backups, and English, Simplified Chinese and Traditional Chinese interfaces.

> Dolby Vision playback requires an available platform HEVC decoder and compatible GPU; its native path displays SDR. HDR presentation through Chromium depends on the operating system, display and drivers. A spatial-audio quality label does not guarantee spatial output.

## Screenshots

The screenshots below show the Chinese interface. English and Traditional Chinese are also available.

| Home | Charts |
|---|---|
| ![Home](./.imgs/home.png) | ![Charts](./.imgs/toplist.png) |

| Classic player | AMLL player |
|---|---|
| ![Classic player](./.imgs/player.png) | ![AMLL player](./.imgs/amll-player.png) |

| V2 plugin management | Song recognition |
|---|---|
| ![V2 plugin management](./.imgs/plugins.png) | ![Song recognition](./.imgs/song-recognition.png) |

| Local music | Downloads |
|---|---|
| ![Local music](./.imgs/local-music.png) | ![Downloads](./.imgs/downloads.png) |

| Recommended playlists | Theme marketplace |
|---|---|
| ![Recommended playlists](./.imgs/playlist.png) | ![Theme marketplace](./.imgs/theme-market.png) |

| Settings | Dark mode |
|---|---|
| ![Settings](./.imgs/settings.png) | ![Dark mode](./.imgs/darkmode.png) |

<p align="center">
  <img src="./.imgs/showcase.png" alt="Main window, desktop lyrics and mini mode" />
</p>

## Download

Get official builds from [GitHub Releases](https://github.com/Zencok/BakaMusic/releases).

| Platform | Packages |
|---|---|
| Windows x64 | NSIS offline installer / NSIS Web / Portable ZIP |
| macOS x64, arm64 | DMG |
| Linux amd64, arm64 | DEB / AppImage |

The application includes Chromium and a Rust audio decoder. No separate media player installation is required.

## Plugins and themes

BakaMusic does not bundle online music sources. Plugins run in a separate, managed process. Existing LX scripts retain mobile API compatibility with the desktop environment identity and default User-Agent, and remain directly importable without rewriting, including obfuscated scripts through explicit LX format selection. Existing LX installations retain their original source and settings during migration; their previous selection is applied to compatible installed public providers. Plugin management separates music providers and playback resolvers. Enable a compatible provider and open Song Recognition from the header. Choose a provider in the floating window. The microphone is selected by default. On Windows, selecting system audio starts recognition immediately. Collapsing the window keeps the sharing session active. Switch to the microphone or close the window to stop sharing. Play matches, favorite them or add them to playlists. Retired music plugins display their original name and disabled status: install and enable a replacement for the same music platform, then choose **Migrate to replacement** to move favorites, playlists and related records. If an old script's final platform cannot be verified, confirm its declared platform matches your saved records before migrating. The old plugin file stays available for retry until migration succeeds.

Plugin and subscription URLs support HTTP and HTTPS. Subscriptions use a JSON `plugins` list with URL strings or objects containing `url` or `srcUrl`. The list needs no outer API version or per-entry ID; each downloaded package supplies its own manifest. Relative URLs are resolved against remote subscription URLs, preserving the declared protocol. Single-track import accepts provider-supported IDs, share links and V2 entity reference JSON containing `providerId`, `kind: "music"` and a typed `id`, and retrieves available song details before playback. Copying a V2 song ID produces this same reference format; `providerId` is the source plugin package ID.

Plugin management supports selecting all visible providers or resolvers for updates or uninstalling. Updates retain each package's identity, including when packages share a subscription URL. Choose a resolver for each music plugin or apply a resolver to every compatible enabled source. Installed providers with the same `sourceId` can migrate saved music data between each other while both packages remain installed. Failed imports can be removed without deleting saved music. Playlist import displays the selected provider's instructions, and playback logs open in a separate dialog.

File and WebDAV backups use the same V5 format as BakaMusic Flutter, preserving canonical entity IDs, playlist import sources and plugin download URLs with recorded versions. Readers also accept legacy V1–V4 backups. Restoring downloads plugins from their saved URLs; the recorded version does not pin the remote file. Plugin download failures are reported after playlists have been restored.

- Plugin development: [baka-plugin-dev](https://github.com/Zencok/baka-plugin-dev) — separate V2 tutorials, reference and skill repository.
- Theme repository: [BakaThemePacks](https://github.com/Toskysun/BakaThemePacks)
- V2 theme contract: [`src/shared/themepack/contract.ts`](src/shared/themepack/contract.ts)

V2 theme packs use the `bakamusic-theme@2` format, with `config.json`, `index.css` and optional `imgs/` and `iframes/` resources. Themes control visuals while the client keeps layout and interactions consistent.

Without a custom theme, the built-in light and dark themes follow your system appearance automatically. Manually selecting a built-in light/dark mode is currently unsupported.

## Development

Requires Node.js `24.19.0` (see `.node-version`), npm, Rust `1.100.0`, and a native C/C++ toolchain. On Windows, install the MSVC C++ build tools. Start and package commands build the native V2 runtime automatically; release packages include the runtime for their target platform.

```bash
npm install
npm start
```

Before submitting changes, run the core application tests, type check and lint:

```bash
npm exec tsc -- --noEmit --pretty false
npm exec eslint -- ./src
npm test
```

Use `npm run test:audio-runtime` for Rust media and crypto, `npm run test:performance` for resource and timing behavior, and `npm run test:startup` for development preload startup in Electron. The startup check requires a graphical session.

For window, preload, IPC, service, native or packaging changes, also run:

```bash
npm run package
npm run smoke:package
```

See [`AGENTS.md`](AGENTS.md) for more commands and repository boundaries, and [`changelog.md`](changelog.md) for version history (Chinese).

## Architecture

```text
src/main/               Electron main process and system integration
src/preload/            contextBridge security boundary
src/renderer/           Main-window React application
src/renderer-lrc/       Desktop lyrics window
src/renderer-minimode/  Mini-mode window
src/shared/             Cross-process contracts and shared modules
src/rust/               Rust workspace for plugin execution, media decoding and conversion
src/webworkers/         utilityProcess download and file tasks
src/amll-core/          Complete AMLL upstream synchronization area
res/                    Languages, services and runtime resources
```

Renderers have Node integration disabled and access the main process through minimal preload interfaces. Plugins, downloads, file watching and media services run in isolated processes. Plugins execute in the Rust QuickJS service using V2 capabilities and the native SDK; they cannot use Node/npm globals. The registry loads validated V2 artifacts, including unchanged-source LX compatibility wrappers, from `bakamusic-plugins-v2`. Old Baka/MusicFree scripts are retired; their directories and saved music references remain recoverable in plugin management. Install V2 packages explicitly; source names and URLs do not migrate ownership. Production packages use ASAR and Electron fuses.

## Credits and license

- `src/amll-core/` is based on [applemusic-like-lyrics](https://github.com/amll-dev/applemusic-like-lyrics), with its complete dependency and synchronization boundaries preserved.
- See the [AMLL background implementation notes](./docs/amll-background.md) (Chinese) for local rendering and performance changes.
- The project source is licensed under [AGPL-3.0-only](LICENSE). Third-party code, binary dependencies and theme assets may be subject to their own licenses or authorizations. Retain the relevant copyright notices and comply with their terms when using or distributing them.

## Legal notice and disclaimer

Please read this notice before downloading, installing, using or distributing BakaMusic. It describes the project's scope, lawful-use requirements and risks. Your rights to use, modify and distribute the software are governed by [LICENSE](LICENSE).

### 1. Project scope and third-party content

1. BakaMusic is an open-source desktop music player. **It provides a player, a plugin framework and general local-media management features. It does not bundle online music sources or provide or operate third-party content services.** Playback, downloads and lyric display process content obtained by users through plugins or other means.
2. **Online search results, playlists, lyrics, playback/download URLs and other remote content come from plugins selected and installed by users or third-party services they connect to.** Users import their own local media. Processing playback, caching or downloads at a user's request does not make the project the content provider or grant the user copyright authorization for that content.
3. Third-party extensions include V2 BakaMusic providers, resolvers, LX source scripts and other compatible components. Third-party content includes music, music videos, lyrics, covers, images and other potentially protected material. Rights remain with their respective owners.

### 2. Copyright and lawful use

1. Users must comply with applicable laws and regulations, including the Copyright Law of the People's Republic of China where applicable, the source platform's terms of service and rights holders' authorizations. Plugin developers and distributors must ensure that their code, API calls and supplied content have lawful sources and the necessary permissions.
2. Obtain the required permissions before playing, downloading, caching, transcoding, embedding lyrics or sharing content. Access to a URL, public availability, a platform subscription or personal study does not automatically authorize downloading, copying, distributing or commercial use.
3. Do not use this project to infringe copyright, privacy or other lawful rights; unlawfully bypass payment, authentication, access controls or technical protection measures; or distribute unauthorized content or infringing links. Obtain content through rights holders or authorized platforms and support authorized releases.
4. Song titles, artists, covers, lyrics, platform names and trademarks in this README and its screenshots illustrate the interface and features. They belong to their respective owners and do not imply authorization, partnership, certification or endorsement of this project.

### 3. Plugins and external services

1. Users are responsible for obtaining, choosing and installing compliant plugins. Plugin developers and providers are responsible for the legality of their code, data sources, API calls and content authorizations. Users are responsible for how they obtain, use and distribute content. The project does not endorse or guarantee third-party plugins or services, or their legality, accuracy, security or availability.
2. Compatibility with an extension or script format, and the provision of development documentation, describe technical capabilities. They do not imply a partnership, affiliation or authorization from any plugin, source or platform. Check the source, permissions, privacy information and license before installation or use.
3. Third-party extensions and services may send network requests, process user data or read related settings. Be cautious when supplying accounts, cookies, access tokens or other sensitive information. Do not expose these in public issues, logs or screenshots.
4. Third-party APIs, authorization policies, rate limits, fees and availability may change, causing features to fail or stop working. The project does not guarantee continued availability and does not make commitments on behalf of third parties. Each party remains responsible for its own conduct.

### 4. Data and operational risks

1. Local scans, tag/artwork writing, downloads, transcoding, imports, exports and backups may change files or data. Back up important media, playlists, settings and extension data before use, and verify that backups can be restored.
2. WebDAV backups and similar features may upload selected data to a third-party server configured by the user; extensions may also communicate with their own servers. Check what is transferred, the provider's data policies and account security settings. Backup or synchronization features do not guarantee protection against data loss.

### 5. No warranty and limitation of liability

1. To the extent permitted by applicable law, the software is provided "as is" and "as available", without express or implied warranties, including merchantability, fitness for a particular purpose and non-infringement. The authors, contributors and distributors do not guarantee error-free, uninterrupted operation or suitability for every environment or use case.
2. To the extent permitted by applicable law, and subject to sections 15–17 of LICENSE, the authors, contributors and distributors are not liable for damages arising from use of or inability to use the software, including data loss, device or system failure, business interruption, lost profits or other damages, except where required by applicable law or agreed in writing.
3. Disputes arising from third-party plugins, content or services, or from unauthorized acquisition, downloading or distribution of content, are the responsibility of the parties involved under applicable law. To the extent permitted by law, the project's authors, contributors and distributors are not responsible for third-party or user conduct. This notice does not exclude liability that cannot legally be excluded or limited, or excuse any party from responsibility for its own conduct.

### 6. Open-source licensing and redistribution

1. AGPL-3.0-only governs the software and is separate from authorization for third-party content. When using, modifying or distributing this project, comply with LICENSE, including providing corresponding source where required, retaining copyright and license notices, and offering corresponding source to users who interact remotely with a modified version over a network where required.
2. This notice does not add "personal study only" or "no commercial use" restrictions to rights granted by the AGPL. Uses involving third-party music, images, trademarks or other rights still require the appropriate authorization or a legal basis.
3. Modified and redistributed versions should identify their changes and origin, avoiding any misleading suggestion that they are released or endorsed by the project's maintainers. Bundled third-party components and assets must also comply with their own licensing and distribution requirements.

### 7. Rights complaints and interpretation

1. If you believe repository code, release artifacts, documentation or preview images infringe your rights, contact the maintainers through [GitHub Issues](https://github.com/Zencok/BakaMusic/issues). Provide the relevant files or links, evidence of your rights, a description of the issue and a way to contact you. Do not post identity documents, account credentials or other sensitive material publicly; arrange a separate channel if needed.
2. Maintainers will review the supplied information and take appropriate action, such as correction or removal, for matters within the project's control. For third-party plugins, external platforms or remotely supplied content, also contact the relevant provider or rights holder.
3. If this notice conflicts with LICENSE, LICENSE prevails. Mandatory provisions of applicable law prevail over conflicting terms. An invalid provision does not affect the remainder. This notice is not proof of authorization for any third-party content.
