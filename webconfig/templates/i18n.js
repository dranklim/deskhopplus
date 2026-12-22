/* ==========================================================================
 * i18n — 中英双语界面（移植自 Movio 的 i18n 模块，GPL-3.0）
 *
 * 设计：页面上每个可翻译元素的英文原文留在 HTML 里（作为兜底与回归基准），
 * 元素带 data-i18n 属性（值是 slug），本文件按 slug 查中文。
 * 这样英文版永远是模板原文，不会因为翻译漏项而出现空白。
 *
 * 可选属性：
 *   data-i18n            文本（textContent）
 *   data-i18n-title      title 属性
 *   data-i18n-arm        data-arm 属性（按钮二次确认文案）
 *   data-i18n-aria       aria-label
 *   data-i18n-ph         placeholder
 * ========================================================================== */

const I18N = (function () {
  "use strict";

  /* 字典：slug -> 中文。缺项时回退到元素自身的英文原文。 */
  const ZH = {
    "sec:desk": "桌面",
    "sec:keyboard": "键盘与鼠标",
    "sec:hotkeys": "热键",
    "sec:clipboard": "剪贴板",
    "sec:status": "状态",
    "sec:service": "维护",
    "ui:connect": "连接",
    "ui:read": "读取",
    "ui:save": "保存",
    "ui:exit": "退出",
    "ui:exitHelper": "退出配置",
    "ui:helperStopped": "配置服务已停止，可以关闭此标签",
    "ui:notConnected": "未连接",
    "ui:connectedConfig": "已连接 — 配置模式",
    "ui:connectedConfigError": "未连接 — ",
    "warn:noWebhid": "此浏览器不支持 WebHID。",
    "warn:noWebhidBody": "请用 Chrome 或其他 Chromium 内核浏览器打开本页，才能连上板子。",
    "refuse:saveRefused": "保存被拒绝。",
    "desk:connectToSee": "连接后即可看到你的显示器布局。",
    "hint:dragLabel": "拖动标签条可以移动整台电脑；把 Main 拖到本机最后一个编号屏上可以翻转排列方向。拖动过程中就会校验吸附位置。点一台电脑可以看它下面的设置。沿接缝的偏移量存在 Advanced 里的 Segment Start / End。",
    "hint:saveThenTry": "保存后，保持本页连接再试布局。要多屏跳转正确，等 helper 显示「已连接并配对 — 配置模式」。如果它显示「设备在配置模式」，请先按 Exit 再测多屏跳转。进出配置模式都会重启，5 分钟无操作会自动退出。在 Mac 上，先按 Exit 或等超时之前，请在访达里推出 DESKHOP 盘 —— 已挂载的盘突然消失会让 macOS 的磁盘挂载器卡住。",
    "desk:outputA": "输出 A",
    "desk:outputB": "输出 B",
    "desk:advanced": "高级",
    "hint:idleWake": "空闲时：任意按键或鼠标移动都会唤醒。配置模式一定会闪灯。",
    "hint:sleepSync": "睡眠同步：你正在用的电脑睡了，另一台也一起睡。空闲时睡眠：如果另一台已经睡了，你正在用的这台在这段时间没有输入后也睡。「立即」表示另一台一睡它就跟着睡。",
    "hint:hotkeyFormat": "键名用 + 连接，例如 lctrl+rshift+c+o。",
    "status:cursorTrace": "光标跳转追踪",
    "status:readTrace": "读取追踪",
    "status:noTrace": "尚未读取追踪。",
    "service:blinkThis": "让本板 LED 闪烁",
    "service:blinkBoth": "让两块板的 LED 一起闪",
    "service:bootloader": "重启进入引导模式以升级固件",
    "service:wipe": "清除所有设置与 helper 配对信息",
    "service:blink": "闪烁",
    "service:blinkBothBtn": "双闪",
    "service:bootloaderBtn": "引导模式",
    "service:wipeBtn": "清除配置",
    "service:armReboot": "再点一次即重启",
    "service:armWipe": "再点一次即清除",
    "layout:main": "Main",
    "layout:window": "窗口 ",
    "layout:monitorLayout": "显示器布局",
    "layout:releaseToApply": "松开即应用。",
    "layout:segmentsNotSet": "分段尚未设置。移动一块显示器即可设置。",
    "layout:seamHeight": "接缝高度",
    "layout:seamAll": "整条边",
    "layout:seamUpper": "上半",
    "layout:seamLower": "下半",
    "layout:seamFrom": "从",
    "layout:seamTo": "到",
    "layout:alignSides": "两边对齐",
    "layout:segmentsDiffer": "接缝两边的分段不同：跨屏时一边的分段等比映射到另一边，落点高度会被拉伸。想和手同高，把两边设成相同的起点和终点。",
    "layout:notAddedMax": "未添加：每台电脑最多 7 块显示器。",
    "layout:notMovedSides": "未移动：两台电脑会在 {n} 条边上相接，固件只支持 2 条。",
    "layout:notMovedStack": "未移动：紧贴另一台电脑的那几块屏必须排成一条边。",
    "layout:notMovedLine": "未移动：Output A 的显示器必须排成一条线，请拖标签条整体移动它。",
    "layout:notMovedShape": "未移动：那块屏要么紧贴另一台电脑，要么和已经贴上的屏排齐。",
    "layout:notMovedOverlap": "未移动：两台电脑会重叠。请让它们边缘相接。",
    "layout:notRemovedMain": "未移除：每台电脑的主屏不能删。",
    "layout:customInAdvanced": "自定义值在「高级」里设置。在这里移动显示器会覆盖它们。",
    "page:custom": "自定义",
    "page:detected": "检测到：",
    "page:monitorSize": "显示器尺寸",
    "page:speed": "速度",
    "page:speedY": "速度 Y",
    "page:other": "其他",
    "page:widthPx": "宽度（像素）",
    "page:heightPx": "高度（像素）",
    "page:mainFeelsDifferent": "主屏的手感和其它屏略有不同。",
    "page:speedClampLow": "该指针速度需要小于 1，页面按 1 处理。",
    "page:speedClampHigh": "该指针速度需要大于 128，页面按 128 处理。",
    "page:speedYFollowsShape": "速度 Y 跟随屏幕形状，所以两个方向手感一致。",
    "page:output": "输出 ",
    "form:segment": "分段 ",
    "form:dir": "方向 ",
    "form:screen": "屏幕 ",
    "form:start": "起点 ",
    "form:end": "终点 ",
    "form:noTimeLimit": "0 = 不限时",
    "form:secondsRange": "0 到略小于 4,295 秒",
    "form:phOverrides": "capslock=lctrl",
    "form:phPassthrough": "capslock, f1",
    "f:After": "之后",
    "f:Block clipboard A to B": "禁止 A → B 剪贴板",
    "f:Block clipboard B to A": "禁止 B → A 剪贴板",
    "f:Border Direction": "接缝方向",
    "f:Build": "构建",
    "f:Chain Direction": "屏幕排列方向",
    "f:Channel drops (since this boot)": "通道丢包（自本次启动）",
    "f:Clipboard size cap (MB)": "剪贴板上限（MB）",
    "f:Cursor Park Position": "光标停放位置",
    "f:Enable Acceleration": "启用鼠标加速",
    "f:Enforce Ports": "固定端口",
    "f:Force KBD Boot Protocol": "强制键盘引导协议",
    "f:Force Mouse Boot Mode": "强制鼠标引导模式",
    "f:From peer board": "来自对面板",
    "f:Idle Time (seconds)": "空闲时间（秒）",
    "f:Inter-board refused": "板间拒绝",
    "f:Jump Threshold": "跨越阈值",
    "f:KBD LED as Indicator": "键盘 LED 作指示",
    "f:Key mapping": "按键映射",
    "f:Keyboard": "键盘",
    "f:Legacy seam fallback end (not layout offset)": "旧版接缝回退终点（不是布局偏移）",
    "f:Legacy seam fallback start (not layout offset)": "旧版接缝回退起点（不是布局偏移）",
    "f:Max Time (seconds)": "最长时间（秒）",
    "f:Mode": "模式",
    "f:Mouse": "鼠标",
    "f:Only If Inactive": "仅当未活动",
    "f:Operating System": "操作系统",
    "f:Other board FW checksum": "对面固件校验和",
    "f:Other board FW version": "对面固件版本",
    "f:Outbound refused": "出站拒绝",
    "f:Paired helper": "已配对 helper",
    "f:Peer frames truncated": "对面帧被截断",
    "f:Peer orphan packets": "对面孤立包",
    "f:Pointer speed": "指针速度",
    "f:Power": "电源",
    "f:Relay queue refused": "中继队列拒绝",
    "f:Reports not taken": "未接收的报文",
    "f:Running FW checksum": "运行固件校验和",
    "f:Screen Count": "屏幕数量",
    "f:Screensaver": "屏保",
    "f:Seam ranges — Start/End show layout offset": "接缝分段 —— Start/End 是布局偏移",
    "f:Seam pixel alignment": "接缝按物理像素对齐",
    "f:Height between own screens": "本机两块屏之间的落点高度",
    "o:Mirror from the facing edges": "从相向边镜像",
    "o:The row the OS kept": "按系统留下的行",
    "o:Whole edge scaled": "整条边等比缩放",
    "f:Second border direction": "第二条接缝方向",
    "f:Border screen": "接缝所在屏",
    "f:Landing screen": "跨过去的落点屏",
    "f:Second seam screen": "第二条缝所在屏",
    "f:Second landing screen": "第二条缝落点屏",
    "f:Sleep sync": "睡眠同步",
    "f:Sleep when idle": "空闲多久后睡眠",
    "f:Same speed both directions": "两个方向同速",
    "f:Speed X": "速度 X",
    "f:Speed Y": "速度 Y",
    "f:Status LED": "状态 LED",
    "f:Swap Ctrl and Cmd": "交换 Ctrl 与 Cmd",
    "f:This board FW version": "本板固件版本",
    "f:Turn off": "关闭",
    "o:Off": "关",
    "o:On": "开",
    "o:Linux": "Linux",
    "o:MacOS": "macOS",
    "o:Windows": "Windows",
    "o:Android": "Android",
    "o:Other": "其他",
    "o:None": "无",
    "o:Left": "左",
    "o:Right": "右",
    "o:Top": "上",
    "o:Bottom": "下",
    "o:Previous": "上一次",
    "o:Disabled": "关闭",
    "o:Pong": "乒乓",
    "o:Jitter": "抖动",
    "o:Never": "从不",
    "o:Immediately": "立即",
    "o:1 minute": "1 分钟",
    "o:15 minutes": "15 分钟",
    "o:30 minutes": "30 分钟",
    "o:1 hour": "1 小时",
    "o:2 hours": "2 小时",
    "f:output_toggle": "切换输出",
    "f:mouse_zoom": "慢速鼠标",
    "f:switch_lock": "禁止跨屏",
    "f:screen_lock": "锁定两台电脑",
    "f:gaming_mode": "游戏模式",
    "f:screensaver_pong": "屏保（乒乓）",
    "f:screensaver_jitter": "屏保（抖动）",
    "f:screensaver_disable": "关闭屏保",
    "f:wipe_config": "清除配置",
    "f:screen_seam": "保存接缝高度",
    "f:config_mode": "配置模式",
    "f:firmware_upgrade_a": "升级固件（A 板）",
    "f:firmware_upgrade_b": "升级固件（B 板）",
    "f:Per-screen monitor size and position": "按屏显示器尺寸与位置（0 = 用主屏尺寸，偏移以主屏为准）",
    "f:Screen 2 width": "2 号屏宽度",
    "f:Screen 2 height": "2 号屏高度",
    "f:Screen 3 width": "3 号屏宽度",
    "f:Screen 3 height": "3 号屏高度",
    "f:Screen 4 width": "4 号屏宽度",
    "f:Screen 4 height": "4 号屏高度",
    "f:Screen 5 width": "5 号屏宽度",
    "f:Screen 5 height": "5 号屏高度",
    "f:Screen 6 width": "6 号屏宽度",
    "f:Screen 6 height": "6 号屏高度",
    "f:Screen 7 width": "7 号屏宽度",
    "f:Screen 7 height": "7 号屏高度",
    "f:Screen 2 offset": "2 号屏偏移（像素）",
    "f:Screen 3 offset": "3 号屏偏移（像素）",
    "f:Screen 4 offset": "4 号屏偏移（像素）",
    "f:Screen 5 offset": "5 号屏偏移（像素）",
    "f:Screen 6 offset": "6 号屏偏移（像素）",
    "f:Screen 7 offset": "7 号屏偏移（像素）",
    "f:Key overrides": "按键重映射",
    "f:Passthrough keys": "透传按键",
    "o:Always": "总是",
    "o:When idle": "空闲时",
    "o:After a switch": "切换之后",
    "o:5 seconds": "5 秒",
    "o:10 seconds": "10 秒",
    "o:30 seconds": "30 秒",
    "o:5 minutes": "5 分钟",
    "refuse:tailSingular": " 个字段需要修正；未发送任何数据。",
    "refuse:tailPlural": " 个字段需要修正；未发送任何数据。",
    "page:speedXLabel": "速度 X",
    "page:speedYLabel": "速度 Y",
    "page:noteWindows": "把这里设成 Windows 显示的鼠标指针速度（设置 → 蓝牙和其他设备 → 鼠标）。在「其他鼠标设置 → 指针选项」里关掉「提高指针精确度」。Windows 两个方向用同一个速度；「启用加速」只影响主屏。",
    "page:crossingsEdge": " 跨屏会落在屏幕边缘。",
    "page:customPrefix": "自定义：",
    "page:moveSlider": " 拖动滑块与 Windows 对齐。",
    "layout:gap": "未移动：两台电脑之间会留出空隙。请让它们边缘相接。",
    "layout:corner": "未移动：两台电脑只会有一个角接触。请让一条边贴着另一条边。",
    "layout:notMovedFlip": "未移动：把 Main 拖到第 {n} 号屏上可以翻转排列，或者拖标签条移动整台电脑。",
    "layout:openAdvanced": "打开「高级」",
    "script:noBoardChosen": "未选择板子。",
    "script:readingTrace": "正在读取追踪…",
    "script:traceEmpty": "追踪为空。"

  };

  const ATTR_MAP = [
    ["data-i18n", "textContent"],
    ["data-i18n-title", "title"],
    ["data-i18n-arm", "data-arm"],
    ["data-i18n-aria", "aria-label"],
    ["data-i18n-ph", "placeholder"]
  ];

  /* localStorage is missing where the page is rendered without a window
     (the host tests) and refused on some file:// origins. The page is fully
     usable without a remembered language, so a failure falls back to Chinese
     instead of stopping the script here. */
  function stored() {
    try { return localStorage.getItem("dhp-lang"); } catch (e) { return null; }
  }
  function store(value) {
    try { localStorage.setItem("dhp-lang", value); } catch (e) { /* nothing to keep */ }
  }

  /* Chinese by default on the board's page. A host without a window — the
     test suite — has no DOM to translate and no language to remember, so it
     keeps the English the markup is written in. */
  const hasDom = typeof document !== "undefined" && !!document.addEventListener;
  let lang = stored() || (hasDom ? "zh" : "en");
  const originals = new WeakMap();

  function t(slug, fallback) {
    if (lang === "zh") {
      const hit = ZH[slug];
      if (hit !== undefined) return hit;
    }
    return fallback !== undefined ? fallback : slug;
  }

  function remember(el, prop) {
    let rec = originals.get(el);
    if (!rec) { rec = {}; originals.set(el, rec); }
    if (!(prop in rec)) {
      rec[prop] = prop === "textContent" ? el.textContent : el.getAttribute(prop);
    }
    return rec[prop];
  }

  function apply(root) {
    const scope = root || document;
    for (const [attr, prop] of ATTR_MAP) {
      for (const el of scope.querySelectorAll("[" + attr + "]")) {
        const english = remember(el, prop);
        const text = t(el.getAttribute(attr), english);
        // 只改开头的文本节点，不吞掉元素子节点：Save 按钮里挂着未保存计数
        // <span id="unsaved">，textContent 会把整个子树抹平。
        if (prop === "textContent") {
          const lead = el.firstChild;
          if (lead && lead.nodeType === 3) lead.data = text;
          else el.insertBefore(document.createTextNode(text), lead);
        }
        else if (text === null || text === undefined) el.removeAttribute(prop);
        else el.setAttribute(prop, text);
      }
    }
    // 下拉选项：值是英文，翻译只改显示文本
    for (const opt of scope.querySelectorAll("option[data-i18n-opt]")) {
      const english = remember(opt, "textContent");
      opt.textContent = t(opt.getAttribute("data-i18n-opt"), english);
    }
    for (const btn of scope.querySelectorAll("[data-lang-btn]")) {
      btn.classList.toggle("active", btn.getAttribute("data-lang-btn") === lang);
    }
    if (document.documentElement)
      document.documentElement.setAttribute("lang", lang === "zh" ? "zh-CN" : "en");
  }

  function setLang(next) {
    lang = next === "en" ? "en" : "zh";
    store(lang);
    apply();
  }

  function toggle() { setLang(lang === "zh" ? "en" : "zh"); }

  /* The host tests run this script in a context whose stub document has no
     addEventListener: translating is a browser nicety there, skip it. */
  if (document.addEventListener)
    document.addEventListener("DOMContentLoaded", function () { apply(); });

  return { t: t, apply: apply, setLang: setLang, toggle: toggle,
           get lang() { return lang; } };
})();
