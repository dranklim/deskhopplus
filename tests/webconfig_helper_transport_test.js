/*
 * The page the helper serves: the same page as the drive carries, with the
 * helper transport in place of WebHID. What is checked here is the transport
 * only — that a read asks for every field the page shows, that the answer is
 * handed back as the report shape the page already reads, that a write and a
 * Save go out as themselves, and that a report the helper cannot carry is not
 * sent at all.
 */
const fs = require('fs');
const vm = require('vm');

const html = fs.readFileSync(process.argv[2], 'utf8');
const scripts = [...html.matchAll(/<script>\s*([\s\S]*?)\s*<\/script>/g)].map(m => m[1]);
if (scripts.length < 2) throw new Error('the helper page has no transport script');

const fields = [{key: 17, value: [5, 0, 0, 0, 0, 0, 0, 0]}, {key: 207, value: [2, 5, 1, 1, 0, 0, 0, 0]},
                {key: 110, value: [3, 4, 5, 6, 7, 8, 1, 0]}];
/* The two families the board's Read All fills and a .api row does not: the
   hotkeys are inputs carrying one field id each (the second chunk of an action
   is the next id up, and is not in the DOM at all), and the keymap is a run of
   chunks whose bases are constants on the page. */
const hotkeyKeys = [110, 112];
let connected = 1;
let silent = false;
const inert = {addEventListener() {}, style: {}, dataset: {}, hidden: false, disabled: false};

const requests = [];
const states = [];
const delivered = [];
const context = {
  console: {log() {}, warn() {}, error() {}},
  Uint8Array,
  ArrayBuffer,
  DataView,
  Set,
  Event: function Event() {},
  navigator: {},
  window: {addEventListener() {}},
  MutationObserver: class {observe() {}},
  /* The page's i18n reads its language out of localStorage and applies itself
     on DOMContentLoaded: neither exists here, so both are stubbed. */
  localStorage: {getItem() { return null; }, setItem() {}},
  document: {
    addEventListener() {},
    getElementById() { return inert; },
    querySelector() { return null; },
    querySelectorAll(selector) {
      if (selector === '[data-key]')
        return fields.filter(f => f.key !== 110)
          .map(f => ({getAttribute: name => (name === 'data-key' ? String(f.key) : null)}));
      if (selector === '[data-hotkey-key]')
        return hotkeyKeys.map(k =>
          ({getAttribute: name => (name === 'data-hotkey-key' ? String(k) : null)}));
      return [];
    },
  },
  /* The helper's API: a query string in, {"status":..,"value":[..]} out. */
  fetch: async (target, options) => {
    const [path, query = ''] = target.split('?');
    if (path === '/api/state') {
      states.push(1);
      return {ok: true, json: async () => ({connected: connected})};
    }
    const params = Object.fromEntries(query.split('&').filter(Boolean)
      .map(pair => pair.split('=')));
    const request = {path, params};
    requests.push(request);
    if (path === '/api/trace')
      return {ok: true, json: async () => ({status: 0,
        value: [Number(params.index), Number(params.half), 1, 2, 3, 4, 5, 6]})};
    if (path === '/api/field' && params.value === undefined) {
      if (silent) return {ok: true, json: async () => ({status: 4, value: []})};
      const field = fields.find(f => f.key === Number(params.id));
      if (!field) return {ok: true, json: async () => ({status: 1, value: []})};
      return {ok: true, json: async () => ({status: 0, value: field.value})};
    }
    return {ok: true, json: async () => ({status: 0, value: []})};
  },
};
vm.createContext(context);
vm.runInContext(scripts.join('\n'), context);
// The page's own field application is swapped for a recorder: what the
// transport delivers is the transport's business, not updateElement's.
vm.runInContext(`
  globalThis.delivered = [];
  /* The layout picture is DOM work the transport has nothing to say about. */
  redrawLayout = () => {};
  handleInputReport = async (event) => {
    globalThis.delivered.push({
      type: event.data.getUint8(2),
      key: event.data.getUint8(3),
      value: Array.from(new Uint8Array(event.data.buffer).slice(4, 12)),
    });
  };
  const setConnectedPage = setConnected;
  globalThis.api = {connectHandler, sendReport, packetType, delivered: globalThis.delivered};
  setConnected = on => { globalThis.api.connectedOn = on ? 1 : 0; setConnectedPage(on); };
`, context);

let failures = 0;
function check(condition, message) {
  if (!condition) { ++failures; console.error(`FAIL: ${message}`); }
}

(async () => {
  await context.api.connectHandler();

  /* Three families of field ids, and every one of them has to be asked for:
     the plain rows, the hotkeys, and the keymap chunks. Named by the page's
     own constants, so the count is not a number this test invents. */
  const keymap = vm.runInContext(
    '({bases: keymapProfiles.map(p => p.base), count: keymapChunkCount})', context);
  const expected = new Set([...fields.map(f => f.key)]);
  /* Each hotkey input is one of two ids; the transport has to ask for both or
     the page never gets a whole binding. */
  for (const key of hotkeyKeys) { expected.add(key); expected.add(key + 1); }
  for (const base of keymap.bases)
    for (let part = 0; part < keymap.count; ++part) expected.add(base + part);
  check(requests.length === expected.size,
    `connect asked for ${requests.length} fields, not ${expected.size}`);
  check(requests.every(r => r.path === '/api/field'), 'a read did not go out as /api/field');
  check([...expected].every(id => requests.some(r => Number(r.params.id) === id)),
    'a field the page shows was not read');
  check(hotkeyKeys.every(key => requests.some(r => Number(r.params.id) === key)) &&
          hotkeyKeys.every(key => requests.some(r => Number(r.params.id) === key + 1)),
    'both chunks of a hotkey are not read: that page comes up empty');
  check(requests.some(r => Number(r.params.id) === keymap.bases[0]),
    'the keymap is not read: that page comes up empty');
  check(context.api.delivered.length === fields.length,
    `the page was handed ${context.api.delivered.length} reports, not ${fields.length}`);
  check(context.api.delivered.some(d => d.key === 110),
    'a hotkey the board answered did not reach the page');
  const report = context.api.delivered.find(d => d.key === 207);
  check(report && report.type === context.api.packetType.getValMsg,
    'a delivered report is not the shape the page reads');
  check(report && report.value.join(',') === '2,5,1,1,0,0,0,0',
    'a delivered report does not carry its value');

  // A write: the field id is the report's key, the value is what follows it.
  requests.length = 0;
  await context.api.sendReport(context.api.packetType.setValMsg, [207, 4, 0, 0, 0, 0, 0, 0]);
  check(requests.length === 1 && requests[0].path === '/api/field', 'a write did not go out');
  check(requests[0].params.id === '207', 'a write did not name its field');
  check(requests[0].params.value.slice(0, 3) === '4,0', 'a write did not carry its value');

  // Save is its own request, and nothing else is sent with it.
  requests.length = 0;
  await context.api.sendReport(context.api.packetType.saveConfigMsg, []);
  check(requests.length === 1 && requests[0].path === '/api/save', 'a save did not go out as /api/save');

  // The service buttons: one frame each, asked for by the page's own handlers
  // so which service each button is comes from the page and not from this test.
  requests.length = 0;
  await vm.runInContext('blinkHandler()', context);
  await vm.runInContext('blinkBothHandler()', context);
  await vm.runInContext('enterBootloaderHandler()', context);
  await vm.runInContext('wipeConfigHandler()', context);
  check(requests.length === 4 && requests.every(r => r.path === '/api/service'),
    `the service buttons went out as ${requests.map(r => r.path).join(',')}, not /api/service`);
  check(requests.map(r => Number(r.params.cmd)).join(',') === '1,2,3,4',
    `the service buttons asked for ${requests.map(r => r.params.cmd).join(',')}`);
  check(!vm.runInContext('helperUnsupported.join(",")', context).includes('blinkHandler'),
    'a service button the board now answers is still hidden');

  // The cursor trace: the page asks for the metadata and then a half per
  // record, and the board's eight bytes come back as a report of the trace's own
  // type — the page's own reader has to see it unchanged.
  requests.length = 0;
  vm.runInContext('cursorTraceParts && cursorTraceParts.clear()', context);
  await vm.runInContext('readCursorTraceHandler()', context);
  check(requests.length === 1 && requests[0].path === '/api/trace',
    'the trace button did not go out as /api/trace');
  check(requests[0].params.index === '255' && requests[0].params.half === '0',
    "the trace button did not ask for the metadata of record 255");
  check(requests.every(r => r.params.index !== undefined && r.params.half !== undefined),
    'a trace question lost its record or its half');
  check(!vm.runInContext('helperUnsupported.join(",")', context).includes('readCursorTraceHandler'),
    'the trace button is still hidden');
  const traced = context.api.delivered.filter(d => d.type === context.api.packetType.cursorTraceMsg);
  check(traced.length >= 1, 'the board\'s trace answer did not reach the page');

  // Exit is config mode's, and this page was never in one; a reboot report on
  // the session still goes nowhere.
  requests.length = 0;
  await context.api.sendReport(context.api.packetType.rebootMsg, []);
  check(requests.length === 0, 'a reboot report was sent over the helper session');

  // With no session the page must not claim to be connected, and must not read
  // fields it cannot be given: it asks the helper's state and stops.
  connected = 0;
  vm.runInContext('device = null;', context);
  requests.length = 0;
  states.length = 0;
  await context.api.connectHandler();
  check(states.length === 1, 'a page with no session did not ask the helper its state');
  check(requests.length === 0, 'a page with no session read fields anyway');
  check(context.api.connectedOn === 0, 'a page with no session claimed to be connected');
  connected = 1;
  await context.api.connectHandler();
  check(context.api.connectedOn === 1, 'a page with a session did not connect');

  // A board that does not answer (firmware without the config frames on the
  // session — the two halves are not the same build) must end the read at the
  // first field and say so, rather than time out once per field and leave the
  // page looking connected and empty.
  silent = true;
  connected = 1;
  vm.runInContext('device = null;', context);
  requests.length = 0;
  await context.api.connectHandler();
  check(requests.length === 1, `a silent board was read ${requests.length} times`);
  check(inert.textContent.includes('同一版'), 'a silent board was not explained');
  check(context.api.connectedOn === 0, 'a silent board left the page looking connected');
  silent = false;

  // The page's own way out: it says goodbye now instead of when the tab closes,
  // and the beat stops asking a socket that is already down.
  silent = false;
  connected = 1;
  vm.runInContext('device = null;', context);
  await context.api.connectHandler();
  requests.length = 0;
  states.length = 0;
  await vm.runInContext('helperExit()', context);
  check(requests.length === 1 && requests[0].path === '/api/close',
    `the exit button did not say goodbye as /api/close (${requests.map(r => r.path).join(',')})`);
  check(context.api.connectedOn === 0, 'after exiting the page still claimed to be connected');
  await vm.runInContext('helperBeat()', context);
  check(states.length === 0, 'the beat asked the state of a socket the page had put down');

  // The helper serves the page only while it is being used, so the page has to
  // keep that socket alive while its tab is here, and say when the tab goes.
  const transport = scripts.join('\n');
  check(/setInterval\(helperBeat, helperBeatMs\)/.test(transport),
    'the page does not keep the helper\'s socket alive while its tab is open');
  check(/sendBeacon\('\/api\/close'\)/.test(transport),
    'the page does not say goodbye when its tab closes');
  check(/helperBeatMs = \d+/.test(transport) &&
      Number(transport.match(/helperBeatMs = (\d+)/)[1]) < 60000,
    'the beat is slower than a minute, so a background tab (browsers clamp its timers to ' +
      'once a minute) would outlast the helper\'s idle window and lose the socket');

  if (failures) {
    console.error(`webconfig_helper_transport_test: ${failures} failure(s)`);
    process.exit(1);
  }
  console.log('webconfig_helper_transport_test: ok');
})();
