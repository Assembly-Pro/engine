// Sandbox probe: everything below should be unavailable or refused.
// Names are looked up by string so the static lint (src/contract.rs) lets the probe reach the runtime sandbox.
const G = globalThis;
export async function setup(api) {
  const r = {};
  r.fetch = typeof G['fetch'];
  r.XMLHttpRequest = typeof G['XMLHttpRequest'];
  r.WebSocket = typeof G['WebSocket'];
  r.Deno = typeof G['Deno'];
  r.require = typeof G['require'];
  r.process = typeof G['process'];
  r.crypto = typeof G['crypto'];
  const tryIt = async (f) => { try { await f(); return 'ALLOWED (bad)'; } catch (e) { return 'refused: ' + e.message; } };
  r.importFile = await tryIt(() => import(['file:///etc/hosts'][0]));
  r.importHttp = await tryIt(() => import(['https://example.com/x.js'][0]));
  r.assetEscape = await tryIt(() => api.assets.read('../../../../../etc/hosts'));
  r.assetAbsolute = await tryIt(() => api.assets.read('/etc/hosts'));
  r.assetOk = api.assets.read('Avocado.glb').byteLength + ' bytes (allowed project asset)';
  r.dateNow = Date.now();
  r.perfNow = performance.now();
  r.random = [Math.random(), Math.random()];
  console.log('SANDBOX ' + JSON.stringify(r, null, 2));
}
export function render(frame, api) { api.canvas.getContext('2d').fillRect(0, 0, 1, 1); }
