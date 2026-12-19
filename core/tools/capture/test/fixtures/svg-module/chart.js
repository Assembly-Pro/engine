// A graphic as one SVG string per time: frameSVG(t) returns the frame at t seconds.
function frameSVG(t) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180">
<rect id="bg" width="320" height="180" fill="#102030"/>
<rect id="bar" x="20" y="60" width="${20 + 200 * t}" height="40" fill="#ffcc00"/>
<text id="label" x="20" y="40" fill="#ffffff" font-size="20" font-family="sans-serif">Sales</text>
</svg>`;
}
module.exports = { frameSVG };
