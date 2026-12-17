// The same page, served by the helper over 127.0.0.1 instead of carried on the
// board's config drive. Nothing above this line changes: the page still builds
// a 12-byte management report and still reads the board's answer as one, and
// this file is the only thing that knows the report went out as an HTTP request
// the helper carries as a CFG_* frame on the helper session (docs/protocol.md
// 0x12-0x17).
//
// So a field read is one round trip per field: the board answers a Read All
// with one report per field, and so does this. What cannot be expressed as a
// field is not here at all — the service buttons that reboot, wipe or open the
// bootloader stay on the drive's page, where the board itself answers them.

const helperUnsupported = [
  'blinkHandler', 'blinkBothHandler', 'enterBootloaderHandler', 'wipeConfigHandler',
  'readCursorTraceHandler',
];

function helperHideUnsupported() {
  for (const name of helperUnsupported)
    document.querySelectorAll(`[data-handler="${name}"], [onclick="${name}()"]`)
      .forEach(el => { el.disabled = true; el.hidden = true; });
}

async function helperPost(path, body) {
  const response = await fetch(path, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(body || {}),
  });
  if (!response.ok)
    throw new Error((await response.text()) || `HTTP ${response.status}`);
  return await response.json();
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
  const payload = Array.from(report.slice(4, 11));

  if (type === packetType.getValMsg) {
    const answer = await helperPost('/api/field', {id: key});
    if (answer.ok)
      await helperDeliverValue(key, answer.value);
    return;
  }
  if (type === packetType.setValMsg) {
    await helperPost('/api/field', {id: key, value: payload});
    return;
  }
  if (type === packetType.saveConfigMsg) {
    await helperPost('/api/save', {});
    return;
  }
  console.warn('the helper does not carry this report', type);
}

/* One report per field the page shows, the way the drive's page gets one per
   field from the board. */
async function readHandler() {
  if (!device || !device.opened)
    await connectHandler();
  const keys = new Set();
  document.querySelectorAll('[data-key]')
    .forEach(element => keys.add(Number(element.getAttribute('data-key'))));
  for (const key of keys)
    await sendReport(packetType.getValMsg, [key]);
}

async function connectHandler() {
  if (device && device.opened)
    return;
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

window.addEventListener('load', () => {
  helperHideUnsupported();
  connectHandler().catch(error => console.error('helper transport', error));
});
