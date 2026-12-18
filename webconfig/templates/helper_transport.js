// The same page, served by the helper over 127.0.0.1 instead of carried on the
// board's config drive. Nothing above this line changes: the page still builds
// a 12-byte management report and still reads the board's answer as one, and
// this file is the only thing that knows the report went out as an HTTP request
// the helper carries as a CFG_* frame on the helper session (docs/protocol.md
// 0x12-0x19).
//
// So a field read is one round trip per field: the board answers a Read All
// with one report per field, and so does this. The four service buttons are
// here too, as one frame each with a byte in it (0x18/0x19) — they are vendor
// packets on the drive's page, and the board only takes those in config mode,
// which a helper session is not in. What is still the drive's alone is what has
// no frame: the cursor trace, and Exit, which means leaving a config mode this
// page was never in.

const helperUnsupported = ['rebootHandler'];

/* The report type whose proxy packet was just carried as a service command. */
let helperServiceProxied = 0;

/* The service buttons, by the report the page sends for each. "Both" is the
   page's proxy packet — the same command either way, the board does both. */
function helperServiceOf(type, proxied) {
  if (type === packetType.flashLedMsg)
    return proxied ? 2 : 1;
  if (type === packetType.firmwareUpgradeMsg)
    return 3;
  if (type === packetType.wipeConfigMsg)
    return 4;
  return 0;
}

function helperHideUnsupported() {
  for (const name of helperUnsupported)
    document.querySelectorAll(`[data-handler="${name}"], [onclick="${name}()"]`)
      .forEach(el => { el.disabled = true; el.hidden = true; });
}

/* Answers come back as {"status":N,"value":[...]}, the board's own status: 0
   wrote it, 1 no such field, 2 read-only, 3 length, 4 the helper refused. */
async function helperPost(target) {
  const response = await fetch(target, {method: 'POST'});
  if (!response.ok)
    throw new Error((await response.text()) || `HTTP ${response.status}`);
  return await response.json();
}

/* The board's answer to a trace question: the page reads it as a report of its
   own type, the eight bytes the board sent sitting where the vendor reply puts
   them — index, the count or the half, then six bytes. */
async function helperDeliverTrace(answer) {
  const report = new Uint8Array(12);
  report[0] = 0xaa;
  report[1] = 0x55;
  report[2] = packetType.cursorTraceMsg;
  report.set(answer.slice(0, 8), 3);
  await handleInputReport({data: new DataView(report.buffer)});
}

/* A command the board did not answer (firmware without the service or trace
   frames) used to be nothing at all on the page: the buttons looked dead. It is
   said in the connection line, where the page already says what it cannot do. */
function helperNoAnswer() {
  const words = document.getElementById('connection');
  words.dataset.on = '';
  words.textContent = helperWords(
    '板子没有回答这条指令：固件可能还没有这些帧（要刷带服务帧的固件）。',
    'The board did not answer this command: its firmware may not have these frames yet.');
}

/* The board's answer to a get: the key in byte 3, the value in bytes 4-11. */
async function helperDeliverValue(key, value) {
  const report = new Uint8Array(12);
  report[0] = 0xaa;
  report[1] = 0x55;
  report[2] = packetType.getValMsg;
  report[3] = key;
  report.set(value.slice(0, 8), 4);
  await handleInputReport({data: new DataView(report.buffer)});
}

async function helperSend(report) {
  const type = report[2];
  const key = report[3];
  const value = Array.from(report.slice(4, 11));

  if (type === packetType.getValMsg) {
    const answer = await helperPost(`/api/field?id=${key}`);
    if (answer.status === 0)
      await helperDeliverValue(key, answer.value);
    else if (answer.status === 4)
      /* 4 is the helper's own refusal: no session, a request already in flight,
         or the board did not answer inside its window. */
      throw new Error('the board did not answer');
    return;
  }
  if (type === packetType.setValMsg) {
    const answer = await helperPost(`/api/field?id=${key}&value=${value.join(',')}`);
    if (answer.status !== 0)
      console.warn('the board refused the write to field', key, answer.status);
    return;
  }
  if (type === packetType.saveConfigMsg) {
    const answer = await helperPost('/api/save');
    if (answer.status !== 0)
      console.warn('the board refused the save', answer.status);
    return;
  }
  if (type === packetType.getCursorTraceMsg) {
    const answer = await helperPost(`/api/trace?index=${key}&half=${report[4]}`);
    if (answer.status === 0)
      await helperDeliverTrace(answer.value);
    else if (answer.status === 4)
      helperNoAnswer();
    return;
  }
  const proxied = type === packetType.proxyPacketMsg;
  const service = helperServiceOf(proxied ? key : type, proxied);
  if (service !== 0) {
    /* A button that means both boards sends its proxy report and then the same
       command for this board alone. The service command already means both
       boards, so the second report is the one the first just asked for. */
    if (proxied)
      helperServiceProxied = key;
    else if (type === helperServiceProxied)
      return;
    const answer = await helperPost(`/api/service?cmd=${service}`);
    if (answer.status === 4)
      /* 4 is the helper's own refusal, and a board that dropped a frame it does
         not know — firmware without the service frame — lands here too. */
      helperNoAnswer();
    if (answer.status !== 0)
      console.warn('the board refused the service', service, answer.status);
    return;
  }
  /* Everything else is the drive's page: the helper's session has no frame for
     it, and the buttons that would have sent it are hidden above. */
  console.warn('the helper does not carry this report', type);
}

/* Both languages, because the fallback strings on the drive's page are its
   templates' and this file has none. */
function helperWords(chinese, english) {
  return (typeof I18N !== 'undefined' && I18N.lang === 'zh') ? chinese : english;
}

/* The one thing this transport cannot tell from a value: a board that does not
   answer at all. Firmware before v1.4 has no config frames on the session, and
   an unknown frame is dropped rather than answered — so the page would sit
   through one timeout per field and show nothing, connected. */
function helperSilent() {
  setConnected(false);
  const words = document.getElementById('connection');
  words.dataset.on = '';
  words.textContent = helperWords(
    '板子没有回答：固件与这份 helper 可能不是同一版。',
    'The board did not answer: the firmware and this helper may not be the same build.');
}

/* One report per field the page shows, the way the drive's page gets one per
   field from the board. A board that stays silent ends it at the first field
   rather than at the hundred-and-fortieth. */
/* Every field the page shows. The board answers a Read All with one report
   per field of its map, so the drive's page gets the plain fields, the hotkeys
   and the keymap chunks without naming any of them. Here each one is a
   request, so the three families have to be named — and a family nobody named
   is a page that comes up empty: the hotkeys were. */
function helperFieldIds() {
  const keys = new Set();
  document.querySelectorAll('[data-key]')
    .forEach(element => keys.add(Number(element.getAttribute('data-key'))));
  /* Hotkeys are not .api rows, and only half of one is in the DOM: an input
     carries the first of the two field ids its action has, and the second is
     the next id up (the page reads a binding as two chunks, six bytes and
     three). Asking for the even id alone leaves the mask at 1 and the input
     empty — the board's Read All sent both, which is why the drive's page never
     had to know. */
  document.querySelectorAll('[data-hotkey-key]')
    .forEach(element => {
      const key = Number(element.getAttribute('data-hotkey-key'));
      keys.add(key);
      keys.add(key + 1);
    });
  /* And the keymap is a run of chunks per output, whose bases the page holds
     as constants rather than as elements. */
  if (typeof keymapProfiles !== 'undefined')
    for (const profile of keymapProfiles)
      for (let part = 0; part < keymapChunkCount; ++part)
        keys.add(profile.base + part);
  return keys;
}

async function readHandler() {
  if (!device || !device.opened)
    await connectHandler();
  const keys = helperFieldIds();
  for (const key of keys) {
    try {
      await sendReport(packetType.getValMsg, [key]);
    } catch (error) {
      helperSilent();
      return;
    }
  }
}

/* Whether the helper has its board is the helper's to say: this page cannot
   ask the board itself, and a page that claims to be connected while the
   helper has no session would show every field as unreadable. */
async function helperConnected() {
  const response = await fetch('/api/state');
  if (!response.ok)
    return false;
  return (await response.json()).connected === 1;
}

async function connectHandler() {
  if (device && device.opened)
    return;
  if (!await helperConnected()) {
    setConnected(false);
    return;
  }
  device = {
    opened: true,
    addEventListener() {},
    async sendReport(reportId, report) {
      await helperSend(report);
    },
  };
  setConnected(true);
  helperHideUnsupported();
  await readHandler();
}

/* The helper serves this page only while it is being used: its socket is opened
   when the menu asks for the page and put away once the page goes quiet. So the
   page keeps it alive while the tab is here, and says when the tab is gone. */
const helperBeatMs = 5000;

/* Set once the page has said goodbye: the beat must not ask a socket that is
   gone, and must not write its answer over the words the exit left behind. */
let helperExited = false;

async function helperBeat() {
  if (helperExited) return;
  let on = false;
  try {
    on = await helperConnected();
  } catch (error) {
    on = false;
  }
  if (helperExited) return;
  if (on !== connected()) setConnected(on);
}

/* The goodbye, now rather than when the tab closes: the same request the page
   sends on pagehide, so a finished config page puts the socket down without
   anyone hunting for the tab's close button. */
async function helperExit() {
  helperExited = true;
  try {
    await helperPost('/api/close');
  } catch (error) {
    /* Already gone — the helper's idle window, or a second press. Nothing is
       left to ask either way. */
  }
  setConnected(false);
  const stopped = document.getElementById('helper-stopped');
  if (stopped) stopped.hidden = false;
  const button = document.querySelector('[data-helper-exit]');
  if (button) button.disabled = true;
}

/* The button is in the page's own toolbar, hidden: only this page has a helper
   to stop, and the board's Exit (rebootHandler) is a different thing — it
   leaves the board's config mode. */
function helperShowExitButton() {
  const button = document.querySelector('[data-helper-exit]');
  if (!button) return;
  button.hidden = false;
  button.addEventListener('click', helperExit);
}

window.addEventListener('load', () => {
  helperHideUnsupported();
  helperShowExitButton();
  connectHandler().catch(error => console.error('helper transport', error));
  setInterval(helperBeat, helperBeatMs);
});

window.addEventListener('pagehide', () => {
  navigator.sendBeacon('/api/close');
});
