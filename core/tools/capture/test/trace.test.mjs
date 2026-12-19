// node --test test/trace.test.mjs   (the live-code tracer's pure parts; no browser needed)
import test from 'node:test';
import assert from 'node:assert/strict';
import { frameOf, tagStack, selectSnapshots, MAX_SNAPS } from '../trace.mjs';

test('stack frames: V8 lines with page URLs, anything else is null', () => {
  assert.deepEqual(frameOf('    at drawFrame (http://page.local/lib.js:248:61)'), { file: 'lib.js', line: 248 });
  assert.deepEqual(frameOf('    at http://page.local/lib.js:12:3'), { file: 'lib.js', line: 12 });
  assert.deepEqual(frameOf('    at async run (file:///Users/x/my%20page.html:3:4)'), { file: 'my page.html', line: 3 });
  assert.deepEqual(frameOf('    at f (http://page.local/a/b.js?v=2:7:1)'), { file: 'b.js', line: 7 });
  for (const junk of ['Error', '    at Array.forEach (<anonymous>)', '    at eval (eval at <anonymous>, <anonymous>:3:4)', '', 'http://page.local/x.js:0:1', null]) {
    assert.equal(frameOf(junk), null, String(junk));
  }
});

test('a call is tagged with the first frame inside the focus, and the first page frame', () => {
  const stack = [
    'Error',
    '    at CanvasRenderingContext2D.fill (<anonymous>:12:9)',
    '    at dot (http://page.local/lib.js:300:5)',
    '    at drawFrame (http://page.local/lib.js:249:9)',
    '    at renderAt (http://page.local/cut.js:451:3)',
  ].join('\n');
  const focus = { file: 'lib.js', first: 227, last: 251 };
  const frames = [{ file: 'lib.js', line: 300 }, { file: 'lib.js', line: 249 }, { file: 'cut.js', line: 451 }];
  assert.deepEqual(tagStack(stack, focus), { focus: 249, top: { file: 'lib.js', line: 300 }, frames });
  assert.deepEqual(tagStack(stack, { file: 'cut.js', first: 440, last: 460 }).focus, 451);
  assert.deepEqual(tagStack(stack, { file: 'other.js', first: 1, last: 9 }).focus, 0);
  assert.deepEqual(tagStack(stack, null), { focus: 0, top: { file: 'lib.js', line: 300 }, frames });
  assert.deepEqual(tagStack('', focus), { focus: 0, top: null, frames: [] });
  const deep = ['Error', ...Array.from({ length: 40 }, (_, i) => `    at f (http://page.local/a.js:${i + 1}:1)`)].join('\n');
  assert.equal(tagStack(deep, null).frames.length, 16, 'at most 16 frames');
});

test('snapshots: every pixel change when few, line changes first, then evenly spread, the last call always', () => {
  // circle (line 2: path + fill), split (line 3: path + stroke), loop (line 5: 4 fillRects)
  const paint = [0, 2, 1, 0, 0, 2, 1, 1, 1, 1, 1];
  const focus = [2, 2, 2, 3, 3, 3, 3, 5, 5, 5, 5];
  const few = selectSnapshots(paint, focus, 48);
  assert.deepEqual(few.map((s) => s.i), [2, 6, 7, 8, 9, 10]);
  assert.ok(few.every((s) => !s.preview));
  // a long path (a dot grid built with rect() then one fill per colour): line changes kept, gaps filled with previews
  const n = 10000, p = new Array(n).fill(2), f = new Array(n).fill(248);
  for (let k = 999; k < n; k += 1000) { p[k] = 1; f[k] = 249; }
  const picks = selectSnapshots(p, f, 24);
  assert.ok(picks.length <= 24 && picks.length >= 12, String(picks.length));
  assert.equal(picks[picks.length - 1].i, n - 1);
  assert.ok(picks.some((s) => s.preview), 'path previews between the fills');
  assert.ok(picks.filter((s) => !s.preview).length >= 5, 'the fills (line changes)');
  for (let k = 1; k < picks.length; k++) assert.ok(picks[k].i > picks[k - 1].i, 'in call order');
  // hostile sizes
  assert.deepEqual(selectSnapshots([], [], 10), []);
  assert.ok(selectSnapshots(p, f, 1e9).length <= MAX_SNAPS);
  assert.equal(selectSnapshots(p, f, NaN).length, 1);
});
