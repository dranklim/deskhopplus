// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds
//
// The seam height controls: which part of a seam's edge crosses from one
// computer to the other. Every control writes both sides of the seam together,
// so the two segments can never describe two different heights — the stretch
// tests/real_desk_test.c measures. And the button that repairs a hand-set pair
// that already disagrees.
const fs = require('fs');
const vm = require('vm');
const assert = require('assert/strict');
const html = fs.readFileSync(process.argv[2], 'utf8');

// Only the fields the layout owns are ever read or written here: the page reads
// every .api input on the page, and these are the ones a layout row has.
const owned = [11, 41, 17, 47, 98, 99, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216,
  ...Array.from({length: 24}, (_, n) => 140 + n), 217, 218, 219, 220, 221, 222, 223, 224];
const inputs = new Map();
function input(key) {
  if (!inputs.has(key))
    inputs.set(key, {dataset: {key: String(key)}, value: '', type: 'text', tagName: 'INPUT',
      setAttribute() {}, classList: {toggle() {}}});
  return inputs.get(key);
}
const inert = {addEventListener() {}, style: {}, dataset: {}, classList: {toggle() {}},
  textContent: '', innerHTML: ''};
const context = {
  console, Uint8Array, ArrayBuffer, DataView, Event: function() {}, Option: function() {},
  navigator: {}, window: {addEventListener() {}}, MutationObserver: class {observe() {}},
  device: {opened: false},
  document: {
    getElementById: () => inert,
    querySelector(selector) {
      const key = /^\.api\[data-key="(\d+)"\]$/.exec(selector);
      return key ? input(Number(key[1])) : null;
    },
    querySelectorAll: () => [...inputs.values()],
  }};
vm.createContext(context);
vm.runInContext(html.match(/<script>\s*([\s\S]*?)\s*<\/script>/)[1], context);

// Puts a whole set of fields on the page the way a save would, so the controls
// read them back through the page's own readFields().
function setFields(fields) {
  for (const key of owned) input(key).value = String(fields[key] || 0);
}
const fields = () => Object.fromEntries(owned.map(key => [key, Number(input(key).value) || 0]));

// Two computers, one screen each, side by side: the whole of both edges face
// each other, so a height is a height on both sides.
const desk = context.fieldsFromLayout({outputs: [
  {letter: 'A', chain: 2, monitors: [{number: 1, x: 0, y: 0}]},
  {letter: 'B', chain: 2, monitors: [{number: 1, x: 1, y: 0}]}]}).fields;
assert.ok(desk, 'the desk lays out');
setFields(desk);
assert.equal(pattern(desk), '0-65535 | 0-65535');
function pattern(f) { return `${f[141]}-${f[142]} | ${f[153]}-${f[154]}`; }

// The upper half crosses: both sides written together.
context.setSeamSpan(1, 0, 0.5);
assert.equal(pattern(fields()), '0-32768 | 0-32768', 'the upper half is written to both sides');
let layout = context.layoutFromFields(fields());
assert.equal(layout.stretched, false, 'the two sides agree');
assert.match(layout.note, /^Custom values/, 'and the panel says these came from a control');
// The picture draws the half the segments carry: 32768 of 65535 is half of the
// band, to the last unit the field holds.
assert.equal(layout.bands.length, 1, 'one seam is drawn');
// Spread copies the vm realm's arrays into this one, which deepEqual insists on.
assert.deepEqual([...layout.bands[0].start], [1, 0], 'the band starts at the top of the edge');
assert.ok(Math.abs(layout.bands[0].end[1] - 0.5) < 1e-4 || Math.abs(layout.bands[0].end[0] - 0.5) < 1e-4,
  'the band ends half way down it');

// The lower half, then the whole edge again.
context.setSeamSpan(1, 0.5, 1);
assert.equal(pattern(fields()), '32768-65535 | 32768-65535');
context.setSeamSpan(1, 0, 1);
assert.equal(pattern(fields()), '0-65535 | 0-65535');
// Dragged the wrong way round: from and to are put in order, not swapped.
context.setSeamSpan(1, 0.75, 0.25);
assert.equal(pattern(fields()), '16384-49151 | 16384-49151',
  'the ends are ordered (0.75 of 65535 rounds to 49151)');

// The reported diagonal desk: A2 | A main | B2 over B main. Seam 1 is B2's
// left edge against A main's right (A main's upper half crosses to A); the
// other half of that edge is B's own chain back to B main. Trimming seam 1 to
// its upper half must leave the layout in the same place and seam 2 whole.
const diagonal = {11:2, 41:2, 98:1, 99:2, 17:2, 47:1,
  207:1, 208:2, 209:5, 210:1, 211:1, 212:2, 213:1, 214:4, 215:1, 216:1,
  140:1, 141:0, 142:65535, 143:1, 144:0, 145:65535,
  152:2, 153:0, 154:65535, 155:1, 156:0, 157:65535,
  217:2, 218:5, 221:1, 222:4};
setFields(diagonal);
context.setSeamSpan(1, 0, 0.5);
const diagonalHalf = fields();
assert.equal(`${diagonalHalf[141]}-${diagonalHalf[142]} | ${diagonalHalf[153]}-${diagonalHalf[154]}`,
  '0-32768 | 0-32768', 'upper half of the B2/A main seam writes both sides');
assert.equal(`${diagonalHalf[144]}-${diagonalHalf[145]} | ${diagonalHalf[156]}-${diagonalHalf[157]}`,
  '0-65535 | 0-65535', 'the other seam stays whole');
const diagonalLayout = context.layoutFromFields(diagonalHalf);
assert.deepEqual(JSON.parse(JSON.stringify(diagonalLayout.outputs.map(o => o.monitors))),
  [[{number:1, x:1, y:0}, {number:2, x:0, y:0}],
   [{number:1, x:1, y:1}, {number:2, x:2, y:0}]],
  'trimming the seam does not move the boxes');
assert.deepEqual(JSON.parse(JSON.stringify(diagonalLayout.bands.map(b => [b.direction]))),
  [[2], [5]], 'both seams remain');

// A screen hung wholly above the other: the two sides' numbers are not the
// same, because the part of each edge that faces the other is not in the same
// place on both — and that is still one height, not a stretch.
//
//   A main (0,0), B main (1,0) and B's second screen at (1,-1) facing nothing.
const stacked = context.fieldsFromLayout({outputs: [
  {letter: 'A', chain: 2, monitors: [{number: 1, x: 0, y: 0}]},
  {letter: 'B', chain: 4, monitors: [{number: 1, x: 1, y: 0}, {number: 2, x: 1, y: -1}]}]});
setFields(stacked.fields);
context.setSeamSpan(1, 0, 0.5);
assert.equal(pattern(fields()), '0-32768 | 0-32768',
  'half of an aligned pair is half on both sides');

// Hand-set values that disagree: the panel already says the heights stretch, and
// the button writes the A side's heights to the B side as well.
setFields({...desk, 141: 0, 142: 32768, 153: 0, 154: 65535});
assert.equal(context.layoutFromFields(fields()).stretched, true, 'a hand-set pair stretches');
context.alignSeamSides();
assert.equal(pattern(fields()), '0-32768 | 0-32768', 'both sides end up on the A side heights');
assert.equal(context.layoutFromFields(fields()).stretched, false, 'and no longer stretch');

// A cleared slot — no screen, no direction — is filled in by the controls too:
// a segment with its ends but neither of those is a slot the board skips, and
// the crossing then falls back to the old whole-edge mapping instead of the
// band the panel is showing.
setFields({...desk, 140: 0, 141: 0, 142: 0, 152: 0, 153: 0, 154: 0, 217: 0, 221: 0});
context.setSeamSpan(1, 0, 0.5);
const filled = fields();
assert.equal(filled[140], 1, 'the A side names its screen again');
assert.equal(filled[152], 1, 'and so does the B side');
assert.equal(filled[217], 2, 'the A side answers to the way the cursor goes (Right)');
assert.equal(filled[221], 1, 'the B side answers the other way round (Left)');
assert.equal(pattern(filled), '0-32768 | 0-32768', 'and the band lands where the control says');

// The margin of a seam either side of the band is written as the band's ends:
// a seam whose segments already say nothing (all zero) still lands on 0..0
// rather than nonsense.
setFields({...desk, 141: 0, 142: 0, 153: 0, 154: 0});
context.setSeamSpan(1, 0, 1);
assert.equal(pattern(fields()), '0-65535 | 0-65535', 'a cleared seam comes back as the whole edge');

console.log('webconfig_seam_span_test: passed');
