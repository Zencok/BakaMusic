# macOS ARM64 libmpv 无法加载事故记录

## 事故摘要

- **受影响版本**：BakaMusic `v1.8.8`
- **受影响产物**：`BakaMusic-1.8.8-darwin-arm64.dmg`
- **用户可见现象**：音乐无法播放，音频输出设备列表长期为空或停留在加载状态。
- **底层现象**：主进程能够找到随包发布的 libmpv 文件，但 native playback utility process 未成功完成 libmpv 加载和初始化。
- **Windows 状态**：已知正常。
- **macOS x64 / Linux 状态**：尚待真实运行验证；现有 CI 只验证文件存在，没有覆盖最终安装包内的 libmpv 加载与播放链路。

相关构建：<https://github.com/Zencok/BakaMusic/actions/runs/33529649994>

## 已确认事实

### 1. ARM64 DMG 中确实包含运行时文件

已下载并检查正式发布的 `BakaMusic-1.8.8-darwin-arm64.dmg`。以下关键文件均存在：

```text
BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/runtime.json
BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/lib/libmpv.2.dylib
BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/lib/libgraphite2.3.dylib
BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/lib/libvulkan.1.dylib
BakaMusic.app/Contents/Resources/app.asar.unpacked/node_modules/@koromix/
  koffi-darwin-arm64/darwin_arm64/koffi.node
```

因此问题不是 `extraResource` 漏拷贝，也不是 ARM64 Koffi 包完全缺失。

### 2. BakaMusic 构建工作流只做了“存在性检查”

工作流日志显示：

```text
Downloading mpv ... for darwin-arm64...
Installed mpv ...
Packaging for arm64 on darwin
package-security-smoke: ASAR and Electron fuses verified (darwin/arm64)
```

当前 `scripts/package-security-smoke.cjs` 对 libmpv 的检查仅包括：

- `libmpv.2.dylib` 是否存在；
- `runtime.json` 是否存在；
- metadata 是否声明 `libmpv`、`librempeg` 和 `ac4`。

该检查没有在最终 `.app` 中执行 `dlopen`、`mpv_create`、`mpv_initialize` 或 `audio-device-list`。所以 CI 全绿不能证明最终 DMG 可播放。

### 3. v1.8.8 的 macOS 应用没有重新签名

ARM64 构建日志明确显示所有 macOS 签名 secrets 为空：

```text
MACOS_CERTIFICATE_BASE64:
MACOS_CERTIFICATE_PASSWORD:
MACOS_SIGN_IDENTITY_SECRET:
macOS signing secrets incomplete; packaging without codesign identity
Skip DMG codesign: MACOS_SIGN_IDENTITY not set
```

`forge.config.ts` 在没有 `MACOS_SIGN_IDENTITY` 时把 `osxSign` 设为 `undefined`。这意味着 Electron Packager 完成资源复制后，没有对最终应用、Koffi addon 和运行时 dylib 做统一的重新签名。

这对包含动态 native 代码的 Apple Silicon 包风险很高：上游二进制签名、修改后的 dylib 签名以及最终 app bundle 的签名状态可能不一致。

### 4. 发布的 macOS libmpv 运行时最低系统版本被构建成 15.0

对正式发布运行时的 Mach-O `LC_BUILD_VERSION` 检查结果：

| 文件 | 架构 | `minos` | SDK |
|---|---:|---:|---:|
| `libmpv.2.dylib` | arm64 | **15.0** | 15.5 |
| `libgraphite2.3.dylib` | arm64 | **15.0** | 15.4 |
| `libvulkan.1.dylib` | arm64 | **15.0** | 15.4 |
| `ffmpeg` | arm64 | **15.0** | 15.5 |
| BakaMusic 主程序 | arm64 | 12.0 | 26.4 |
| `koffi.node` | arm64 | 11.0 | 11.3 |

BakaMusic 使用 Electron 43；Electron 43 仍支持 macOS 12，而当前 libmpv 运行时只能在 macOS 15 及以上加载。因此在 macOS 12、13、14 上会出现“应用能够启动，但播放核心加载失败”的割裂状态。

这是目前证据最完整、优先级最高的根因。

### 5. mpv-libre-runtime 的测试环境掩盖了兼容性问题

`D:\Github\mpv-libre-runtime` 当前构建链有以下特征：

1. macOS runtime 在 `macos-15` runner 上构建；
2. 没有固定 `MACOSX_DEPLOYMENT_TARGET=12.0`；
3. Homebrew 提供的 `libgraphite2`、`libvulkan` 同样带有 macOS 15 最低版本；
4. runtime 验证任务也运行在 macOS 15 runner 上；
5. 验证使用构建机当前系统，未检查 Mach-O 的 `minos` 是否符合发行目标。

所以 runtime 自身的 `dlopen`、AC-4 解码和 client API 测试虽然成功，仍只证明它能在构建 runner 上运行。

## 根因判断

### 根因 A：运行时最低 macOS 版本错误（高置信度）

运行时没有设置与宿主 Electron 一致的 deployment target，导致 dylib 和工具链产物声明 `minos 15.0`。macOS 12～14 用户加载时会在进入 mpv 初始化前失败。

### 根因 B：最终 macOS app 未统一签名（高风险、待真机错误日志确认）

v1.8.8 工作流在签名 secrets 缺失时直接发布未重新签名的 app。运行时构建又使用 `install_name_tool` 修改 Homebrew dylib。正式打包前缺少一次统一 codesign，可能导致 Apple Silicon 上动态库或 native addon 被系统拒绝。

### 测试缺口：CI 没有执行最终包的 native playback 链路（已确认）

当前门禁只证明文件被打入包中。它不证明：

- Koffi 能从 `app.asar.unpacked` 加载；
- `libmpv.2.dylib` 及依赖可被 `dlopen`；
- `mpv_initialize` 成功；
- `audio-device-list` 能返回；
- utility process 能正常响应 renderer IPC；
- 最终签名状态有效。

## 用户日志复核（2026-09-02）

已检查用户提供的 `main (3).log`，日志直接确认 native playback utility process 没有进入正常请求处理阶段：

```text
libmpv playback command failed ...
libmpv playback runtime exited with code 9
```

统计结果：

- `libmpv playback runtime exited with code 9`：104 次；
- `stale libmpv source cleanup finished with an error`：103 次；
- utility process 标准错误转发记录 `libmpv playback runtime ...`：0 次；
- `list native audio devices failed`：0 次。

这表明应用已经识别到随包 runtime，并成功走到 `utilityProcess.fork()`；但子进程在响应首个播放命令前即被系统终止。退出码 `9` 和没有 JavaScript/Koffi 错误堆栈的组合，更接近进程被 `SIGKILL` 或 macOS 代码签名/加载策略直接终止，而不是普通的 JavaScript 异常退出。结合 v1.8.8 最终 app 跳过统一签名的构建记录，签名问题的优先级进一步提高。若用户系统低于 macOS 15，runtime 的 `minos 15.0` 仍是独立且确定的加载阻断项。

代码复核还发现，音频和视频的两个 `utilityProcess.fork()` 都没有设置 macOS 专用的 `allowLoadingUnsignedLibraries`，其默认值为 `false`。Electron 在该值为 `true` 时才通过带动态库加载相关 entitlement 的 `BakaMusic Helper (Plugin).app` 启动 utility process。当前进程却需要在顶层导入 Koffi native addon，并通过 Koffi 加载包内 libmpv dylib；这与本次“启动后无 stderr、立即 code 9”高度吻合。最终修复需同时覆盖 utility host 选择、Plugin Helper entitlement、完整 app 重签名，不能只处理 DMG 外层签名。

日志同时暴露出错误恢复问题：播放失败后队列持续切换资源并重新创建 utility process，约每 0.6～0.8 秒失败一次，形成高频重试/跳歌循环。修复 runtime 加载之外，还应加入启动失败熔断并向界面报告播放引擎不可用。

## 修复计划

### P0：修复 mpv-libre-runtime

目标仓库：`D:\Github\mpv-libre-runtime`

- [ ] macOS 构建固定 `MACOSX_DEPLOYMENT_TARGET=12.0`；
- [ ] 让 C、C++、Objective-C、Swift、Meson 和 LibreMPEG 构建统一继承该 target；
- [ ] 处理 Homebrew 动态依赖的最低系统版本，确保包内所有 Mach-O 文件 `minos <= 12.0`；
- [ ] `install_name_tool` 完成后，对所有随包 Mach-O 文件重新 ad-hoc codesign；
- [ ] 使用 `codesign --verify --strict` 校验每个 dylib；
- [ ] 验证 `@loader_path` 依赖闭包，不依赖构建机绝对路径；
- [ ] runtime 验证增加 Mach-O deployment target 断言；
- [ ] runtime 验证在不注入额外 `DYLD_LIBRARY_PATH` 的情况下执行 `dlopen`；
- [ ] 发布新的完整 runtime release。

### P0：修复 BakaMusic macOS 打包

目标仓库：`D:\Github\Music\BakaMusic`

- [ ] 有 Developer ID 时正常签名；
- [ ] secrets 缺失时至少对最终 `.app` 执行完整 ad-hoc signing，而不是跳过 `osxSign`；
- [ ] macOS native audio/video utility process 使用允许加载包内 native addon/dylib 的 Plugin Helper；
- [ ] 校验 Plugin Helper 包含动态库加载所需 entitlement，并与最终 app 一起重签名；
- [ ] 对最终 `.app` 执行 `codesign --verify --deep --strict`；
- [ ] 将 BakaMusic runtime manifest 更新到修复后的 runtime release；
- [ ] 确认 ARM64 DMG 中 libmpv、依赖 dylib 和 Koffi addon 均经过最终签名。

### P0：补齐最终产物冒烟测试

- [ ] macOS ARM64 / x64 打包后实际加载最终包内的 `koffi.node`；
- [ ] 加载最终包内的 `libmpv.2.dylib`；
- [ ] 调用 `mpv_client_api_version`、`mpv_create` 和 `mpv_initialize`；
- [ ] 校验 `decoder-list` 包含 AC-4；
- [ ] 调用 `audio-device-list` 并确认结果可解析；
- [ ] 将上述测试加入 macOS release job，失败时停止发布 DMG。

### P1：跨平台回归

- [ ] macOS ARM64 真机：macOS 12、13、14、15+；
- [ ] macOS x64 真机或受控 runner；
- [ ] Linux x64 / ARM64：验证 `libmpv.so.2` 的 RPATH 与依赖闭包；
- [ ] Windows x64：确认现有 WASAPI 枚举和播放行为不回退。

## 当前进度

截至本文创建时：

- [x] 检查 BakaMusic `v1.8.8` 正式 ARM64 DMG 内容；
- [x] 检查 BakaMusic workflow run `33529649994`；
- [x] 确认 runtime 下载和打包步骤成功；
- [x] 确认 ARM64 Koffi addon 已进入 `app.asar.unpacked`；
- [x] 确认最终构建跳过 macOS app signing 和 DMG signing；
- [x] 检查 `mpv-libre-runtime` 构建与验证脚本；
- [x] 确认发布的 macOS runtime 全部声明 `minos 15.0`；
- [x] 确认现有 CI 没有最终包 libmpv 加载测试；
- [x] 复核用户 `main.log`，确认 utility process 以 code 9 高频退出；
- [x] 确认 native playback 的 `utilityProcess.fork()` 未启用 macOS Plugin Helper 动态库加载路径；
- [x] 确认现有错误恢复会形成 utility process 高频重启/跳歌循环；
- [ ] 实施 runtime deployment target、依赖签名与验证修复；
- [ ] 实施 BakaMusic ad-hoc/Developer ID 统一签名修复；
- [ ] 发布新 runtime 并更新 BakaMusic pin；
- [ ] 生成新的 ARM64 DMG 并完成真机回归。

## 建议收集的用户侧日志

### 一键诊断脚本

仓库提供 `scripts/collect-macos-libmpv-diagnostics.command`。将这一个文件发给用户，用户先复现问题，再在 macOS 终端运行：

```bash
bash "$HOME/Downloads/collect-macos-libmpv-diagnostics.command"
```

也可以把实际 `.app` 路径作为参数传入：

```bash
bash "$HOME/Downloads/collect-macos-libmpv-diagnostics.command" \
  "/Applications/BakaMusic.app"
```

若文件保留了可执行权限，可以直接在 Finder 双击。脚本不修改应用，会自动收集以下信息并在桌面生成 `BakaMusic-mac-diagnostics-*.zip`：

- BakaMusic `main.log`；
- 最近 30 分钟的 BakaMusic、dyld、amfid 和代码签名系统日志；
- macOS 版本、CPU 架构；
- app、所有 Helper 和 Plugin Helper 的签名与 entitlement；
- Gatekeeper、deep/strict codesign 验证结果；
- libmpv runtime manifest、依赖闭包、deployment target 和签名；
- Koffi native addon 的架构、依赖和签名；
- 最近两天的 BakaMusic/Electron 崩溃报告。

### BakaMusic 应用日志

项目使用 `electron-log`，macOS 默认主进程日志路径为：

```text
~/Library/Logs/BakaMusic/main.log
```

Finder 可使用“前往”→“前往文件夹”并输入 `~/Library/Logs/BakaMusic/`。终端中可实时观察：

```bash
tail -F "$HOME/Library/Logs/BakaMusic/main.log"
```

复现后导出与 native playback 相关的内容：

```bash
grep -Ei 'libmpv|koffi|dlopen|dyld|audio devices|native playback' \
  "$HOME/Library/Logs/BakaMusic/main.log" \
  > "$HOME/Desktop/BakaMusic-libmpv.log"
```

当前代码会把 utility process 的标准错误记为 `libmpv playback runtime`，并把设备枚举失败记为 `list native audio devices failed`。因此，Koffi/libmpv 加载失败的堆栈有较大概率出现在 `main.log` 中。

如果应用在日志初始化之前退出，或 `main.log` 中没有动态加载器的原始错误，从终端启动正式安装的应用并再次复现：

```bash
"/Applications/BakaMusic.app/Contents/MacOS/BakaMusic" 2>&1 \
  | tee "$HOME/Desktop/BakaMusic-terminal.log"
```

也可在“控制台.app”中搜索 `BakaMusic`、`BakaMusic Helper`、`libmpv`、`koffi` 或 `dyld`。进程崩溃报告位于 `~/Library/Logs/DiagnosticReports/`。

### 系统与包状态

后续真机复核时记录：

```bash
sw_vers
uname -m
codesign --verify --deep --strict --verbose=4 /Applications/BakaMusic.app
codesign -dv --verbose=4 /Applications/BakaMusic.app 2>&1
otool -l /Applications/BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/lib/libmpv.2.dylib
otool -L /Applications/BakaMusic.app/Contents/Resources/res/.runtime/mpv/darwin-arm64/lib/libmpv.2.dylib
```

同时保留 BakaMusic 主进程日志中与以下关键词有关的行：

```text
libmpv
koffi
dlopen
native playback runtime exited
list native audio devices failed
```

## 发布判定标准

新的 macOS ARM64 DMG 同时满足以下条件才进入发布：

1. 最终 app bundle 签名验证通过；
2. 包内所有 runtime Mach-O 文件最低系统版本不高于 macOS 12；
3. 最终包路径中的 Koffi 与 libmpv 可实际加载；
4. `mpv_initialize` 成功；
5. `decoder-list` 包含 AC-4；
6. `audio-device-list` 调用成功且返回可解析数组；
7. macOS ARM64 真机能够播放本地 WAV/ALAC、DSF、AC-4 和远程音频。
