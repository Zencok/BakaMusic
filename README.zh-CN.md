# BakaMusic

[English](README.md) | **简体中文**

[![Stars](https://badgen.net/github/stars/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/stargazers)
[![Latest Release](https://badgen.net/github/release/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/releases/latest)
[![Downloads](https://badgen.net/github/assets-dl/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/releases)
[![Issues](https://badgen.net/github/issues/Zencok/BakaMusic)](https://github.com/Zencok/BakaMusic/issues)
[![License](https://badgen.net/badge/license/AGPL-3.0-only/blue)](LICENSE)
[![TG Channel](https://badgen.net/badge/Telegram/Channel/0088cc)](https://t.me/bakaisu)
[![TG Group](https://badgen.net/badge/Telegram/Group/0088cc)](https://t.me/mvscute)

**无广告、无内置在线音源、由插件扩展。**

BakaMusic 是基于 Electron、React 和 TypeScript 的跨平台桌面音乐播放器。应用覆盖在线音乐、本地媒体、MV、逐字歌词、下载与主题定制，并通过插件连接用户选择的内容服务。

> 使用前请阅读[法律声明与免责条款](#法律声明与免责条款)。本项目不内置在线音源；软件开源许可不包含对音乐、歌词、封面等第三方内容的使用授权。请尊重版权、支持正版。

## 功能亮点

- **两套播放详情页**：可在经典沉浸式唱片界面与 AMLL 风格双栏界面间切换，支持动态背景、逐字歌词、全屏和完整播放控制。
- **Chromium 播放与 Rust 解码**：音频与 MV 由 Chromium 输出，Rust 补充音频格式解码，支持本地媒体、HTTP/HTTPS、自定义请求头和多档画质。
- **按格式选择播放路径**：视频兼容性取决于 Chromium 与操作系统。补充音频格式解码为 PCM，不提供杜比源码透传、独占音频输出和 DTS 解码。
- **全平台 MV**：Windows、macOS 和 Linux 均支持 MV 播放、清晰度切换、倍速、全屏及下载；音频与视频状态可同步到 Windows SMTC、macOS MediaPlayer 和 Linux MPRIS2。
- **V2 插件体系**：内容插件按声明的能力提供搜索、歌单、榜单、歌词、MV、下载与识曲；播放解析插件可与兼容的内容插件显式绑定。现有 LX 脚本（含混淆脚本）仍可原样导入；自动识别失败时可显式选择 LX。停用的是旧版 Baka/MusicFree 插件。
- **完整歌词体验**：支持 TTML、LRC、YRC、QRC、ESLRC 等格式，以及逐字、翻译、罗马音、Ruby 注音、背景人声、对唱、桌面歌词和迷你模式。
- **本地库与下载**：提供本地媒体扫描、专辑/艺术家/文件夹浏览、断点续传、批量任务、标签与封面写入、歌词保存和可选下载后转码。本地导入仅列出当前支持的音频和容器格式；APE 支持格式版本 3.98–3.99 的单声道/立体声整数 PCM；WavPack 支持标准扬声器布局的无损整数/浮点 PCM，暂不支持混合模式、纠错文件和 WavPack DSD。WMA 和模块音乐暂不支持本地播放。下载文件保留已识别的原始扩展名，与播放兼容性分别处理。标签写入失败时保留原文件；WMA、DFF 和带前置 ID3 标签的 FLAC 仅支持读取。超过 256 MiB 的文件仅支持 FLAC、DSF 标签写入。
- **个性化与数据管理**：提供玻璃/扁平界面、自动跟随系统的浅色/深色默认主题、V2 主题包、歌单与听歌统计、WebDAV 备份，以及简体中文、繁体中文和 English。

> HDR 视频呈现取决于 Chromium、操作系统、显示器与驱动。空间音频档位标识不代表实际输出为空间音频。

## 界面

| 主页 | 排行榜 |
|---|---|
| ![主页](./.imgs/home.png) | ![排行榜](./.imgs/toplist.png) |

| 经典播放详情 | AMLL 播放详情 |
|---|---|
| ![经典播放详情](./.imgs/player.png) | ![AMLL 播放详情](./.imgs/amll-player.png) |

| V2 插件管理 | 听歌识曲 |
|---|---|
| ![V2 插件管理](./.imgs/plugins.png) | ![听歌识曲](./.imgs/song-recognition.png) |

| 本地音乐 | 下载管理 |
|---|---|
| ![本地音乐](./.imgs/local-music.png) | ![下载管理](./.imgs/downloads.png) |

| 推荐歌单 | 主题市场 |
|---|---|
| ![推荐歌单](./.imgs/playlist.png) | ![主题市场](./.imgs/theme-market.png) |

| 设置 | 深色界面 |
|---|---|
| ![设置](./.imgs/settings.png) | ![深色界面](./.imgs/darkmode.png) |

<p align="center">
  <img src="./.imgs/showcase.png" alt="主窗口、桌面歌词与迷你模式" />
</p>

## 下载

从 [GitHub Releases](https://github.com/Zencok/BakaMusic/releases) 下载正式版本。

| 平台 | 发布包 |
|---|---|
| Windows x64 | NSIS 离线安装包 / NSIS Web / Portable ZIP |
| macOS x64、arm64 | DMG |
| Linux amd64、arm64 | DEB / AppImage |

应用包含 Chromium 和 Rust 音频解码器，无需另行安装媒体播放器。

## 插件与主题

BakaMusic 不附带在线音源。插件在独立受控进程中运行，网络、存储和媒体能力由应用边界统一管理。

Rust QuickJS 服务执行 `bakamusic-plugins-v2` 中经校验的 V2 包及 LX 兼容包装。现有 LX 脚本保留 mobile API 兼容行为，环境标识和默认 User-Agent 使用 desktop 规则，仍可原样导入，文件和 URL 均可选择“自动识别 / V2 / LX”；旧 LX 安装迁移时保留原文与设置，并将原选择应用到兼容且已安装的公共内容插件。插件管理分为“音乐插件”和“解析插件”。启用支持识曲的插件后，点击顶栏的听歌识曲按钮，在置顶悬浮窗中选择平台。默认使用麦克风。Windows 还可选择内录，选中后立即开始识别。收起为小球时保留内录会话，切回麦克风或关闭悬浮窗即可结束共享。点击结果可播放，也可收藏或加入歌单。旧版 Baka/MusicFree 插件显示原名及“已停用 · 待迁移”：先安装并启用同一音乐平台的新版插件，再从旧插件卡片选择“迁移到新版”，迁移收藏、歌单及其他关联记录。迁移成功后才移除旧插件文件，未完成时保留文件并可继续重试。播放解析可在“播放音源”中绑定；插件名称、URL 不会自动触发 provider 归属迁移。

订阅使用含 `plugins` 列表的 JSON，列表条目支持 URL 字符串或含 `url`、`srcUrl` 的对象。列表外层无需声明 API 版本，条目也可省略 ID；客户端从下载的插件读取 manifest。远程订阅中的相对地址按订阅 URL 解析。

- 插件开发：[baka-plugin-dev](https://github.com/Zencok/baka-plugin-dev)，独立维护 V2 教程、接口参考与开发 skill。
- 主题包仓库：[BakaThemePacks](https://github.com/Toskysun/BakaThemePacks)
- V2 主题契约：[`src/shared/themepack/contract.ts`](src/shared/themepack/contract.ts)

V2 主题包使用 `bakamusic-theme@2` 规范，由 `config.json`、`index.css` 及可选的 `imgs/`、`iframes/` 资源组成。主题负责视觉，布局和交互由客户端保持一致。

未安装自定义主题时，内置默认主题会在浅色和深色两套配色间自动跟随系统设置切换，目前不支持手动选择默认主题的明暗模式。

备份文件与 WebDAV 备份使用和 BakaMusic Flutter 一致的 V5 格式，保留统一实体 ID、歌单导入来源、插件下载地址与记录版本，并兼容读取 V1–V4 旧备份。恢复时按保存的地址重新下载插件，记录版本不用于锁定远程文件；插件下载失败会单独提示，不影响已恢复的歌单。

插件管理支持在当前音乐插件或解析插件列表全选、批量更新和卸载；共用订阅地址时仍按所选插件 ID 更新。每个音乐插件均可选择解析方式，解析插件可一键应用至全部兼容且启用的音乐来源。拥有相同 `sourceId` 的已安装音乐插件支持迁移歌单、收藏及关联数据，两个插件均保留。歌单导入会展示插件提供的输入说明，待处理项可删除且保留音乐数据，插件日志保持独立弹窗。

## 本地开发

要求 Node.js `24.19.0`（见 `.node-version`）及 npm。

V2 运行时构建还需要 Rust `1.100.0` 和原生 C/C++ 工具链；Windows 使用 MSVC C++ Build Tools。启动与打包命令会自动构建，发行包自带对应平台的运行时。

```bash
npm install
npm start
```

提交前运行核心应用测试、类型检查和 lint：

```bash
npm exec tsc -- --noEmit --pretty false
npm exec eslint -- ./src
npm test
```

Rust 媒体与加密测试使用 `npm run test:audio-runtime`，资源与时序测试使用 `npm run test:performance`，Electron 开发预加载启动检查使用 `npm run test:startup`。启动检查需要图形桌面环境。

涉及窗口、preload、IPC、服务、native 或打包的变更还需运行：

```bash
npm run package
npm run smoke:package
```

更多脚本与仓库边界见 [`AGENTS.md`](AGENTS.md)，版本变化见 [`changelog.md`](changelog.md)。

## 架构

```text
src/main/               Electron 主进程与系统能力
src/preload/            contextBridge 安全边界
src/renderer/           主窗口 React 应用
src/renderer-lrc/       桌面歌词窗口
src/renderer-minimode/  迷你模式窗口
src/shared/             跨进程契约与能力模块
src/webworkers/         utilityProcess 后台任务
src/amll-core/          AMLL 上游同步区
res/                    语言、服务与运行时资源
```

Renderer 默认关闭 Node integration，并通过最小化 preload 接口调用主进程；插件、下载、文件任务及媒体服务运行在隔离进程中。生产包启用 ASAR 完整性与 Electron fuses。

## 第三方与许可

- `src/amll-core/` 基于 [applemusic-like-lyrics](https://github.com/amll-dev/applemusic-like-lyrics)，并保留完整上游同步边界。
- AMLL 动态背景的本地渲染与调度设计见 [背景实现说明](./docs/amll-background.md)。
- 本项目源代码采用 [AGPL-3.0-only](LICENSE) 许可。第三方代码、组件、字体及其他素材仍受各自适用的许可或授权条件约束，使用与分发时应保留相应版权及许可声明。

## 法律声明与免责条款

请在下载、安装、使用或分发 BakaMusic 前阅读以下说明。本节说明项目的功能边界、内容使用要求与风险；软件的使用、修改和分发权利以 [LICENSE](LICENSE) 为准。

### 一、项目定位与内容来源

1. BakaMusic 是开源桌面音乐播放器，**仅提供播放器、插件运行框架及本地媒体管理等通用功能，不内置在线音源，不自行提供或运营在线音乐内容服务**。播放、下载和歌词展示等功能用于处理用户通过插件接入或自行导入的内容。
2. **在线音乐的搜索结果、歌单、播放与下载地址、歌词及封面等数据，均由用户自行选择和安装的插件及其连接的第三方服务提供**；本地媒体由用户自行导入。播放器按用户操作执行播放、缓存或下载，不代表本项目是相关内容的提供方，也不代表项目或用户已取得相关内容的版权授权。
3. 第三方扩展包括 V2 BakaMusic 内容插件、播放解析插件、LX 音源脚本及其他兼容组件。第三方内容包括音乐、MV、歌词、封面、图片及其他受保护材料，权利归相应权利人所有。

### 二、版权与合法使用

1. 使用者应遵守使用地适用的法律法规（包括适用时的《中华人民共和国著作权法》）、内容来源平台的服务条款及相关授权条件。插件开发者和发布者也应确保其代码、接口调用与所提供内容具有合法来源及必要授权。
2. 播放、下载、缓存、转码、保存歌词、导出或分享内容前，请确认已取得相应权限。能够访问某个地址、内容公开可见、持有平台会员或仅供个人学习，并不当然意味着可以下载、复制、传播或用于商业场景。
3. 不得利用本项目侵犯著作权、隐私或其他合法权益，不得违法绕过付费、身份认证、访问控制或版权保护措施，也不得传播侵权内容或将侵权插件与应用捆绑分发。请通过权利人或获得授权的平台获取正版服务。
4. README 及预览图片中出现的歌曲名称、艺人、封面、歌词、平台名称或商标用于说明界面与功能，其权利仍归相关权利人所有，不表示其对本项目的授权、合作、认证或背书。

### 三、插件、主题与第三方服务

1. 用户应自行获取、选择和安装合规插件；插件开发者与提供者应对其代码、数据来源、接口调用及内容授权的合法性负责，用户应对自身获取、使用和传播内容的行为负责。本项目不为第三方插件及其提供的内容作合法性、准确性、安全性或可用性担保。
2. 支持加载扩展、兼容某种脚本格式或提供开发文档，仅说明技术上的兼容性，不表示本项目与相应插件、音源或平台存在合作、代理或授权关系。请核实来源、权限、隐私说明与服务条款后再安装或使用。
3. 第三方扩展和服务可能发起网络请求、处理用户数据或产生服务费用。请谨慎提供账号、Cookie、访问令牌及其他敏感信息；不要在公开 Issue、日志或截图中暴露这些信息。
4. 第三方接口、授权策略、地域限制、收费规则及服务状态可能变化，相关功能可能失效或终止。本项目不保证第三方服务持续可用，也不代替第三方作出服务承诺。各方应就自身行为依法承担相应责任。

### 四、数据与使用风险

1. 本地扫描、标签与封面写入、下载、转码、导入导出及升级等操作可能改变文件或数据。请提前备份重要媒体、歌单、配置与扩展数据，并自行验证备份是否可恢复。
2. WebDAV 备份等联网功能会根据用户配置向所选服务传输相关数据；第三方扩展也可能向其服务端发送请求。启用前请确认传输内容、服务方的数据处理规则与账号安全设置。备份或同步功能不构成数据绝不丢失的保证。

### 五、无担保与责任限制

1. 在适用法律允许的范围内，本软件按“现状”及“可用状态”提供，作者、贡献者与分发者不作明示或默示担保，包括适销性、特定用途适用性及不侵权担保，也不保证软件无错误、不中断、兼容所有环境或始终满足使用需求。
2. 在适用法律允许的范围内，依照 LICENSE 第 15 至 17 条，作者、贡献者与分发者对使用或无法使用本软件引起的数据丢失、设备或系统故障、业务中断、利润损失及其他损害不承担赔偿责任，但适用法律另有要求或另有书面约定的除外。
3. 因第三方插件、内容服务或用户未经授权获取、下载、传播内容而产生的纠纷，由相关行为主体依法承担责任。在适用法律允许的范围内，项目作者、贡献者与分发者不对这些第三方行为或用户行为承担责任。本声明不排除或限制依法不得排除或限制的责任，也不免除任何一方因自身行为依法应承担的义务。

### 六、开源许可与再分发

1. AGPL-3.0-only 授予的软件权利与第三方内容授权相互独立。使用、修改或分发本项目时，应履行 LICENSE 规定的义务，包括适用时提供对应源代码、保留版权与许可声明，以及就修改后的程序通过网络向交互用户提供对应源代码的获取方式。
2. 本声明不对 AGPL 授予的权利附加“仅限学习”或“禁止商业使用”等限制；涉及音乐、图片、商标等第三方权益的使用，仍需另行满足相应授权及法律要求。
3. 修改版和再分发版本应清晰标明修改与来源，避免使用户误认为其由本项目维护者发布或背书。随附第三方组件与素材也应遵守各自的许可及分发要求。

### 七、权利反馈与条款适用

1. 如认为仓库代码、发布包、文档或预览图片侵犯了您的合法权益，请通过 [GitHub Issues](https://github.com/Zencok/BakaMusic/issues) 联系维护者，提供涉及文件或链接、权利证明、问题描述及可联系的方式。请勿公开提交身份证件、账号凭据等敏感资料；必要时可先请求另行沟通。
2. 维护者将根据所提供的信息核查，并对本项目可控制范围内的问题采取更正、移除或其他适当措施。涉及独立第三方插件、平台服务或其内容的问题，也请同时联系对应提供者或权利人。
3. 本声明与 LICENSE 不一致的，以 LICENSE 为准；与适用法律的强制性规定冲突的，以该规定为准。部分条款无效不影响其他条款依法适用。本声明不构成任何第三方内容的授权证明。
