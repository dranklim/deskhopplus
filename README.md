# DeskHopPlus

![DeskHopPlus config page](img/config-page.gif)

> **中文配置页（本仓库默认分支 `zh-cn`）**
>
> 在 DeskHopPlus v1.2 之上加了中文界面（默认中文、工具栏 EN / 中文 一键切换、语言记在 `localStorage`），v1.3 起再改一处固件配置：**每个输出可以按屏填各自的显示器分辨率**（`monitor_size[7]`）。2D 布局与剪贴板行为仍是上游原样；helper 协议在上游之上多了一段配置/固件帧（`docs/protocol.md` 0x12–0x1D），老固件会把它们丢掉，所以**两边要一起换**。
>
> - 已编译：**v1.8-zh-cn（正式版）** —— `deskhop.uf2`（单镜像，A/B 角色自动识别，版本 1.8 / 1108）+ `deskhopplus-helper-windows.exe`（Windows helper，含本地配置页与「Update firmware…」）；Release 见 [v1.8-zh-cn](https://github.com/dranklim/deskhopplus/releases/tag/v1.8-zh-cn)，上一个正式版见 [v1.4-zh-cn](https://github.com/dranklim/deskhopplus/releases/tag/v1.4-zh-cn)
> - **v1.8-zh-cn 相对 v1.4 的新东西只有一件：固件经 helper 会话更新，并且看得见进度和结果**（`docs/protocol.md` 0x1C / 0x1D，托盘菜单「Update firmware…」）。配置结构**没动**、仍是 `CURRENT_CONFIG_VERSION` 18、不迁移，1.4 的设置照旧。
>   * 推送期间**进度**进托盘 tooltip 与菜单行（`Sending firmware — 37%, 96 of 256 KB`，菜单里的「Update firmware…」同时变灰），失败与结果都留在 tooltip 里直到下一次推送 —— 不再只靠一声会被错过（或根本被系统吞掉）的气球；
>   * **成功以板子自报为准**：写完之后等板子重启回来，读 config **字段 78**（板子运行的镜像版本）与镜像最后一个 4 KB 扇区元数据页里的版本比对（`fw_image_version`，magic `0xf00d`）—— 对上才说 `Firmware updated: the board is running v1.8 (1108)`，对不上报警（`the update did not take`），半分钟没回来也报警；`fw_verdict()` 把这条判定做成纯函数并有单测；
>   * **成对板上不能降级**：板子重启进旧镜像后会看到对端还是新版，按 `fw_upgrade_should_pull`（`peers.version > ours.version ⇒ pull`）自己把新版拉回来 —— 要回退得**两块都刷**；helper 在版本比镜像新时会把这句原因直接写进提示。
>   * 版本号在 1.5–1.8 之间只为「让两边认得出对方」而步进（编码没有 patch 位，`100 + major*1000 + minor`）；1.6/1.7/1.8 的固件代码与 1.5 逐字节相同，只有镜像最后 4 KB 扇区里的版本记录不同，所以 uf2 之间只差 1 个字节、`crc 0x59ef6e43` 相同。
> - **helper 侧的配置页（Windows helper，v1.4-zh-cn 起）—— 改设置不再需要配置模式**：
>   helper 托盘菜单的「Open config page」在 `127.0.0.1` 上起一份页面（`config-helper.htm`：同一份配置页 + `helper_transport.js`），页面发出的请求变成**已有配对会话上**的 CFG 帧（`docs/protocol.md` 0x12–0x17）：`CFG_GET` / `CFG_SET` 读写字段、`CFG_SAVE` 写 flash 并让对端板存自己那份。维护区那四个按钮（闪本板 LED、双板闪灯、进 bootloader、清配置）走 0x18 / 0x19，状态页的「光标跳转追踪」走 0x1A / 0x1B —— 这四样在驱动页上是 vendor 包，而板子只在配置模式下才收 vendor 包（`queue_cfg_packet`），所以它们同样被搬到会话上。于是整条路径**不按热键、不重启、不挂 `DESKHOP` 盘、没有 5 分钟倒计时**，改完点 Save 立刻生效（固件运行期就读 `global_state.config`），键鼠照常用。驱动页（`config.htm` + WebHID）原样保留，两条路并存。
>   * **HTTP 服务只在用时开**：托盘点了才 bind 127.0.0.1:47821；页面关掉时 `pagehide` 发 `POST /api/close`，helper 下一个 tick 里就 `stop()`；没人来则 2 分钟空闲自动收摊（页面每 5 秒打一次 `/api/state` 保活，2 分钟而不是 30 秒是因为后台标签的定时器被浏览器压到每分钟一次）。工具栏最多一个「退出配置」按钮 = 立刻停服务并提示可以关标签。
>   * 页面**不静默**：板子不答（固件还没有这些帧）时连接行直接写出原因，不再逐字段空等超时；`rebootHandler`（板子的 Exit）在这条路上仍隐藏 —— 它意味着离开一个这页从未进入的配置模式。
>   * **更新固件也走这条路**（托盘菜单「Update firmware…」，`docs/protocol.md` 0x1C / 0x1D）：选一个 `.uf2`，helper 把它拆成 256 KB 镜像、每帧 15 页（3840 B + 7 B 帧头，正好在会话 4 KB 载荷内，共 69 个来回）推给板子；板子用**同一个页写入器**（`write_flash_page`）和**同一个端到端 CRC**（`calculate_firmware_crc32`）写到它在跑的那份镜像上，写完校验通过就重启进新固件。**不用按热键、不进配置模式、不挂 `RPI-RP2` 盘、不插拔**；对端板照旧从刚刷好的这块经板间链路把整份镜像拉过去，所以刷一块就等于刷一对。helper 侧只等板子的 ACK（ACK 带回"板子现在到哪个偏移"，所以不需要超时也对得上）；`.uf2` 不是整份镜像、块号越界、地址不对、family id 不是 RP2040、页重复或缺失，都在推之前就被拒绝并写明原因。中途断开会留下半新半旧的镜像 —— 这时按固件自己的规则（`fw_upgrade_must_recover`：push 没有对端能修它）进 ROM 恢复。
>   * 验证：`webconfig_helper_transport_test`（页面侧：字段族齐全、写/存/服务/追踪各自成形、退出与心跳）、`sim/helper_config_sim.cpp`（真固件代码 + 假链路跑 CFG 请求应答）、helper 侧 wine 跑 `config_api_test` / `config_http_test` / `config_service_test`。
> - **v1.4 的固件改动 —— 每台电脑两条接缝（`CURRENT_CONFIG_VERSION` 17 → 18，旧配置自动迁移）**：
>   一台电脑可以同时从**两条边**跨出去。配置页每个输出新增：「第二条接缝方向」（字段 209/214，左/右/上/下/无）、「接缝所在屏」（207/212）、「跨过去的落点屏」（208/213）、「第二条缝所在屏」（210/215）、「第二条缝落点屏」（211/216）；接缝分段每段新增「方向」（217–220 / 221–224），一段只回答一个跨越方向 —— 于是 `A副屏 | A主屏 | B副屏` 加上 `A主屏` 下面 `B主屏` 这种 T 形布局能配出来：
>   * A：`Chain=Left`、`Border=Right`（接缝所在屏 1）、第二条缝 `Bottom`（所在屏 1、落点屏 2）
>   * B：`Chain=Bottom`、`Border=Left`（所在屏 1）、第二条缝 `Top`（所在屏 2、落点屏 1）
>   **「接缝所在屏」填了就以它为准**（不再套用旧规则"与链垂直就任意屏都能跨"），所以 A 副屏底边不会误跨到 B；填 0 就一直保持旧行为。落点屏 0 = 对侧记得的那块屏。旧配置迁移后：新字段全 0（还是那条缝、还是旧规则），每个已配置的分段拿到该输出的 `border_direction` 作为方向。
>   版本 1.4（1104）、`config_t` 608 → 624、`output_t` 208 → 216；helper 协议没动。
>   **配置页的拖动布局也跟上了**（原来只能拖出一条缝）：现在按「每块屏贴边」判定，两块屏共享的那一段边就是一段接缝 —— 把 B 的副屏拖到 A 主屏右边、再把它另一块屏拖到 A 主屏下边，两条缝和两个落点屏自动算出来（`207-216` 与分段方向 `217-224` 一并写进高级字段，等 Save 才下发）。Output A 的屏仍必须排成一条线（固件按它的链定位 A 的屏）；Output B 的屏由接缝定位，可以斜对角。拖到 A 的屏不再贴着别的屏时会拒绝并说明原因，同一台电脑最多两条缝。
> - **v1.3 的固件改动 —— 每屏一份几何（尺寸 + 位置，对应上游 #312 / #313）**：
>   `output_t` 的单一显示器尺寸改成 `monitor_size[7]`（**0 = 用主屏尺寸**），并新增 `monitor_offset[7]`（该屏在链的**横向**上相对主屏起点的像素偏移，**0 = 与主屏齐平**，可负）。Windows 相对模式的指针数学按当前屏的像素算；跨屏（同一台电脑内切屏）时，沿链方向的垂直坐标按「同一像素高度」换算并在不重叠时夹到屏边 —— 混分辨率 / 混高度的屏终于落点对。
>   改的是配置结构，**`CURRENT_CONFIG_VERSION` 15 → 17 —— 但旧配置会被自动迁移过来（`src/config_migrate.c` + `src/include/config_legacy.h` 冻结的旧布局）：设置、热键、配对密钥与共享密钥全都保留，不用重配也不用手写配置文件**；新增的每屏尺寸/偏移从 0 起步（0 = 用主屏尺寸 / 与主屏齐平），旧版那一个 `monitor_width/height` 落到主屏。迁移只在内存里做、开机不写 flash，等你下次保存才落盘成新布局。配置页：「高级 → 按屏显示器尺寸与位置（0 = 用主屏尺寸，偏移以主屏为准）」填 `2–7 号屏 宽/高/偏移`；主屏尺寸仍在「指针速度」区选（或自动探测）。
>   字段 id：尺寸 A 170–181 / B 182–193；偏移 A 194–199 / B 200–205（INT16）。固件版本 1.3（1103）；helper 协议没动，v1.2 的 helper 照旧能用。
>   跨**两台电脑**的接缝：默认仍是归一化 0–65535 + 接缝分段（seam ranges）；配置页「鼠标 → **接缝按物理像素对齐**」（字段 206，开/关）打开后，按每屏尺寸把落点算成「离屏顶同样的像素数」—— 1080 高屏上 270px 处跳到 1440 高屏仍是 270px（6144 而不是 8192）。任一侧没填尺寸就自动退回原映射；你手填的接缝分段仍然优先（那是更明确的指令）。这个字节取自 `_reserved` 的填充位，**v1.3 里 `config_t` 尺寸没变、版本仍是 17，老配置不需要迁移**（v1.4 为两条接缝升到 18，但迁移会保留它）。
> - **布局图（桌面页的 Desk 示意图）v1.4-zh-cn 改版**：标题条只剩一条，横跨整张图上方，未选中任何屏时不画；选中一块屏后它写「输出 A · 窗口 2」（主屏写「输出 A · 主屏」），颜色取它命名的那台电脑，仍然是拖动整台电脑的把手（`step 0.5`；拖单块屏 `step 1`）。A 灰 / B 青绿 各有各的颜色（深色模式各一份），选中的屏用蓝色描边表示选择（不再改填充色，颜色信息不丢）；**左侧图例**画出 A/B 的颜色与系统，单独占一列不与图重叠；行距收紧（盒子 y=14、高 72，两行之间 28 单位；标题条在图上方另留 30）。
> - 改了什么：`webconfig/templates/i18n.js`（210 条 slug→中文）、`i18n.js` 被 `script.js` 顶部 include、`main.html` / `form.html` 挂 `data-i18n`、`page.js` / `layout.js` / `script.js` 的动态文案走 `I18N.t()`
> - 改了配置页之后：`cd webconfig && python3 render.py && python3 check-i18n.py`（漏翻退出码非 0，0 才算过）→ 回仓库根 `./tools/build.sh fw`
> - 主机测试：`cmake -S tests -B tests/build -G Ninja && cmake --build tests/build && ctest --test-dir tests/build` —— 55 项全过（`webconfig_chrome_test` 需要 Chrome，本地跳过）；`crossing_model_test` 里跑的是真跨屏代码 + 一个假世界，已扩成**每屏各有尺寸与偏移**
> - 接缝开关的实测：`screen_geometry_test` 12 组（含 1080↔1440 往返、超界夹到屏底、只用当前屏尺寸）；`sim/` 里第 5 个端到端场景（页面写字段 206 → 存盘 → 重启 → 跨到另一台电脑，开=6144 / 关=8192）；ARM 字段表 dump：207 条里 183 条有效、id 0–206 无重复，206 的 offset 690 − 88 = 602 = `offsetof(config_t, seam_pixel_aligned)`。
> - **没有板子也能跑固件**：`cmake -S sim -B sim/build -G Ninja && cmake --build sim/build && ctest --test-dir sim/build --output-on-failure` —— `sim/` 把 `src/` 全部编成主机可执行文件（假 pico-sdk 头 + 文件级 flash 语义 + 抓取 HID 报告），端到端验证六件事：① 配置页写字段 → `handle_api_msgs` → `save_config` 落 flash → 重启读回；② 老固件（v15）的字节被迁移、设置与配对保留、开机不写 flash；③ 队列里的鼠标报告经 `process_mouse_queue_task` 出 USB；④ 存进 flash 的每屏几何在真实跨屏里生效（1080 → 1440 带 200px 偏移，8192 落成 10696）；⑤ 接缝开关：写字段 206 存盘重启后跨到另一台电脑，开 = 6144（同像素高度）、关 = 8192（原比例）；⑥ 两条接缝的 T 形布局：滑到 A 主屏右边 → 落到 B 的屏 1、滑到 A 主屏下边 → 落到 B 的屏 2、**从 A 副屏下边滑下去不跨任何东西**（这条边没有缝）、B 屏 1 往左与 B 屏 2 往上各自跨回 A 主屏、A 主屏往左仍在链内走到副屏。`sim_hw.c` 是 RP2040 的替身，不是模拟器：没有 PIO / USB 栈 / 第二核，所以它证明的是**固件自己的路径通了**，不是真机行为。
> - 与上游同步：`git fetch origin main && git merge origin/main`（`origin` = `myn/deskhopplus`），冲突只可能落在配置页那几个文件
>
> 下面正文是上游 DeskHopPlus 的原文，未改动。

> **A hard fork of [DeskHop](https://github.com/hrvach/deskhop) by Hrvoje Cavrak.**
>
> DeskHopPlus adds a generalized 2-D screen layout (so the computers can sit above and below each other, not only side by side), per-direction key remapping, a configurable hotkey table, and clipboard sharing over a vendor-defined USB HID channel with per-OS companion helpers.
>
> This is a **hard fork, not a downstream branch.** It deliberately replaces upstream models where they don't fit — most significantly the linear screen chain in `src/mouse.c`, which assumes each computer's monitors are arranged along the same axis as the border between computers.
>
> **Upstream sync policy.** Fixes from upstream — particularly PIO/USB stability work — are evaluated at each upstream **release** and cherry-picked selectively. Feature work is not tracked.
>
> **The layout model has landed.** `src/mouse.c` has diverged past the point where upstream patches apply, and no longer takes them. The sync policy above still covers the rest of the tree, the vendored PIO USB stack above all.
>
> Licensed **GPLv3**, as upstream. All original copyright notices are retained; modified source and build files carry an additional notice recording the change (`Modified by Derek Reynolds, 2026, for deskhopplus.`). The `webconfig/templates/` files do not, because their bytes ship inside the firmware's config page.
>
> **Vendored third-party code.** `pico-sdk/` and `Pico-PIO-USB/` as before, and now `src/core/micro-ecc/` — [micro-ecc](https://github.com/kmackay/micro-ecc), BSD 2-clause and so GPLv3-compatible, which supplies the P-256 the channel's identity keys need (ADR-0008). Vendored rather than fetched because no toolchain here has a package manager and the firmware build must not reach the network; see `src/core/micro-ecc/VENDOR.md` for the commit and what was left out.

---

## What DeskHopPlus adds

DeskHop moves one keyboard and mouse between two computers. DeskHopPlus keeps all of that and adds:

- **Screens above and below.** The two computers can sit one above the other, not only side by side. Each computer's own monitors can run along either axis.
- **Key remapping per direction.** Keys can be changed on their way to one computer and left alone on their way to the other.
- **Cmd/Ctrl swap.** One keyboard works on both a Mac and a PC. Ctrl and Cmd swap for the computer that needs it.
- **Configurable hotkeys.** Every chord is a setting on the config page, not a constant in the source.
- **Clipboard: text, images and files.** Copy on one computer, paste on the other. A large file crosses only when you accept it on the paste side.
- **Crossings without a helper.** With no helper on either computer, the cursor still lands on the correct monitor of a computer with two or more screens. Upstream DeskHop calls this experimental. On Windows, the board copies Windows' own pointer maths to follow the cursor on screens it cannot see.
- **Cursor placement.** A small helper on each computer puts the cursor exactly where it should land, on any monitor, not only the main one.
- **A sealed clipboard.** Clipboard data is encrypted from helper to helper. The boards relay bytes they cannot read.
- **Helpers that install nothing.** One file per computer. No installer, no admin rights, no drivers.

Everything above is in daily use.

## Get started

You need a DeskHop board pair. The hardware is unchanged: see *Hardware*, *PCB* and *Bill of materials* below, or the Elecrow link in the FAQ. Then get the files from the [release page](https://github.com/myn/deskhopplus/releases): `deskhopplus.uf2`, `deskhopplus-helper-macos.zip` and `deskhopplus-helper-windows.exe`.

Helpers exist for macOS and Windows. A Linux computer gets the keyboard and mouse, with no clipboard or cursor placement.

### 1. Flash the firmware

**Blank boards:** hold the button on each Pico while you plug it in. A drive named `RPI-RP2` appears. Copy `deskhopplus.uf2` onto it. Do this for both boards.

**Boards that already run DeskHopPlus:** press **Left Ctrl + Right Shift + C + O**. A drive named `DESKHOP` appears. Copy `deskhopplus.uf2` onto it. The other board upgrades itself over the inter-board link. Details are under *Upgrading firmware* below.

### 2. Install the helper

**macOS** — needs macOS 13 or later on Apple Silicon, or an Intel Mac with the T2 chip. The helper keeps its key in the Secure Enclave.

1. Unzip `deskhopplus-helper-macos.zip`. Move `deskhopplus-helper.app` **with Finder** somewhere it can stay, such as `~/Applications`. Finder, not Terminal: macOS runs a downloaded app that Finder never moved from a hidden temporary copy, and **Start at login** refuses to register that copy. The app runs on Apple Silicon and Intel and is not signed.
2. Double-click it. macOS refuses to open it. If it says the app **cannot be verified**: open **System Settings → Privacy & Security**, scroll down, click **Open Anyway**, and double-click it again. If it says the app **is damaged**, or you would rather use Terminal: run `xattr -dr com.apple.quarantine ~/Applications/deskhopplus-helper.app` and then double-click it again.
3. A menu bar item appears. Click it, then click **Start at login**. From the next login macOS starts the helper for you.

**Windows** — one `.exe`, not signed.

1. Put `deskhopplus-helper-windows.exe` anywhere it can stay.
2. Run it. SmartScreen says *Windows protected your PC*. Click **More info**, then **Run anyway**. This happens once.
3. An icon appears in the notification area. Right-click it, then click **Start at logon**.

### 3. Pair

Start the helper on each computer first. Then press the **pair chord**, **Left Ctrl + Right Shift + P**, once. Both boards open a 60-second pairing window, whichever board the keyboard is on. Each helper pairs by itself and its menu shows **Connected and paired**.

The [user guide](docs/user-guide.md) has the rest: what each menu state means, how the clipboard behaves, how to fix things, and how to remove it all.

### USB identifiers

The boards present their own USB identifiers, [`1209:D35C`](https://pid.codes/1209/D35C/), in normal and config mode. A stock DeskHop presents `1209:C000`. A helper from release 1.1 or earlier looks for `1209:C000` and cannot find a 1.2 board, so update the helpers with the firmware.

---

## Building this fork

```shell
./tools/build.sh
```

That builds the firmware, the macOS helper, and both host test suites. Upstream's `cmake -S . -B build` still works and still does the right thing — the script exists because this fork adds a Swift helper and a second test suite next to the firmware, and because of the version trap described below.

| Target | What it does |
|---|---|
| `./tools/build.sh` | Firmware, helper, and both test suites |
| `./tools/build.sh fw` | Firmware only |
| `./tools/build.sh helper` | The macOS helper and its tests |
| `./tools/build.sh tests` | Both host test suites, no firmware |
| `./tools/build.sh clean` | Remove `build/`, `tests/build/`, `.build/` |

The **Windows helper is not in that list, and cannot be**: this script is a macOS shell script,
and the release executable needs MSVC on a Windows machine. The shipping implementation is the
Rust crate in [`helpers/windows-rs/`](helpers/windows-rs/README.md); CI builds and publishes it on
every push to `main`, so the usual way to get one is to download the artifact rather than to build
it. The C++ implementation in [`helpers/windows/`](helpers/windows/README.md) remains available as
the behavioural reference and compatibility test suite during the replacement.

### `build/` and `.build/` are different trees

They differ by one character and belong to different build systems. Only one of them holds anything you flash:

| Directory | Built by | Holds |
|---|---|---|
| `build/` | CMake | The firmware — **`deskhop.uf2`, the image you flash** |
| `.build/` | SwiftPM | The macOS helper and its tests. Nothing to flash |
| `tests/build/` | CMake | The C core's host test suite |
| `helpers/windows-rs/target/` | Cargo | The shipping Windows helper and its simulator tests. Nothing to flash |
| `helpers/windows/build/` | CMake | The C++ reference Windows helper, on a Windows machine. Nothing to flash |

`.build/` is SwiftPM's hardcoded default, not a choice this project made — a bare `swift build` puts its output there too. All four are gitignored.

### Read the version it prints

Every run ends by naming the artifact to flash, its timestamp, and the firmware version **read back out of `build/deskhop.crc`** — what is actually in the binary, not what `CMakeLists.txt` intended:

```
FLASH THIS  /path/to/deskhopplus/build/deskhop.uf2
  built    2026-10-05 10:07:52
  version  1102  (v1.2, crc 0xd9981727)
```

This matters because only board **A** is flashed directly; board B follows it over the inter-board link. B pulls only when A reports a **newer** firmware version and never on an older one; an equal version is not pulled either (a hand flash is never overwritten at an equal version). So an ordinary rebuild at the same version does not reach both boards on its own: **bump `DH_FW_VERSION_MINOR` in `src/core/dh_version.h` to carry a new build across the pair**. An older image is never pulled whatever its checksum, so putting one on the pair means building it with a higher version number. Firmware and helper versions are independent (`DH_FW_VERSION_*` / `DH_HELPER_VERSION_*` in the same header). A pair left split presents different USB descriptors to the two computers, so confirm both moved rather than assuming.

The timestamp is the artifact's mtime, so an incremental build with no changed inputs won't move it — the same bytes, the same file, correctly left alone. Because that looks identical to a build that never ran, the line says which happened:

```
  built    2026-08-11 12:23:28  ← unchanged: no inputs changed, already current
  built    2026-08-11 12:24:02  ← rebuilt just now
```

### Toolchain

The script finds these itself and fails with the install command if one is missing:

- **CMake** — on `PATH`, or `CMake.app`
- **Arm GNU Toolchain** — `brew install --cask gcc-arm-embedded`. Its `.pkg` step needs `sudo` in an interactive terminal; it fails headless. Located by glob under `/Applications/ArmGNUToolchain/*/`, so a version upgrade doesn't silently fall back to a system `gcc`
- **Swift** — from the Command Line Tools, for the macOS helper only
- **MSVC** — Windows only, for the Rust and C++ Windows helper builds. Not something this script looks for:
  nothing else in the tree needs it, and nothing on a Mac can use it

Rebuilding the web UI (`webconfig/`) and the disk image (`disk/`) is unchanged from upstream and not covered by the script.

### Hardware verification

Changes to the USB descriptors or the helper channel are verified against real boards, with the procedures recorded in [`docs/verification/`](docs/verification/) so each change has a baseline to compare against.

---

The original DeskHop README follows.

Did you ever notice how, in the crazy world of tech, there's always that one quirky little project trying to solve a problem so niche that its only competitors might be a left-handed screwdriver and a self-hiding alarm clock?

I use two different computers in my daily workflow and share a single keyboard/mouse pair between them. Trying several USB switching boxes found on Amazon made me realize they all suffer from similar issues - it takes a while to switch, the process is quite clumsy when trying to find the button and frankly, it just doesn't get any better with time.

All I wanted was a way to use a keyboard shortcut to quickly switch outputs, paired with the ability to do the same by magically moving the mouse pointer between monitors. This project enables you to do both, even if your computers run different operating systems!

![DeskHop case and board](img/case_and_board_s.png)

## Features

- Completely **[free and open source](https://certification.oshwa.org/de000149.html)**
- No noticeable delay when switching
- Simply drag the mouse pointer between computers
- No software installed — **DeskHopPlus:** still true for the keyboard and mouse, and for crossings between monitors. Clipboard sharing and exact cursor placement need the helper in *Get started* above.
- Affordable and obtainable components (<15€)
- 3D printable snap-fit case
- Full Galvanic isolation between your outputs
- Works with Linux, macOS and Windows

[User Manual](misc/user-manual.pdf) is now available

![Open Source Hardware Logo](img/oshw.svg)

------

## How it works

The device acts as an intermediary between your keyboard/mouse and the computer, establishing and maintaining connections with both computers at once. Then it chooses where to forward your mouse and keystrokes to, depending on your selection. Keyboard follows the mouse and vice versa, so just dragging the mouse to the other desktop will switch both.

## Mouse

To get the mouse cursor to magically jump across, the mouse hid report descriptor was changed to use absolute coordinates and then the mouse reports (that still come in relative movements) accumulate internally, keeping the accurate tally on the position.

When you try to leave the monitor area in the direction of the other monitor, it keeps the Y coordinate and swaps the maximum X for a minimum X, then flips the outputs. This ensures that the cursor seamlessly appears at the same height on the other monitor, enhancing the perception of a smooth transition.

![DeskHop Mouse Demo](img/deskhop-demo.gif)

<p align="center"> Dragging the mouse from Mac to Linux automatically switches outputs. </p>

------

The actual switch happens at the very moment when one arrow stops moving and the other one starts.

## Keyboard

Acting as a USB Host and querying your keyboard periodically, it looks for a preconfigured hotkey in the hid report (usually Ctrl + Caps Lock for me). When found, it will forward all subsequent characters to the other output.

To have a visual indication which output you are using at any given moment, you can repurpose keyboard LEDs and have them provide the necessary feedback.

It also remembers the LED state for each computer, so you can pick up exactly how you left it.

![DeskHop Typing Demo](img/demo-typing.gif)

## How to build

To avoid version mismatch and reported path issues when building, as well as to save you from having to download a large SDK, the project now bundles minimal pico sdk and tinyusb.

On a Debian/Ubuntu systems, make sure to install these:

```shell
apt update
apt install \
    build-essential \
    cmake \
    gcc-arm-none-eabi \
    libnewlib-arm-none-eabi \
    python3
```

You should be able to build by running:

```shell
cmake -S . -B build
cmake --build build
```

additionally, to rebuild web UI check webconfig/ and execute ```./render.py```, you'll need jinja2 installed.

An alternative can be to use docker via 'docker compose' or 'docker-compose':
```
docker-compose -f misc/docker.yml run --rm build_container
```
This ensures reproducible builds.

The disk image is rebuilt for you **if mtools is installed**: `cmake --build` then regenerates it whenever the config page changes, and fails the build if the page no longer fits. mtools needs no mounting and no root, so it works the same on macOS, Linux and CI. Without it the committed image is used as-is and CMake says so — which means a config UI change will not reach the firmware, so install mtools before editing the web config (and delete `CMakeCache.txt`, which caches the lookup). To build the image by hand, run ```./create.sh``` in the disk/ folder.

## Using a pre-built image

Alternatively, you can use the [pre-built images](https://github.com/myn/deskhopplus/releases) — **DeskHopPlus:** this fork's releases, not DeskHop's. A stock DeskHop image does not pair with the helpers. This fork numbers its own releases from 1.0; the version numbers below are DeskHop's. Since version 0.6 there is only a single universal image. You need the .uf2 file which you simply copy to the device in one of the following ways:

## Upgrading firmware

**Option 1** - (firmware 0.6 and later) Put the device in "config mode" by simultaneously pressing **left ctrl + right shift + c + o**. Device your keyboard is plugged into will reboot and turn into a USB drive called "DESKHOP". All you need to do is copy the .uf2 file to it. Once image is verified, device will flash and reboot, then proceed to upgrade the other board. During this operation the led will blink. Once it's done, it will write flash and reboot, completing the operation.

_Note_ - This is not an actual generic USB drive, you can't use it to copy files to it.

**Option 2** - Using the ROM bootloader - hold the on-board button while connecting each Pico and copy the uf2 to the flash drive that appears. Images later than 0.6 support holding the button without having to fiddle around the power supply, but the "hold button while plugging" should always work, regardless of device state.

**Option 3** - CDC Flash Command (Debug builds only) - If the firmware was built with `DH_DEBUG_CDC_FLASH=ON`, you can trigger bootloader mode via CDC serial command:
```shell
echo -n 'flash' > /dev/tty.usbmodem11104
```
This immediately resets the device into bootloader mode where it appears as "RPI-RP2" drive. This feature is intended for development workflows.

## Misc features

### Mouse slowdown

Ever tried to move that YT video slider to a specific position but your mouse moves too jumpy and suddenly you are moving your hand super-carefully like you're 5 and playing "Operation" all over again?

**Press Right Alt + M** to toggle a slow-mouse mode. The mouse pointer will slow down considerably, enabling you to get the finer precision work done and still have your mouse moving normally by quickly pressing the same keys again.

### Switch Lock

If you want to lock yourself to one screen, use ```Right Alt + K```.
This will make sure you won't accidentally leave your current screen. To turn off, press the same key combo again.

### Lock Both Screens

You can lock both computers at once by using ```Right Alt + L```.
To make use of this feature, first set up the OS for each output in config (since the shortcuts are different).

### Gaming Mode

If you're gaming, there is a chance your game might not work properly with absolute mouse mode. To address that issue, a **gaming mode** is introduced, toggled by ```LEFT CTRL + RIGHT SHIFT + G```. When in gaming mode, you are locked to the current screen and your mouse behaves like a standard relative mouse. This should also fix various virtual machine issues, currently unsupported operating systems etc.

### Screensaver

Supposedly built in to prevent computer from entering standby, but truth be told - it is just fun to watch. **Off by default**, will make your mouse pointer bounce around the screen like a Pong ball. When enabled, it activates after a period of inactivity and automatically switches off as soon as you send any output towards that screen. **DeskHopPlus:** set the idle and maximum times per output on the config page, in seconds.

Potential usage example - I have a buggy USB dock that won't resume video from standby, so not allowing it to sleep can be a handy workaround.

## Hardware

[The circuit](schematics/DeskHop_v1.1.pdf) is based on two Raspberry Pi Pico boards, chosen because they are cheap (4.10 € / pc), can be hand soldered and most suppliers have them in stock.

The Picos are connected using UART and separated by an Analog Devices ADuM1201 dual-channel digital isolator (~3€) or a much cheaper, faster and pin-compatible TI ISO7721DR (~1.5€) which is the preferred choice.

While they normally don't have support for dual USB, thanks to an [amazing project](https://github.com/sekigon-gonnoc/Pico-PIO-USB) where USB is implemented using the programmable IO wizardry found in RP2040, there is support for it to act both as an USB host and device.

## PCB [updated]

To keep things as simple as possible for DIY builds, the traces were kept on one side and the number of parts kept to a minimum.

![PCB Image](img/plocica2.png)

USB D+/D- differential lines should be identical in length, but they are slightly asymmetrical on purpose to counter the length difference on the corresponding GPIO traces PICO PCB itself, so the overall lengths should match.

Zd (differential impedance) is aimed as 90 ohm (managed to get ~107, close enough :)).

The thickness is designed to be 1.6 mm for snap-fit to work as expected.

There are 2 versions of the PCB (no major differences for the user). Original (v1.0) is easier to solder and assemble, while v1.1 offers some upgrades like:

- added ESD protection (TPD4E1U06DBVR)
- added VBUS capacitor for the keyboard/mouse connectors
- silkscreen orientation markings
- holes for clone boards with headers pre-soldered and easier alignment
- USB 27 ohm resistors

  This version is slightly more difficult to hand solder due to the small transient voltage suppressor IC and 0805 resistors, but it's totally doable. TVS can in theory be omitted (not advised) and it will still work.

Upcoming - board with bare rp2040s that doesn't need Picos, is smaller and more convenient.

## Case

Since I'm not very good with 3d, the case is [simple and basic](case/) but does the job. It should be easy to print, uses ~33g of filament and takes a couple of hours.

Horizontal PCB movements are countered by pegs sliding through holes and vertical movements by snap-fit lugs on the sides - no screws required. The case was given a slight redesign to feature the logo and two additional snap-fit lugs, so it provides a better seal.

Micro USB connectors on both boards are offset from the side of the case, so slightly larger holes should allow for cables to reach in.

The lid is of a snap-fit design, with a screwdriver slot for opening. The markings on top are recessed and can be finished with e.g. crayons to give better contrast (or simply left as-is).

![DeskHop with 3D Printed Case](img/deskhop-case.gif)

## Bill of materials

<details closed>
  <summary>Click here to view original PCB v1.0 BOM</summary>

| Component          | Qty | Unit Price / € | Price / €|
|--------------------|-----|----------------|----------|
| Raspberry Pi Pico  | 2   | 4.10           | 8.20     |
| ADuM1201BRZ        | 1   | 2.59           | 2.59     |
| Cap 1206 SMD 100nF | 2   | 0.09           | 0.18     |
| USB-A PCB conn.    | 2   | 0.20           | 0.40     |
| Headers 2.54 1x03  | 2   | 0.08           | 0.16     |
|                    |     |                |          |
|                    |     |          Total | 11.53    |

TI ISO7721DR can be used instead of the ADuM - it's pin-compatible, much cheaper and with better specs.

</details>

### PCB v1.1

| Component      | Part                | Qty | Unit Price / € | Price / €|
|----------------|---------------------|-----|----------------|----------|
|     U1, U2     | Raspberry Pi Pico   | 2   | 4.10           | 8.20     |
|     J1, J4     | USB-A PCB conn.     | 2   | 0.20           | 0.40     |
|       U4       | TI ISO7721DR        | 1   | 1.40           | 1.40     |
|                | (**OR** ADuM1201BRZ)|     |                |          |
|     C1, C2     | Cap 0805 SMD 100nF  | 2   | 0.09           | 0.18     |
| R1, R2, R3, R4 | Res 0805 SMD 27ohm  | 4   | 0.03           | 0.12     |
|     U3, U5     | TPD4E1U06DBVR       | 2   | 0.31           | 0.62     |
|     C3, C4     | Cap 4.7uF SMD 0805  | 2   | 0.07           | 0.14     |
|     J2, J3     | Headers 2.54 1x03   | 2   | 0.08           | 0.16     |
|                |                     |     |                |          |
|                |                     |     |          Total | 11.22    |

USB-A connector can be Molex MX-67643-0910 or a cheaper/budget one that shares the same dimensions.

Additional steps:

- making the PCB ([Gerber provided](pcb/), choose 1.6 mm thickness)
- 3d printing the case ([stl files provided](case/), ~33g filament)

## Assembly guide

If you have some experience with electronics, you don't need this. However, some of you might not, and in that case this video might help guide you through the process. Please note, after soldering you should clean the flux from the PCB to prevent corrosion.

The standard process to do that is using isopropyl alcohol and an old toothbrush. But guess what? I'm not putting my old toothbrush online, so you'll just have to improvise that part :)

[![PCB Assembly Guide](img/yt-video-s.jpg)](https://www.youtube.com/watch?v=LxI9NYi_oOU)

[NOTE] The video assembly guide covers pcb v1.0. The revised version is very similar and the procedure is basically the same.

## Usage guide

### Keyboard shortcuts - (fw versions 0.68+)

_Config_:

- ~~```Left Shift```~~ ```Left Ctrl + Right Shift + C + O``` - enter config mode
- ```Right Shift + F12 + D``` - remove flash config
- ```Right Shift + F12 + Y``` - save screen switch offset

_Usage_:

- ```Right Alt + M``` - Toggle slower mouse mode
- ```Right Alt + K``` - Lock/Unlock mouse desktop switching
- ```Right Alt + L``` - Lock both outputs at once (set output OS before, see shortcuts below)
- ~~```Left Shift```~~ ```Left CTRL + Right Shift + G``` - Toggle gaming mode (lock to screen, act as standard mouse)
- ```Left CTRL + Right Shift + S``` - Enable screensaver
- ```Left CTRL + Right Shift + X``` - Disable screensaver
- ```Left CTRL + Caps Lock``` - Switch between outputs

**DeskHopPlus:** every chord above is a default you can change on the config page. The [user guide](docs/user-guide.md#hotkeys) lists them all, with the jitter screensaver, the bootloader chords and the fixed pair chord, `Left Ctrl + Right Shift + P`.

Note: some keyboards don't send both shifts at the same time properly, that's why the shortcut was changed - to work for everyone. Apologies for the confusion.

### Switch cursor height calibration

This step is not required, but it can be handy if your screens are not perfectly aligned or differ in size. The objective is to have the mouse pointer come out at exactly the same height.

![Border height difference](img/border_top_s.png)

Just park your mouse on the LARGER screen at the height of the smaller/lower screen (illustrated) and press ```Right Shift + F12 + Y```. Your LED (and caps lock) should flash in confirmation. **DeskHopPlus:** only the board LED flashes ([#101](https://github.com/myn/deskhopplus/issues/101)). With monitors of different sizes, set the *Seam ranges* instead (see the [user guide](docs/user-guide.md#seam-ranges-which-monitor-meets-which)).

Repeat for the bottom border (if it's above the larger screen's border). This will get saved to flash and it should keep this calibration value from now on.

### Multiple screens per output

**DeskHopPlus:** each computer can drive up to seven monitors, in a row or a column, and the cursor lands on the correct one. This works with or without a helper. Upstream's experimental workaround is gone.

1. Open the config page. Set **Operating System** on each output.
2. In **Desk**, drag the monitors until the picture matches your desk (see the [user guide](docs/user-guide.md#where-the-computers-sit)).
3. On a Windows computer with two or more monitors and no helper, also set its pointer speed and monitor size, and turn off Enhance pointer precision (see [Crossings early or late?](docs/user-guide.md#crossings-early-or-late-check-these-3-settings)).

With a helper on a computer, the helper puts the cursor on the exact pixel. Without one, the board works out where the cursor is and gives it a small push onto the next monitor.

### Web configuration mode

Starting with fw 0.6, an improved configuration mode is introduced. To configure your device, follow these instructions:

1. Press Left Ctrl + Right Shift + C + O - your device will reboot and enter configuration mode (on the side your keyboard is plugged into). LED will keep blinking during the configuration session.

1. A new USB drive will appear named "DESKHOP" with a single file, config.htm

1. Open that file with Chromium / Chrome. Unfortunately FF is not supported right now, since they avoid implementing WebHID.

1. Click connect and allow deskhop device to pair.

   ![Web Browser with URL](img/connect-dialog.png)

1. Configure the options as you wish and click save to write to device.

1. Click "exit" in the menu to leave configuration mode for added safety. **DeskHopPlus:** on a Mac, eject `DESKHOP` in Finder first (see the [user guide](docs/user-guide.md#layout-remapping-and-hotkeys)).

<details closed>
  <summary>Linux doesn't see device? Click here.</summary>

**Q**: Chromium on Linux doesn't work.

**A**: You probably need to tweak /dev permissions or create a corresponding udev rules file and make sure your user is in the right group, like so:

/etc/udev/rules.d/99-deskhop.rules

```plain
KERNEL=="hidraw*", SUBSYSTEM=="hidraw", ATTRS{idVendor}=="1209", ATTRS{idProduct}=="d35c", GROUP="plugdev", MODE="0660"
```

</details><br />

**Q**: Why not simply create a nice online web page like Via instead of dealing with this weird USB drive thing?

**A**: Loading javascript from a random online location that interacts with your input devices is a potential security risk. The configuration web page is local only and nothing is ever loaded externally.

Please note the config web page is not "weird" because of deliberate obfuscation - it's self-decompressing due to very limited storage. Entire source is 100% open and a part of this repo. You are encouraged to rebuild everything yourself.

### Functional verification

When you connect a new USB peripheral, the board will flash the led twice, and instruct the other board to do the same. This way you can test if USB and outgoing communication works for each board.

Do this test by first plugging the keyboard on one side and then on the other. If everything is OK, leds will flash quickly back and forth in both cases.

## Security and Safety

Some features are missing on purpose, despite the fact it would make the device easier to use or simpler to configure. Here is a quick breakdown of these decisions:

- There is no copy-paste or _any_ information sharing between systems. This prevents information leakage. **DeskHopPlus:** no longer true. When a helper runs on both computers the clipboard crosses, sealed helper to helper (see *What DeskHopPlus adds*). Each direction can be turned off on the config page. With no helper, nothing crosses, as before.
- No webhid device management without explicit user consent. No inbound connectivity from the output computers, with the only exception of standard keyboard LED on/off messages and hard limited to 1 byte of data. **DeskHopPlus:** the helper channel is inbound connectivity. It is a separate vendor HID interface. It works only for a helper paired by a physical chord press on the keyboard, and every frame of a session is authenticated.
- No FW upgrade triggering from the outputs. Only explicit and deliberate user action through a special keyboard shortcut may do that.
- No plugged-in keyboard/mouse custom endpoints are exposed or information forwarded towards these devices. Their potential vulnerabilities are effectively firewalled from the computer.
- No input history is allowed to be retained.
- No device-initiated keystrokes, for any reason. Only thing that comes out is what you type/trigger.
- Outputs are physically separated and galvanically isolated with a minimal isolation voltage of 2kV.
- All packets exchanged between devices are of fixed length, config options transferred are limited to a short list. Most options are read-only. Cross-device firmware upgrades can be disabled. **DeskHopPlus:** there is no such switch. Board B pulls a newer image from board A, or a different image of the same version.
- There is no bluetooth or wifi, networking, Internet access, etc.
- No connected computer is considered trusted under any circumstances.
- Configuration mode is automatically disabled after a period of inactivity.
- Entirety of the code is open source, without any binary blobs and thoroughly commented to explain its purpose. I encourage you to never trust anyone and always make sure you know what you are running by doing a manual audit.

This still doesn't guarantee anything, but I believe it makes a reasonable set of ground rules to keep you safe and protected.

## FAQ

1. I just have two Picos, can I do without a PCB and isolator?

   _Sure. Having an isolator is recommended but it should work without it._

1. What happens if I have two different resolutions on my monitors?

   _The mouse movement is done in abstract coordinate space and your computer figures out how that corresponds with the physical screen, so it should just work._ **DeskHopPlus:** on a Windows computer with two or more monitors and no helper, set its monitor size on the config page.

1. Where can I buy it?

   _I'm not selling anything, this is just a personal, non-commercial hobby project._

   _**UPDATE 1**: It seems you can order it in QTY of 1 (for either PCB, assembled PCB or a fully assembled device) from [Elecrow if you follow this link](https://www.elecrow.com/deskhop-fast-desktop-switching.html)_
   _As reported by users, your **board will arrive blank** and you have to write the firmware yourself._

   _**UPDATE 2**: I never asked Elecrow for anything, but a couple of days ago they offered to sponsor the project with a small budget that will be used for future board prototyping. Since my goal is to create a better board with more than 2 outputs etc, I believe prototyping services might be beneficial to the project._

1. When the active screen is changed via the mouse, does the keyboard follow (and vice versa)?

   _Yes, the idea was to make it behave like it was one single computer._

1. Will this work with keyboard/mouse combo dongles, like the Logitech Unifying receiver?

   _It should work. After a recent FW update, support for combo receivers should be much better._

1. Will this work with wireless mice and keyboards that have separate wireless receivers (one for the mouse, another for the keyboard)?

   _It should work - tried an Anker wireless mouse with a separate receiver and that worked just fine._

1. I have issues with build or compilation

   _Check out the [Troubleshooting Wiki](https://github.com/hrvach/deskhop/wiki/Troubleshooting) that might have some answers._

## Software Alternatives

There are several software alternatives you can use if that works in your particular situation.

1. [Barrier](https://github.com/debauchee/barrier) - Free, Open Source
1. [Input Leap](https://github.com/input-leap/input-leap) - Free, Open Source
1. [Synergy](https://symless.com/synergy) - Commercial
1. [Mouse Without Borders](https://www.microsoft.com/en-us/garage/wall-of-fame/mouse-without-borders/) - Free, Windows only
1. [Universal Control](https://support.apple.com/en-my/HT212757) - Free, Apple thing

## Shortcomings

- Code needs cleanup, some refactoring etc.
- Not tested with a wide variety of devices, I don't know how it will work with your hardware. There is a reasonable chance things might not work out-of-the-box.
- Advanced keyboards (with knobs, extra buttons or sliders) will probably face issues where this additional hardware doesn't work.
- Super-modern mice with 300 buttons might see some buttons not work as expected.
- NOTE: **Both computers need to be connected and provide power to the USB for this to work** (as each board gets powered by the computer it plugs into). Many desktops and laptops will provide power even when shut down nowadays. If you need to run with one board fully disconnected, you should be able to use a USB hub to plug both keyboard and mouse to a single port.

## Progress

So, what's the deal with all the enthusiasm? I can't believe it - please allow me to thank you all! I've never expected this kind of interest in a simple personal project, so the initial features are pretty basic (just like my cooking skills) and mostly cover my own usecase. Stay tuned for firmware updates that should bring wider device compatibility, more features and less bugs. As this is a hobby project, I appreciate your understanding for being time-constrained and promise to do the best I can.

Planned features:

- Better workarounds for multiscreen windows and macos — **DeskHopPlus:** done, with or without a helper.
- Transparent / Gaming mode
- Support for more than 2 outputs
- Improvements on the configuration UI
- ... and more!

Working on a _lite_ version which provides basic functionality with just a single Pico W board, lowering the cost even further and enabling you to try it out even with no added hardware or PCB.

Mouse polling should now work at 1000 Hz (the dips in the graph is my arm hurting from all the movement :-)):

![Mouse polling rate](img/polling_rate.png)

## Sponsor / donate

I'm NOT doing this for profit or any other reason except to try and help people by creating a better working environment for everyone.
If you want to support the project further, please consider making a small donation towards a charity like **Doctors Without Borders**.

[![Donate to Doctors Without Borders, with PayPal](https://www.paypalobjects.com/en_US/i/btn/btn_donateCC_LG.gif)](https://donate.doctorswithoutborders.org/secure/donate)

Please allow me to thank everyone who helped or considering it!

## Disclaimer

I kindly request that anyone attempting to build this project understands and acknowledges that I am not liable for any injuries, damages, or other consequences. Your safety is important, and I encourage you to approach this project carefully, taking necessary precautions and assuming personal responsibility for your well-being throughout the process. Please don't get electrocuted, burned, stressed or angry. Have fun and enjoy!

Happy switchin'!
