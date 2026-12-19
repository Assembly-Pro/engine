window.__timelines = {};
document.addEventListener('DOMContentLoaded', () => {
  for (const el of document.querySelectorAll('[data-composition-src]')) {
    const x = new XMLHttpRequest(); x.open('GET', el.getAttribute('data-composition-src'), false); x.send();
    const tpl = document.createElement('template'); tpl.innerHTML = x.responseText;
    const inner = tpl.content.querySelector('template').content;
    for (const n of inner.childNodes) {
      if (n.nodeName === 'SCRIPT') { const s = document.createElement('script'); s.textContent = n.textContent; el.appendChild(s); } else el.appendChild(n.cloneNode(true));
    }
  }
});
window.__player = { renderSeek(t) { for (const tl of Object.values(window.__timelines)) tl.seek(t); } };
