// Native replay keys: per-frame samples -> keys WITHOUT curve fitting (same signature as a fitter's fitTrack).
// A property that never moves more than half its tolerance stays one static value; otherwise every frame
// gets a linear key, except frames inside a run of identical values (only the run's two ends are kept) and,
// with `linear`, frames that straight-line interpolation between the kept keys already gives within `linear`
// (a number or one per dimension; `true` = LINE_TOL of the tolerance): a steady move, fade or zoom keeps its two
// ends, not a key per frame. Exact at every frame on the 30 fps grid to that bound; nothing is fitted or named.
export const LINE_TOL = 0.1;

export function fitTrack(ts, vals, tol, { linear = false } = {}) {
  const scalar = typeof vals[0] === 'number';
  const V = scalar ? vals.map((v) => [v]) : vals;
  const d = V[0].length;
  const T = Array.isArray(tol) ? tol : Array(d).fill(tol);
  const out = (v) => (scalar ? v[0] : v);
  const n = V.length;
  let stat = true;
  for (let k = 1; k < n && stat; k++) for (let c = 0; c < d; c++) if (Math.abs(V[k][c] - V[0][c]) > 0.5 * T[c]) { stat = false; break; }
  if (stat) return { static: out(V[0]) };
  const eq = (a, b) => a.every((x, c) => Math.abs(x - b[c]) < 1e-6);
  if (linear) {
    const E = linear === true ? T.map((t) => LINE_TOL * t) : Array.isArray(linear) ? linear : Array(d).fill(linear);
    // greedy: from each kept key, reach as far as every frame in between stays on the line to the far key
    const onLine = (a, e) => {
      for (let j = a + 1; j < e; j++) {
        const f = (ts[j] - ts[a]) / (ts[e] - ts[a]);
        for (let c = 0; c < d; c++) if (!(Math.abs(V[a][c] + (V[e][c] - V[a][c]) * f - V[j][c]) <= E[c])) return false;
      }
      return true;
    };
    const keys = [[ts[0], out(V[0])]];
    let a = 0;
    while (a < n - 1) {
      let e = a + 1;
      while (e + 1 < n && onLine(a, e + 1)) e++;
      keys.push([ts[e], out(V[e])]);
      a = e;
    }
    return { keys };
  }
  const keys = [];
  for (let k = 0; k < n; k++) {
    if (k > 0 && k < n - 1 && eq(V[k], V[k - 1]) && eq(V[k], V[k + 1])) continue;
    keys.push([ts[k], out(V[k])]);
  }
  return { keys };
}
