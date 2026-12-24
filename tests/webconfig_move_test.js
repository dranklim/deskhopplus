// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds
//
// The write side of the Layout (#212, #29): fieldsFromLayout derives the
// board's fields from where the boxes sit, and moveMonitor moves a computer's
// block or one of its boxes. The last eighteen fields are the seams an output
// has (v1.4): which screen each seam is on, which screen it lands on, and the
// direction each segment answers to.
const fs = require('fs');
const vm = require('vm');
const assert = require('assert/strict');
const html = fs.readFileSync(process.argv[2], 'utf8');
const inert = {addEventListener() {}, style: {}, dataset: {}};
const context = {console, Uint8Array, ArrayBuffer, DataView, Event: function() {},
  navigator: {}, window: {addEventListener() {}}, MutationObserver: class {observe() {}}, document: {
    getElementById() { return inert; }, querySelector() { return null; }, querySelectorAll() { return []; },
  }};
vm.createContext(context);
vm.runInContext(html.match(/<script>\s*([\s\S]*?)\s*<\/script>/)[1], context);

// Every key the layout owns. A result must carry all of them: an unused segment
// is written as zeros.
const owned = [11, 41, 17, 47, 98, 99, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216,
  ...Array.from({length: 24}, (_, n) => 140 + n), 217, 218, 219, 220, 221, 222, 223, 224];
// Spread copies a vm-realm object into this realm, which deepEqual insists on.
function filled(fields) {
  return Object.fromEntries(owned.map(key => [key, fields[key] || 0]));
}
function opposite(direction) { return {1:2, 2:1, 4:5, 5:4}[direction]; }
// One seam, in `direction` from Output A: every segment answers to it on A's
// side and to its mirror on B's, and the seam names the screen it is on and the
// screen it lands on (0 where more than one screen faces the other computer).
function oneSeam(fields, direction, screen, target) {
  const all = {...fields};
  for (let n = 0; n < 4; n++) {
    all[217+n] = all[140+3*n] ? direction : 0;
    all[221+n] = all[152+3*n] ? opposite(direction) : 0;
  }
  return filled({...all, 17:direction, 47:opposite(direction),
    207:screen, 208:target, 212:target, 213:screen});
}
function roundTrip(fields, name) {
  const layout = context.layoutFromFields(fields);
  assert.equal(layout.note, '', name);
  const result = context.fieldsFromLayout(layout);
  assert.deepEqual({...result.fields}, fields, name);
}

// The maintainer's desk: [2][Main] over [Main][2], segments 1 = A2-B1, 2 = A1-B2.
// Both screens of each computer face the other, so the seam names no screen.
const desk = oneSeam(filled({11:2, 41:2, 98:1, 99:2,
  140:2,141:0,142:65535, 143:1,144:0,145:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535}), 5, 0, 0);
roundTrip(desk, 'maintainer desk');
// The user guide's two over two: [Main][2] over [Main][2].
roundTrip(oneSeam(filled({11:2, 41:2, 98:2, 99:2,
  140:1,141:0,142:65535, 143:2,144:0,145:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535}), 5, 0, 0), 'guide two over two');
// Three over two, centred: four half-edge segments.
roundTrip(oneSeam(filled({11:3, 41:2, 98:2, 99:2,
  140:1,141:32768,142:65535, 143:2,144:0,145:32768, 146:2,147:32768,148:65535, 149:3,150:0,151:32768,
  152:1,153:0,154:32768, 155:1,156:32768,157:65535, 158:2,159:0,160:32768, 161:2,162:32768,163:65535}), 5, 0, 0),
  'three over two centred');
// The same two-box desk on every side of the seam.
for (const [direction, chain] of [[1,5],[2,5],[4,2],[5,2]])
  roundTrip(oneSeam(filled({11:2, 41:2, 98:chain, 99:chain,
    140:1,141:0,142:65535, 143:2,144:0,145:65535,
    152:1,153:0,154:65535, 155:2,156:0,157:65535}), direction, 0, 0), `border ${direction}`);
// A row [Main][2] over a column whose Main is the top box.
roundTrip(oneSeam(filled({11:2, 41:2, 98:2, 99:5,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 5, 1, 1), 'row over column');
// One monitor keeps whatever chain direction the field holds.
roundTrip(oneSeam(filled({11:1, 41:2, 98:5, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), 'one monitor');
// A single box has no line to point anywhere, so chain equal to border is not custom.
roundTrip(oneSeam(filled({11:1, 41:2, 98:2, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), 'one monitor, chain equals border');

/*
 * Two seams on one computer (v1.4): A2 | A main | B1, with B2 below A main. A
 * meets B on its right and below it, and each seam names the screen it lands
 * on — so the downward crossing lands on B's screen 2, not on whichever screen
 * B's cursor was last on. B2's corner keeps the chain direction B already has
 * when it is one of the corner's axes and does not face A.
 */
const corner = filled({11:2, 41:2, 98:1, 99:5, 17:2, 47:1,
  207:1, 208:1, 209:5, 210:1, 211:2, 212:1, 213:1, 214:4, 215:2, 216:1,
  140:1, 141:0, 142:65535, 143:1, 144:0, 145:65535,
  152:1, 153:0, 154:65535, 155:2, 156:0, 157:65535,
  217:2, 218:5, 221:1, 222:4});
roundTrip(corner, 'two seams at a corner');
assert.deepEqual(positionsOf(corner), [[[1,0],[0,0]], [[2,0],[1,1]]], 'the corner layout as drawn');
assert.deepEqual(JSON.parse(JSON.stringify(context.layoutFromFields(corner).bands.map(b => [b.direction, b.start, b.end]))),
  [[2, [2,0], [2,1]], [5, [1,1], [2,1]]], 'the two bands lie on two different edges');

/*
 * A diagonal second screen of B must not leave B's Chain Direction pointing at
 * A: the helper walks B's chain from its main screen to place the cursor, so a
 * chain that does not lead to B2 leaves the cursor on B1. A2 | A1 | B2 over B1
 * has A's bands right and below A1; B faces left and top, so B's chain is right.
 */
const diagonalB = filled({11:2, 41:2, 98:1, 99:2, 17:2, 47:1,
  207:1, 208:2, 209:5, 210:1, 211:1, 212:2, 213:1, 214:4, 215:1, 216:1,
  140:1, 141:0, 142:65535, 143:1, 144:0, 145:65535,
  152:2, 153:0, 154:65535, 155:1, 156:0, 157:65535,
  217:2, 218:5, 221:1, 222:4});
roundTrip(diagonalB, 'diagonal B with its chain pointing right');
assert.deepEqual(positionsOf(diagonalB), [[[1,0],[0,0]], [[1,1],[2,0]]],
  'the diagonal B layout as drawn');
for (const stale of [0, 1, 4, 5]) {
  const fields = {...diagonalB, 99:stale};
  assert.match(context.layoutFromFields(fields).note, /^Custom values/,
    `a diagonal B chain of ${stale} is custom`);
  // Drag B2 down beside B1 (a row, so the chain is right), then back to the
  // corner: the second gesture writes the chain the corner requires.
  const down = move(fields, {output:'B', monitor:2, dx:0, dy:1});
  assert.equal(down.refused, undefined, `B2 down from stale chain ${stale}`);
  assert.equal(down.fields[99], 2, `B2 down sets B's chain right from ${stale}`);
  const up = move(down.fields, {output:'B', monitor:2, dx:0, dy:-1});
  assert.equal(up.refused, undefined, `B2 back up from stale chain ${stale}`);
  assert.deepEqual({...up.fields}, diagonalB,
    `B2 back up repairs the stale chain ${stale}`);
  assert.equal(up.layout.note, '', `the repaired diagonal is not custom (${stale})`);
}

// Label moves. A gesture is the output letter and the block's shift in boxes.
function move(fields, gesture) {
  return context.moveMonitor(context.layoutFromFields(fields), gesture);
}
function positions(layout) {
  return JSON.parse(JSON.stringify(layout.outputs.map(o => o.monitors.map(m => [m.x, m.y]))));
}
function positionsOf(fields) {
  return positions(context.layoutFromFields(fields));
}
function refuse(fields, gesture, message) {
  const layout = context.layoutFromFields(fields);
  const before = JSON.stringify(layout);
  const result = context.moveMonitor(layout, gesture);
  assert.equal(result.refused, message);
  assert.equal(result.fields, undefined);
  assert.equal(result.layout, layout);
  assert.equal(JSON.stringify(layout), before);
}
// Slide B half a box right: three segments, two of them half edges.
let result = move(desk, {output:'B', dx:0.5, dy:0});
assert.equal(result.refused, undefined);
assert.equal(result.layout.note, '');
assert.deepEqual(positions(result.layout), [[[1,0],[0,0]], [[0.5,1],[1.5,1]]]);
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:1, 99:2,
  140:2,141:32768,142:65535, 143:1,144:0,145:32768, 146:1,147:32768,148:65535,
  152:1,153:0,154:32768, 155:1,156:32768,157:65535, 158:2,159:0,160:32768}), 5, 0, 0));
// Jump B to each side: the two Mains meet on a side jump and one segment joins them.
result = move(desk, {output:'B', dx:2, dy:-1});
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:1, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), 'B to the right');
assert.deepEqual(positions(result.layout), [[[1,0],[0,0]], [[2,0],[3,0]]]);
result = move(desk, {output:'B', dx:0, dy:-2});
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:1, 99:2,
  140:2,141:0,142:65535, 143:1,144:0,145:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535}), 4, 0, 0), 'B on top');
assert.deepEqual(positions(result.layout), [[[1,1],[0,1]], [[0,0],[1,0]]]);
// The mirrored desk, [Main][2] over [2][Main], can take B on the left.
const mirrored = oneSeam(filled({11:2, 41:2, 98:2, 99:1,
  140:1,141:0,142:65535, 143:2,144:0,145:65535,
  152:2,153:0,154:65535, 155:1,156:0,157:65535}), 5, 0, 0);
result = move(mirrored, {output:'B', dx:-2, dy:-1});
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:2, 99:1,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 1, 1, 1), 'B on the left');
assert.deepEqual(positions(result.layout), [[[2,0],[3,0]], [[1,0],[0,0]]]);
// Back below A from the right is the desk again.
result = move(oneSeam(filled({11:2, 41:2, 98:1, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), {output:'B', dx:-2, dy:1});
assert.deepEqual({...result.fields}, desk, 'B below again');

// Box gestures (#213). Dropping Main onto its own line flips it: the boxes stay
// put, renumbered from Main, and Chain Direction flips with them.
result = move(desk, {output:'A', monitor:1, dx:-1, dy:0});
assert.equal(result.refused, undefined);
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:2, 99:2,
  140:1,141:0,142:65535, 143:2,144:0,145:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535}), 5, 0, 0), 'flip A: [2][Main] becomes [Main][2]');
assert.deepEqual(positions(result.layout), [[[0,0],[1,0]], [[0,1],[1,1]]]);

// A box of Output A stays on Output A's line: the board places A's screens from
// its chain, so a box anywhere else is a layout nothing can be written down for.
refuse(desk, {output:'A', monitor:2, dx:0, dy:-1}, "Not moved: Output A's monitors stay in a line. Move Output A as a block.");
refuse(desk, {output:'A', monitor:2, dx:1, dy:0}, 'Not moved: the computers would overlap. Put them edge to edge.');

// A box of Output B goes anywhere that touches the other computer — that is the
// second seam, so dragging one box makes the corner layout above.
const rightSeam = oneSeam(filled({11:2, 41:2, 98:1, 99:5,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1);
result = move(rightSeam, {output:'B', monitor:2, dx:-1, dy:0});
assert.equal(result.refused, undefined);
assert.deepEqual({...result.fields}, corner, 'dragging B box 2 under A makes the corner');
assert.deepEqual(positions(result.layout), [[[1,0],[0,0]], [[2,0],[1,1]]]);
// And back: the second seam goes away with the box.
result = move(corner, {output:'B', monitor:2, dx:1, dy:0});
assert.deepEqual({...result.fields}, rightSeam, 'and back to one seam');
// A box that touches nothing, and lines up with nothing, has nowhere to be drawn.
refuse(rightSeam, {output:'B', monitor:2, dx:2, dy:0},
  'Not moved: that box has to touch the other computer, or line up with one that does.');

// Three boxes: [3][2][Main] over [Main][2][3]; Main dropped on 3 gives [Main][2][3].
const threeLine = oneSeam(filled({11:3, 41:3, 98:1, 99:2,
  140:3,141:0,142:65535, 143:2,144:0,145:65535, 146:1,147:0,148:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535, 158:3,159:0,160:65535}), 5, 0, 0);
result = move(threeLine, {output:'A', monitor:1, dx:-2, dy:0});
assert.deepEqual({...result.fields}, oneSeam(filled({11:3, 41:3, 98:2, 99:2,
  140:1,141:0,142:65535, 143:2,144:0,145:65535, 146:3,147:0,148:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535, 158:3,159:0,160:65535}), 5, 0, 0),
  'flip A on three boxes');
assert.deepEqual(positions(result.layout), [[[0,0],[1,0],[2,0]], [[0,1],[1,1],[2,1]]]);
// Main must reach the far end; an intermediate box is not a flip.
refuse(threeLine, {output:'A', monitor:1, dx:-1, dy:0},
  'Not moved: drop Main on monitor 3 to flip it, or drag the label to move the whole computer.');

// "+" appends past the end of the chain; "-" removes the last box.
result = move(desk, {output:'A', add:1});
assert.deepEqual({...result.fields}, oneSeam(filled({11:3, 41:2, 98:1, 99:2,
  140:2,141:0,142:65535, 143:1,144:0,145:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535}), 5, 0, 0), 'add to A: box 3 hangs past B');
assert.deepEqual(positions(result.layout), [[[2,0],[1,0],[0,0]], [[1,1],[2,1]]]);
result = context.moveMonitor(result.layout, {output:'A', add:-1});
assert.deepEqual({...result.fields}, desk, 'remove from A');
let seven = desk;
for (let n = 2; n < 7; n++) seven = {...move(seven, {output:'B', add:1}).fields};
assert.equal(seven[41], 7);
assert.deepEqual(positionsOf(seven)[1], [[0,1],[1,1],[2,1],[3,1],[4,1],[5,1],[6,1]]);
// One monitor keeps the chain direction the field holds when it grows.
result = move(oneSeam(filled({11:1, 41:2, 98:5, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), {output:'A', add:1});
assert.equal(result.refused, undefined);
assert.deepEqual({...result.fields}, oneSeam(filled({11:2, 41:2, 98:5, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1), 'add to a one-monitor computer');
// A one-monitor computer's only box moves the computer, the same as its label.
const one = oneSeam(filled({11:1, 41:2, 98:2, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1);
result = move(one, {output:'A', monitor:1, dx:1, dy:1});
assert.deepEqual({...result.fields}, oneSeam(filled({11:1, 41:2, 98:2, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 4, 1, 1), 'one box moves the block under B');
assert.deepEqual(positions(result.layout), [[[0,1]], [[0,0],[1,0]]]);

// Refusals: one line each, the layout handed back untouched, no fields.
refuse(desk, {output:'B', dx:0, dy:1}, 'Not moved: that leaves a gap between the computers. Put them edge to edge.');
refuse(desk, {output:'B', dx:0, dy:-1}, 'Not moved: the computers would overlap. Put them edge to edge.');
refuse(desk, {output:'B', dx:2, dy:0}, 'Not moved: the computers would touch only at a corner. Put an edge against an edge.');
refuse(desk, {output:'A', monitor:1, dx:0, dy:-1},
  'Not moved: drop Main on monitor 2 to flip it, or drag the label to move the whole computer.');
refuse(seven, {output:'B', add:1}, 'Not added: a computer holds at most 7 monitors.');
refuse(one, {output:'A', add:-1}, 'Not removed: a computer keeps its main monitor.');
// Four over three, centred, needs six segments.
const fourOverThree = oneSeam(filled({11:4, 41:3, 98:2, 99:2,
  140:1,141:0,142:65535, 143:2,144:0,145:65535, 146:3,147:0,148:65535,
  152:1,153:0,154:65535, 155:2,156:0,157:65535, 158:3,159:0,160:65535}), 5, 0, 0);
refuse(fourOverThree, {output:'B', dx:0.5, dy:0}, 'Not moved: that layout needs 6 segments; the board holds 4.');

// A layout the board can hold is shown as it is: three screens of B in a row
// beside one of A is one seam, on A's main, landing on B's screen 1.
const rowOfThree = oneSeam(filled({11:1, 41:3, 98:2, 99:2,
  140:1,141:0,142:65535, 152:1,153:0,154:65535}), 2, 1, 1);
assert.deepEqual(positionsOf(rowOfThree), [[[0,0]], [[1,0],[2,0],[3,0]]]);
// The band of a seam that touches two screens is written once per screen pair,
// and both of a corner's seams name the screen each lands on.
assert.equal(context.layoutFromFields(corner).bands.length, 2);
assert.equal(context.layoutFromFields(corner).bands[1].direction, 5);
// No seam drawn yet: the note says so, and a custom value in Advanced does too.
assert.equal(context.layoutFromFields(filled({11:2, 41:2, 17:5, 47:4, 98:1, 99:2}))
  .note, 'Segments are not set. Move a monitor to set them.');
assert.match(context.layoutFromFields(filled({11:2, 41:2, 17:5, 47:4, 98:1, 99:2,
  140:1, 141:0, 142:65535, 152:1, 153:0, 154:65535})).note, /^Custom values/);
// Both sides of a seam are a map from one side's segment onto the other's:
// different ones stretch every height the seam carries (tests/real_desk_test.c
// has the numbers), so the note says so instead of only calling it custom.
assert.match(context.layoutFromFields(filled({11:2, 41:2, 17:5, 47:4, 98:1, 99:2,
  140:1, 141:0, 142:65535, 152:1, 153:0, 154:32000})).note, /different segments/);
assert.equal(context.layoutFromFields(desk).note, '',
  'matching segments on both sides of a seam are not stretched');
console.log('webconfig_move_test: passed');
