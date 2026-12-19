// A stand-in for `elm make --output build/elm.js` of a headless worker (the markers the engine looks for:
// _Platform_export( _Platform_worker _Platform_outgoingPort( ): init({ flags: t }) sends that frame's SVG out of the
// `emit` port, as Elm does, after init returns.
(function (scope) {
  scope['Elm'] = { Main: { init: function (o) {
    var t = o.flags, subs = [];
    setTimeout(function () {
      var svg = '<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180"><rect width="320" height="180" fill="#101820"/>'
        + '<rect id="box" x="' + (20 + 200 * t) + '" y="60" width="60" height="60" fill="#ff6a3d"/><text x="20" y="40" fill="#ffffff" font-size="20">Elm</text></svg>';
      subs.forEach(function (f) { f(svg); });
    }, 0);
    return { ports: { emit: { subscribe: function (f) { subs.push(f); } } } };
  } } };
})(this);
