// Coordinates are monitor widths; half-widths are the layout grid.
// Directions are the board's: 1 Left, 2 Right, 4 Top, 5 Bottom.
const vectors = {1:[-1,0], 2:[1,0], 4:[0,-1], 5:[0,1]};
const opposite = {1:2, 2:1, 4:5, 5:4};
const at = (m, axis) => axis ? m.y : m.x;
// The axis a seam's normal runs along: x for the seams on a screen's left and
// right, y for those above and below it. The band it is measured on runs along
// the other one.
const normalAxis = direction => direction === 1 || direction === 2 ? 0 : 1;

// Where the seam segments live in the fields, and where their directions do.
const seamA = {{ seam_field_bases[0] }}, seamB = {{ seam_field_bases[1] }};
const seamDirA = {{ seam_dir_field_bases[0] }}, seamDirB = {{ seam_dir_field_bases[1] }};
// The board's two seams (v1.4), one block an output: which screen of this chain
// each seam is on and which screen of the other computer it lands on (base,
// base+1), then the second seam's direction, screen and landing screen
// (base+2, base+3, base+4). Zero in the screen fields keeps the rule one seam
// always had, which is what every configuration written before holds.
const seamEdgeA = {{ seam_edge_field_bases[0] }}, seamEdgeB = {{ seam_edge_field_bases[1] }};
const SEAM_SLOTS = 4;

function seamEdges(fields, base) {
  return {screen:Number(fields[base]) || 0, target:Number(fields[base+1]) || 0,
    second:Number(fields[base+2]) || 0, screen2:Number(fields[base+3]) || 0,
    target2:Number(fields[base+4]) || 0};
}

function seamSegments(fields) {
  const side = (base, directions, n) => ({
    screen:Number(fields[base+3*n]) || 0, start:Number(fields[base+3*n+1]) || 0,
    end:Number(fields[base+3*n+2]) || 0, direction:Number(fields[directions+n]) || 0,
  });
  return Array.from({length:SEAM_SLOTS}, (_, n) => ({a:side(seamA, seamDirA, n), b:side(seamB, seamDirB, n)}));
}

function chainMonitors(chain, count) {
  const [dx, dy] = vectors[chain] || [1, 0];
  return Array.from({length:count}, (_, n) => ({number:n+1, x:n*dx, y:n*dy}));
}

function span(monitors, axis) {
  return [Math.min(...monitors.map(m => at(m, axis))), Math.max(...monitors.map(m => at(m, axis)))+1];
}

// Every pair of screens that shares a piece of an edge is one seam segment, in
// the direction the cursor crosses to get from A to B, in the order the field
// slots run. The board runs two directions an output; a third has nowhere to go.
function seamPairs(a, b) {
  const pairs = [];
  for (const p of a) for (const q of b) {
    const direction = p.x+1 === q.x ? 2 : q.x+1 === p.x ? 1 : p.y+1 === q.y ? 5 : q.y+1 === p.y ? 4 : 0;
    if (!direction) continue;
    const band = 1-normalAxis(direction);
    const lo = Math.max(at(p, band), at(q, band)), hi = Math.min(at(p, band)+1, at(q, band)+1);
    if (hi <= lo) continue;
    pairs.push({direction, p, q, band, lo, hi});
  }
  pairs.sort((u, v) => u.direction-v.direction || u.lo-v.lo || u.p.number-v.p.number || u.q.number-v.q.number);
  return pairs;
}

// Output A's screens are the reference and its chain places them. Output B's
// sit where its seams put them, which is what lets them stand at a corner of A
// instead of in a line beside it; its chain places any screen no seam names.
function layoutFromFields(fields) {
  const chainA = Number(fields[98]) || 2, chainB = Number(fields[99]) || 2;
  const countA = Math.max(1, Math.min(7, Number(fields[11]) || 1));
  const countB = Math.max(1, Math.min(7, Number(fields[41]) || 1));
  const borderA = Number(fields[17]) || 2;
  const borderB = Number(fields[47]) || opposite[borderA] || 1;
  const edges = seamEdges(fields, seamEdgeA);
  const segments = seamSegments(fields);
  const a = chainMonitors(chainA, countA);
  let custom = false;

  const placed = new Map();
  for (const s of segments) {
    if (!s.a.screen || !s.b.screen) continue;
    const owner = a[s.a.screen-1], step = vectors[s.a.direction];
    if (!owner || !step || s.b.screen > countB || s.a.start >= s.a.end || s.b.start >= s.b.end ||
        s.b.direction !== opposite[s.a.direction]) {custom = true; continue;}
    const band = 1-normalAxis(s.a.direction);
    const cell = {x:owner.x+step[0], y:owner.y+step[1]};
    const along = at(owner, band)+(s.a.start-s.b.start)/65535;
    // The band's ends are stored as 0..65535, so a box on the half grid comes
    // back a fraction of a pixel off it. Half a box is the grid the boxes move
    // on; anything else is a value only Advanced can hold.
    const onGrid = Math.round(along*2)/2;
    if (Math.abs(onGrid-along) > 1.5/65535) custom = true;
    if (band) cell.y = onGrid; else cell.x = onGrid;
    const seen = placed.get(s.b.screen);
    if (seen && (Math.abs(seen.x-cell.x) > 1.5/65535 || Math.abs(seen.y-cell.y) > 1.5/65535)) custom = true;
    else placed.set(s.b.screen, cell);
  }

  const b = chainMonitors(chainB, countB);
  const anchor = [...placed.keys()].sort((u, v) => u-v)[0];
  // With no seam drawn yet a computer waits against the side its Border
  // Direction names, so there is always a box to grab.
  const [nx, ny] = vectors[borderA] || [1, 0];
  const waiting = {x:nx > 0 ? span(a, 0)[1] : nx < 0 ? -span(b, 0)[1] : span(a, 0)[0],
    y:ny > 0 ? span(a, 1)[1] : ny < 0 ? -span(b, 1)[1] : span(a, 1)[0]};
  const home = anchor ? placed.get(anchor) : waiting;
  const step = vectors[chainB] || [1, 0];
  b.forEach((m, i) => {
    const own = placed.get(m.number);
    if (own) {m.x = own.x; m.y = own.y; return;}
    if (anchor) {m.x = home.x+(i-(anchor-1))*step[0]; m.y = home.y+(i-(anchor-1))*step[1];}
    else {m.x += home.x; m.y += home.y;}
  });

  const all = a.concat(b);
  const minX = Math.min(...all.map(m => m.x)), minY = Math.min(...all.map(m => m.y));
  all.forEach(m => {m.x -= minX; m.y -= minY;});

  // Two screens in one cell is not a desk at all.
  if (all.some((m, i) => all.slice(i+1).some(n => Math.abs(m.x-n.x) < 1e-9 && Math.abs(m.y-n.y) < 1e-9)))
    custom = true;

  const bands = [];
  const spans = [];
  segments.forEach((s, n) => {
    const owner = a[s.a.screen-1], other = b[s.b.screen-1];
    if (!owner || !other || !s.a.screen || !s.b.screen) return;
    const band = 1-normalAxis(s.a.direction);
    const edge = normalAxis(s.a.direction) ? owner.y+(s.a.direction === 5 ? 1 : 0)
      : owner.x+(s.a.direction === 2 ? 1 : 0);
    const lo = at(owner, band)+s.a.start/65535, hi = at(owner, band)+s.a.end/65535;
    bands.push({number:n+1, direction:s.a.direction,
      start:band ? [edge, lo] : [lo, edge], end:band ? [edge, hi] : [hi, edge]});
  });
  // How much of the edge its two screens share each seam crosses, as a fraction
  // of that band — what the height controls in the panel move. Read off the A
  // side, which is the one a slide leaves from.
  seamPairs(a, b).forEach((pair, n) => {
    const s = segments[n], band = pair.hi-pair.lo;
    if (!s || !s.a.screen || !s.b.screen) return;
    const from = (at(pair.p, pair.band)+s.a.start/65535-pair.lo)/band;
    const to = (at(pair.p, pair.band)+s.a.end/65535-pair.lo)/band;
    const clamp = v => Math.min(1, Math.max(0, v));
    spans.push({number:n+1, from:clamp(from), to:clamp(to),
      start:s.a.start, end:s.a.end});
  });

  const os = fields[16] === undefined ? 0 : Number(fields[16]);
  const names = {1:'Linux', 2:'MacOS', 3:'Windows', 4:'Android', 255:'Other'};
  const empty = segments.every(s => !s.a.screen && !s.b.screen);

  // Both sides of a seam are a map from one side's segment onto the other's, so
  // different segments stretch every height the seam carries: a slide at the top
  // of one computer's edge lands further down the other's instead of level with
  // it. Layouts drawn here set both sides together (a row of three facing two
  // offset screens has halves that pair up), so this is said only about values
  // set by hand — where the stretch is usually not what was meant.
  const stretched = segments.some(s => s.a.screen && s.b.screen &&
    (s.a.start !== s.b.start || s.a.end !== s.b.end));

  // What this picture says has to be what the fields say: drag the boxes and the
  // same fields come back. Anything else — half a band, a seam no screen sits
  // on, a screen named that does not face — is a value only Advanced can hold.
  if (!empty) {
    const back = fieldsFromLayout({outputs:[
      {letter:'A', chain:chainA, monitors:a}, {letter:'B', chain:chainB, monitors:b}]});
    const same = (key, given) => !back.fields || Math.round(Number(fields[key]) || 0) ===
      Math.round(back.fields[key] || 0);
    const here = [11, 41, 17, 47, 98, 99,
      ...[0, 1, 2, 3, 4].flatMap(n => [seamEdgeA+n, seamEdgeB+n])];
    segments.forEach((s, n) => {
      // A slot with no screen on it is unused, whatever else it still holds.
      if (!s.a.screen && !s.b.screen) return;
      here.push(seamA+3*n, seamA+3*n+1, seamA+3*n+2, seamB+3*n, seamB+3*n+1, seamB+3*n+2,
        seamDirA+n, seamDirB+n);
    });
    if (!back.fields || here.some(key => !same(key))) custom = true;
  }
  return {outputs:[
    {letter:'A', os:names[os] || 'Other', chain:chainA, border:borderA, monitors:a},
    {letter:'B', os:names[Number(fields[46])] || 'Other', chain:chainB, border:borderB, monitors:b}],
  bands, spans, stretched, note:empty ? I18N.t('layout:segmentsNotSet', 'Segments are not set. Move a monitor to set them.') :
    custom ? (stretched
      ? I18N.t('layout:segmentsDiffer', 'The two sides of a seam have different segments: a crossing maps one onto the other, so the heights stretch. Set both sides to the same start and end to keep them level.')
      : I18N.t('layout:customInAdvanced', 'Custom values are set in Advanced. Moving a monitor here replaces them.'))
    : ''};
}

// Derives every field the layout owns from where the boxes sit: counts, chain
// and border directions, which screen each seam is on and lands on, and the
// segments in seam order. Returns {fields}, or {refused} with the one-line
// reason the board cannot run this layout.
function fieldsFromLayout(layout) {
  const [a, b] = layout.outputs.map(o => o.monitors);
  const all = a.concat(b);
  if (all.some((m, i) => all.slice(i+1).some(n => m.x === n.x && m.y === n.y)))
    return {refused:I18N.t('layout:notMovedOverlap', 'Not moved: the computers would overlap. Put them edge to edge.')};

  // Every pair of screens that share a piece of an edge is one seam segment,
  // in the direction the cursor crosses to get from A to B. The board runs two
  // directions an output; a third has nowhere to go.
  const pairs = seamPairs(a, b);
  if (!pairs.length) {
    const box = ms => [0, 1].map(axis => span(ms, axis));
    const [boxA, boxB] = [box(a), box(b)];
    const overlap = [0, 1].map(axis => Math.min(boxA[axis][1], boxB[axis][1])-Math.max(boxA[axis][0], boxB[axis][0]));
    if (overlap.some(v => v < 0))
      return {refused:I18N.t('layout:gap', 'Not moved: that leaves a gap between the computers. Put them edge to edge.')};
    if (overlap.every(v => v > 0))
      return {refused:I18N.t('layout:notMovedOverlap', 'Not moved: the computers would overlap. Put them edge to edge.')};
    if (overlap.every(v => v === 0))
      return {refused:I18N.t('layout:corner', 'Not moved: the computers would touch only at a corner. Put an edge against an edge.')};
    return {refused:I18N.t('layout:gap', 'Not moved: that leaves a gap between the computers. Put them edge to edge.')};
  }
  const directions = [...new Set(pairs.map(p => p.direction))].sort((u, v) => u-v);
  if (directions.length > 2)
    return {refused:I18N.t('layout:notMovedSides', `Not moved: the computers would meet on ${directions.length} sides; the board holds 2.`)};
  if (pairs.length > SEAM_SLOTS)
    return {refused:`Not moved: that layout needs ${pairs.length} segments; the board holds ${SEAM_SLOTS}.`};
  pairs.sort((u, v) => u.direction-v.direction || u.lo-v.lo || u.p.number-v.p.number || u.q.number-v.q.number);

  const fields = {};
  for (const [i, o] of layout.outputs.entries()) {
    const ms = o.monitors.slice().sort((u, v) => u.number-v.number), base = i ? 40 : 10;
    let chain = o.chain;
    if (ms.length > 1) {
      const dx = ms[1].x-ms[0].x, dy = ms[1].y-ms[0].y;
      // A monitor beside Main names the axis. One at a corner names both, but
      // the OS lays a chain in one order, and the board walks it to reach that
      // screen: the direction that does not face the other computer is the one
      // whose chain the helper can follow. Keep the board's answer when it is
      // already one of those; otherwise take the free one, horizontally first.
      if (dx && !dy) chain = dx < 0 ? 1 : 2;
      else if (dy && !dx) chain = dy < 0 ? 4 : 5;
      else if (dx && dy) {
        const candidates = [dx < 0 ? 1 : 2, dy < 0 ? 4 : 5];
        const facing = directions.map(d => i ? opposite[d] : d);
        const free = candidates.filter(d => !facing.includes(d));
        const choices = free.length ? free : candidates;
        if (!choices.includes(chain))
          chain = free.length ? free[0] : (Math.abs(dx) >= Math.abs(dy) ? candidates[0] : candidates[1]);
      }
    }
    fields[base+1] = ms.length; fields[98+i] = chain;
  }

  // Each seam names the screen it is on and the screen it lands on. Two screens
  // meeting the other computer along the same edge are one seam the chain
  // walks, so the screen stays unset there — the board reads it from the chain.
  const sides = directions.map(direction => {
    const group = pairs.filter(p => p.direction === direction);
    const screens = [...new Set(group.map(p => p.p))], targets = [...new Set(group.map(p => p.q))];
    if (screens.length > 1 && normalAxis(fields[98]) === normalAxis(direction))
      return {refused:I18N.t('layout:notMovedStack',
        'Not moved: the monitors facing the other computer have to share that edge, one behind another.')};
    return {direction, screen:screens[0].number, target:targets[0].number,
      oneScreen:screens.length === 1, oneTarget:targets.length === 1};
  });
  const refused = sides.find(s => s.refused);
  if (refused) return {refused:refused.refused};

  const [first, second] = sides;
  fields[17] = first.direction; fields[47] = opposite[first.direction];
  fields[seamEdgeA] = first.oneScreen ? first.screen : 0;
  fields[seamEdgeA+1] = first.oneTarget ? first.target : 0;
  fields[seamEdgeB] = first.oneTarget ? first.target : 0;
  fields[seamEdgeB+1] = first.oneScreen ? first.screen : 0;
  fields[seamEdgeA+2] = second ? second.direction : 0;
  fields[seamEdgeB+2] = second ? opposite[second.direction] : 0;
  fields[seamEdgeA+3] = second && second.oneScreen ? second.screen : 0;
  fields[seamEdgeA+4] = second && second.oneTarget ? second.target : 0;
  fields[seamEdgeB+3] = second && second.oneTarget ? second.target : 0;
  fields[seamEdgeB+4] = second && second.oneScreen ? second.screen : 0;

  for (let n = 0; n < SEAM_SLOTS; n++) {
    const pair = pairs[n];
    for (const [side, base, directions] of [[pair && pair.p, seamA, seamDirA],
      [pair && pair.q, seamB, seamDirB]]) {
      const mine = base === seamA ? pair && pair.direction : pair && opposite[pair.direction];
      fields[base+3*n] = pair ? side.number : 0;
      fields[base+3*n+1] = pair ? Math.round((pair.lo-at(side, pair.band))*65535) : 0;
      fields[base+3*n+2] = pair ? Math.round((pair.hi-at(side, pair.band))*65535) : 0;
      fields[directions+n] = pair ? mine : 0;
    }
  }
  return {fields};
}

// Applies one gesture to one output and returns {layout, fields}, or
// {layout, refused} with the layout unchanged. Gestures:
//   {dx, dy}           move the computer as a block by dx, dy boxes;
//   {monitor, dx, dy}  move that box on its own. Main dropped on the last box
//                      flips the numbering (the boxes stay put, renumbered from
//                      Main); the only box of a one-monitor computer moves the
//                      block;
//   {add: 1 | -1}      append a box past the end of the chain, or remove the last.
function moveMonitor(layout, gesture) {
  const o = layout.outputs.find(o => o.letter === gesture.output);
  const ms = o.monitors.slice().sort((u, v) => u.number-v.number);
  const main = ms[0], last = ms[ms.length-1];
  const chain = vectors[o.chain] || [1, 0];
  // The direction the boxes run in: Main to monitor 2 when there is one, along
  // the longer axis so a box at a corner still names an axis.
  const step = ms.length > 1 ? (Math.abs(ms[1].x-main.x) >= Math.abs(ms[1].y-main.y)
    ? [Math.sign(ms[1].x-main.x), 0] : [0, Math.sign(ms[1].y-main.y)]) : chain;
  let monitors;
  if (gesture.add > 0) {
    if (ms.length >= 7) return {layout, refused:I18N.t('layout:notAddedMax', 'Not added: a computer holds at most 7 monitors.')};
    monitors = ms.concat([{number:ms.length+1, x:last.x+step[0], y:last.y+step[1]}]);
  } else if (gesture.add < 0) {
    if (ms.length < 2) return {layout, refused:I18N.t('layout:notRemovedMain', 'Not removed: a computer keeps its main monitor.')};
    monitors = ms.slice(0, -1);
  } else if (!gesture.monitor || (ms.length < 2 && gesture.monitor === 1)) {
    monitors = ms.map(m => ({...m, x:m.x+gesture.dx, y:m.y+gesture.dy}));
  } else if (gesture.monitor === 1) {
    if (last.x !== main.x+gesture.dx || last.y !== main.y+gesture.dy)
      return {layout, refused:I18N.t('layout:notMovedFlip', `Not moved: drop Main on monitor ${last.number} to flip it, or drag the label to move the whole computer.`).replace('{n}', last.number)};
    monitors = ms.map(m => ({...m, number:ms.length+1-m.number})).sort((u, v) => u.number-v.number);
  } else {
    monitors = ms.map(m => m.number === gesture.monitor ? {...m, x:m.x+gesture.dx, y:m.y+gesture.dy} : m);
  }
  const outputs = layout.outputs.map(p => p === o ? {...o, monitors} : p);
  const result = fieldsFromLayout({outputs});
  if (result.refused) return {layout, refused:result.refused};
  const moved = layoutFromFields(result.fields);
  // Output A's screens are the ones the board places from the chain, so a box
  // of it dragged off the line cannot be written down; a box of B has to touch
  // the other computer, or line up with one that does. Anything that comes
  // back somewhere else was not a move the board can hold.
  const here = monitors.find(m => m.number === 1);
  const line = list => list.every(m => m.y === here.y) || list.every(m => m.x === here.x);
  if (gesture.output === 'A' && !line(monitors))
    return {layout, refused:I18N.t('layout:notMovedLine',
      'Not moved: Output A\'s monitors stay in a line. Move Output A as a block.')};
  if (gesture.monitor !== 1 || ms.length < 2) {
    const place = list => {
      const every = list.outputs.flatMap(out => out.monitors);
      const x = Math.min(...every.map(m => m.x)), y = Math.min(...every.map(m => m.y));
      return list.outputs.map(out => out.monitors.slice().sort((u, v) => u.number-v.number)
        .map(m => [Math.round((m.x-x)*2)/2, Math.round((m.y-y)*2)/2]));
    };
    const [wanted, got] = [place({outputs}), place(moved)];
    if (JSON.stringify(wanted) !== JSON.stringify(got))
      return {layout, refused:I18N.t('layout:notMovedShape',
        'Not moved: that box has to touch the other computer, or line up with one that does.')};
  }
  moved.outputs.forEach((o, i) => {o.os = layout.outputs[i].os;});
  return {layout:moved, fields:result.fields};
}

function renderLayout(layout) {
  if (!layout) return '<p>Connect to see your monitor layout.</p>';
  const monitors = layout.outputs.flatMap(o => o.monitors);
  const width = Math.max(...monitors.map(m => m.x))+1;
  const height = Math.max(...monitors.map(m => m.y))+1;
  const spareRow = height < 2 ? 1 : 0;
  // Room above the boxes for the one title bar (drawn by paintLayoutTitle: it
  // names the selected monitor and is the handle that moves its computer).
  const head = 30;
  const canvasHeight = (height+2*spareRow)*100+20+head;
  // Each cell is 100 units: the monitor box, and a focusable handle of its own.
  const groups = layout.outputs.map(o => {
    return `<g class="layout-${o.letter}" data-output="${o.letter}" aria-label="${I18N.t('desk:output' + o.letter, 'Output ' + o.letter)}: ${I18N.t('o:' + o.os, o.os)}">${o.monitors.map(m =>
      `<g class="layout-box" data-output="${o.letter}" data-monitor="${m.number}" tabindex="0" aria-label="Output ${o.letter} ${m.number === 1 ? 'main monitor' : 'monitor '+m.number}"><rect class="layout-monitor${m.number === 1 ? ' layout-main' : ''}" x="${m.x*100+12}" y="${m.y*100+14}" width="76" height="72" rx="5"/><text x="${m.x*100+50}" y="${m.y*100+55}">${m.number === 1 ? I18N.t('layout:main', 'Main') : m.number}</text></g>`).join('')}</g>`;
  }).join('');
  const bands = layout.bands.map(s => `<g data-segment="${s.number}"><line class="layout-band" x1="${s.start[0]*100}" y1="${s.start[1]*100}" x2="${s.end[0]*100}" y2="${s.end[1]*100}"/><text class="layout-band-number" x="${(s.start[0]+s.end[0])*50}" y="${(s.start[1]+s.end[1])*50+5}">${s.number}</text></g>`).join('');
  const counts = layout.outputs.map(o => `<span>Output ${o.letter}: <button type="button" aria-label="Remove a monitor from Output ${o.letter}" onclick="applyGesture({output:'${o.letter}',add:-1})">−</button> ${o.monitors.length} <button type="button" aria-label="Add a monitor to Output ${o.letter}" onclick="applyGesture({output:'${o.letter}',add:1})">+</button></span>`).join('');
  // How much of each seam's height crosses, one row a seam: whole edge, upper
  // half, lower half, or the two ends of the band dragged. Every control writes
  // both sides of the seam together, so the two segments can never end up
  // describing different heights.
  const spanRows = (layout.spans || []).map(s => `<p class="layout-span" data-span="${s.number}"><span>${I18N.t('layout:seamHeight', 'Seam height')} ${s.number}</span> <button type="button" onclick="setSeamSpan(${s.number},0,1)">${I18N.t('layout:seamAll', 'Whole edge')}</button> <button type="button" onclick="setSeamSpan(${s.number},0,0.5)">${I18N.t('layout:seamUpper', 'Upper half')}</button> <button type="button" onclick="setSeamSpan(${s.number},0.5,1)">${I18N.t('layout:seamLower', 'Lower half')}</button> <input type="range" min="0" max="100" step="1" value="${Math.round(s.from*100)}" aria-label="${I18N.t('layout:seamFrom', 'From')}" onchange="setSeamSpan(${s.number},this.value/100,${(s.to).toFixed(3)})"> <input type="range" min="0" max="100" step="1" value="${Math.round(s.to*100)}" aria-label="${I18N.t('layout:seamTo', 'To')}" onchange="setSeamSpan(${s.number},${(s.from).toFixed(3)},this.value/100)"> <b>${s.start}–${s.end}</b></p>`).join('');
  // Which colour is which computer, on the left where the picture cannot
  // overlap it: the boxes of an output are painted in its colour.
  const legend = `<ul class="layout-legend">${layout.outputs.map(o =>
    `<li><i class="layout-swatch layout-swatch-${o.letter.toLowerCase()}"></i>${I18N.t('desk:output' + o.letter, 'Output ' + o.letter)} · ${I18N.t('o:' + o.os, o.os)}</li>`).join('')}</ul>`;
  return `<div class="layout-view">${legend}<svg role="group" aria-label="${I18N.t('layout:monitorLayout', 'Monitor layout')}" viewBox="-10 ${-head-10-spareRow*100} ${width*100+20} ${canvasHeight}" style="max-height:${canvasHeight}px">${groups}${bands}</svg></div><p class="layout-counts">${counts}</p>${spanRows}${layout.note ? `<p>${layout.note} <a href="#advanced" onclick="document.getElementById('advanced').open = true">${I18N.t('layout:openAdvanced', 'Open Advanced')}</a>${layout.stretched ? ` <button type="button" onclick="alignSeamSides()">${I18N.t('layout:alignSides', 'Make both sides match')}</button>` : ''}</p>` : ''}`;
}

// Writes one field the way a gesture does: into the Advanced input the page
// saves from.
function writeField(key, value) {
  const input = document.querySelector(`.api[data-key="${key}"]`);
  if (input) input.value = value;
}

// Sets the part of seam `n` that crosses, `from`..`to` of the band its two
// screens share (0..1). Both sides of the seam are written together: the two
// segments then describe the same heights, so a crossing carries the height
// over one for one instead of stretching it.
function setSeamSpan(n, from, to) {
  const fields = readFields();
  const layout = layoutFromFields(fields);
  const pair = seamPairs(layout.outputs[0].monitors, layout.outputs[1].monitors)[n-1];
  if (!pair) return;
  writeSegment(n-1, pair, from, to);
  redrawLayout();
}

// A segment is four fields: the screen of this computer it sits on, the two
// ends of the band, and the direction it answers to (A to B, and the opposite
// way on B). Writing the ends alone leaves a slot the board cannot use — its
// screen or its direction is still zero — and the crossing then falls back to
// the old whole-edge mapping. So the band controls write all four, exactly as
// dragging a monitor does.
function writeSegment(n, pair, from, to) {
  const [lo, hi] = [Math.min(from, to), Math.max(from, to)];
  const band = pair.hi-pair.lo;
  for (const [side, base, directions] of [[pair.p, seamA, seamDirA],
    [pair.q, seamB, seamDirB]]) {
    const mine = base === seamA ? pair.direction : opposite[pair.direction];
    writeField(base+3*n, side.number);
    writeField(base+3*n+1, Math.round((pair.lo+band*lo-at(side, pair.band))*65535));
    writeField(base+3*n+2, Math.round((pair.lo+band*hi-at(side, pair.band))*65535));
    writeField(directions+n, mine);
  }
}

// Both sides of a seam saying different things stretches every height it
// carries: this takes the heights the A side already crosses and writes them to
// the B side too.
function alignSeamSides() {
  const fields = readFields();
  const layout = layoutFromFields(fields);
  const pairs = seamPairs(layout.outputs[0].monitors, layout.outputs[1].monitors);
  pairs.forEach((pair, n) => {
    const band = pair.hi-pair.lo;
    const from = (at(pair.p, pair.band)+(Number(fields[seamA+3*n+1]) || 0)/65535-pair.lo)/band;
    const to = (at(pair.p, pair.band)+(Number(fields[seamA+3*n+2]) || 0)/65535-pair.lo)/band;
    writeSegment(n, pair, from, to);
  });
  redrawLayout();
}

// Which monitor is selected. The one title bar names it — "Output B · Window 2"
// — and that bar is the handle that moves its whole computer, so the bar is
// only there while a monitor is chosen.
let layoutSelected = null;

function layoutTitleText(letter, monitor) {
  const name = monitor === 1 ? I18N.t('layout:main', 'Main') : I18N.t('layout:window', 'Window ') + monitor;
  return I18N.t('desk:output' + letter, 'Output ' + letter) + ' · ' + name;
}

// Draws (or clears) that bar over the picture. It goes in the selected
// output's group so the pointer glue still reads the computer off its parent,
// and the box that is named wears the ring.
function paintLayoutTitle() {
  const root = document.querySelector('#layout svg');
  if (!root) return;
  root.querySelectorAll('.layout-handle').forEach(el => el.remove());
  root.querySelectorAll('.layout-box').forEach(b => b.classList.toggle('layout-selected',
    !!layoutSelected && b.dataset.output === layoutSelected.output &&
      Number(b.dataset.monitor) === layoutSelected.monitor));
  const group = layoutSelected && root.querySelector('.layout-' + layoutSelected.output);
  if (!group) return;
  const ns = 'http://www.w3.org/2000/svg';
  const left = 12, right = root.viewBox.baseVal.width - 22;
  const bar = document.createElementNS(ns, 'g'), rect = document.createElementNS(ns, 'rect'),
    text = document.createElementNS(ns, 'text');
  bar.setAttribute('class', 'layout-handle');
  rect.setAttribute('x', left); rect.setAttribute('y', -26);
  rect.setAttribute('width', right - left); rect.setAttribute('height', 18);
  rect.setAttribute('rx', 5);
  text.setAttribute('x', (left + right) / 2); text.setAttribute('y', -13);
  text.textContent = layoutTitleText(layoutSelected.output, layoutSelected.monitor);
  bar.append(rect, text);
  group.prepend(bar);
}

function selectLayoutMonitor(output, monitor) {
  if (layoutSelected && layoutSelected.output === output && layoutSelected.monitor === monitor) return;
  layoutSelected = {output, monitor};
  paintLayoutTitle();
}

function readFields() {
  return Object.fromEntries([...document.querySelectorAll('.api[data-key]')].map(e => [e.dataset.key, getValue(e)]));
}

function showLayoutStatus(message = '', ok = false) {
  const status = document.getElementById('layout-status');
  if (status.textContent !== message) status.textContent = message;
  status.classList.toggle('layout-ok', ok);
}

function redrawLayout() {
  document.getElementById('layout').innerHTML = renderLayout(device && device.opened ? layoutFromFields(readFields()) : null);
  paintLayoutTitle();
  showLayoutStatus();
}

// A box that is pressed or focused is the selected monitor — the title bar says
// which one. A press anywhere else on the picture lets go of it, and the bar
// goes with it.
document.getElementById('layout').addEventListener('pointerdown', event => {
  const box = event.target.closest('.layout-box');
  if (box) return selectLayoutMonitor(box.dataset.output, Number(box.dataset.monitor));
  if (!event.target.closest('.layout-handle') && layoutSelected) {
    layoutSelected = null;
    paintLayoutTitle();
  }
});
document.getElementById('layout').addEventListener('focusin', event => {
  const box = event.target.closest('.layout-box');
  if (box) selectLayoutMonitor(box.dataset.output, Number(box.dataset.monitor));
});

// Every gesture ends here. A valid one writes the derived values into the
// Advanced fields, the same as picking them by hand: Save sends them to the
// board, Read throws them away. A refused one shows its reason and touches nothing.
function applyGesture(gesture) {
  const result = moveMonitor(layoutFromFields(readFields()), gesture);
  if (result.refused) {showLayoutStatus(result.refused); return;}
  for (const [key, value] of Object.entries(result.fields))
    document.querySelector(`.api[data-key="${key}"]`).value = value;
  redrawLayout();
}

// Pointer glue: a label bar drags the computer in half-box steps, a box drags
// in whole boxes, so each lands where it is shown. The only box of a
// one-monitor computer is its label.
document.getElementById('layout').addEventListener('pointerdown', event => {
  const target = event.target.closest('.layout-handle, .layout-box');
  if (!target || event.button !== 0 || !event.isPrimary) return;
  event.preventDefault();
  showLayoutStatus();
  const computer = target.parentNode, scale = target.ownerSVGElement.getScreenCTM().a;
  const box = target.dataset.monitor && computer.querySelectorAll('.layout-box').length > 1 ? target : null;
  const moving = box || computer, step = box ? 1 : 0.5;
  const delta = e => [e.clientX-event.clientX, e.clientY-event.clientY].map(v => Math.round(v/scale/100/step)*step);
  const gesture = e => {const [dx, dy] = delta(e); return {output:computer.dataset.output, monitor:Number(target.dataset.monitor), dx, dy};};
  const samePointer = e => e.pointerId === event.pointerId;
  const stop = () => {
    window.removeEventListener('pointermove', follow); window.removeEventListener('pointerup', drop);
    window.removeEventListener('pointercancel', cancel); moving.removeAttribute('transform');
  };
  const follow = e => {
    if (!samePointer(e)) return;
    const current = gesture(e);
    moving.setAttribute('transform', `translate(${[current.dx,current.dy].map(v => v*100).join(' ')})`);
    if (!current.dx && !current.dy) return showLayoutStatus();
    const result = moveMonitor(layoutFromFields(readFields()), current);
    showLayoutStatus(result.refused || I18N.t('layout:releaseToApply', 'Release to apply.'), !result.refused);
  };
  const drop = e => {
    if (!samePointer(e)) return;
    stop();
    const current = gesture(e);
    // A click on a box only focuses it.
    if (target.dataset.monitor && !current.dx && !current.dy) return target.focus();
    applyGesture(current);
  };
  const cancel = e => {if (samePointer(e)) {stop(); showLayoutStatus();}};
  window.addEventListener('pointermove', follow); window.addEventListener('pointerup', drop);
  window.addEventListener('pointercancel', cancel);
});

// Arrow keys on a focused box are a one-step drop; the box keeps focus.
document.getElementById('layout').addEventListener('keydown', event => {
  const box = event.target.closest('.layout-box');
  const step = {ArrowLeft:[-1,0], ArrowRight:[1,0], ArrowUp:[0,-1], ArrowDown:[0,1]}[event.key];
  if (!box || !step) return;
  event.preventDefault();
  const {output, monitor} = box.dataset;
  applyGesture({output, monitor:Number(monitor), dx:step[0], dy:step[1]});
  document.querySelector(`.layout-box[data-output="${output}"][data-monitor="${monitor}"]`).focus();
});
