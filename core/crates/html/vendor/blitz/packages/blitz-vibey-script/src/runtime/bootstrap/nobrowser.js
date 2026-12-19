    // No-browser patch (Assembly Pro, 2026-12-02): DOM pieces that offline graphics pages and runtimes
    // (HyperFrames, GSAP plugins, loaders) use and Blitz lacks. Script-level, so they only see script-made events:
    // native events (input, load) keep going through the native listener path as before.
    {
        const g = globalThis;
        const elementProto = document.documentElement ? Object.getPrototypeOf(document.documentElement) : null;
        const nodeProto = Object.getPrototypeOf(Object.getPrototypeOf(document));
        const docProto = Object.getPrototypeOf(document);

        // Event / CustomEvent constructors (the bootstrap only had stub interfaces that throw)
        const okCtor = (C) => { try { new C("x"); return true; } catch (e) { return false; } };
        if (!okCtor(g.Event)) {
            class Event {
                constructor(type, init = {}) {
                    this.type = String(type);
                    this.bubbles = !!init.bubbles;
                    this.cancelable = !!init.cancelable;
                    this.composed = !!init.composed;
                    this.defaultPrevented = false;
                    this.isTrusted = false;
                    this.target = null;
                    this.currentTarget = null;
                    this.eventPhase = 0;
                    this.timeStamp = typeof performance !== "undefined" && performance.now ? performance.now() : 0;
                    this.__stop = false;
                    this.__stopNow = false;
                }
                preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
                stopPropagation() { this.__stop = true; }
                stopImmediatePropagation() { this.__stop = true; this.__stopNow = true; }
                composedPath() { return this.__path || []; }
                get returnValue() { return !this.defaultPrevented; }
            }
            Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;
            g.Event = Event;
        }
        if (!okCtor(g.CustomEvent)) {
            g.CustomEvent = class CustomEvent extends g.Event { constructor(type, init = {}) { super(type, init); this.detail = init.detail === undefined ? null : init.detail; } };
        }
        for (const name of ["UIEvent", "MouseEvent", "PointerEvent", "KeyboardEvent", "InputEvent", "FocusEvent", "ErrorEvent", "MessageEvent", "ProgressEvent", "AnimationEvent", "TransitionEvent"]) {
            if (!okCtor(g[name])) g[name] = class extends g.Event { constructor(type, init = {}) { super(type, init); Object.assign(this, init); } };
        }

        // Script-made events: listeners added from script are also kept here, so dispatchEvent() reaches them.
        const store = new WeakMap(); // target -> Map(type -> [{cb, capture, once}])
        const listOf = (t, type) => { let m = store.get(t); if (!m) { m = new Map(); store.set(t, m); } let l = m.get(type); if (!l) { l = []; m.set(type, l); } return l; };
        const capOf = (o) => (typeof o === "boolean" ? o : !!(o && o.capture));
        const wrapTarget = (proto) => {
            if (!proto) return;
            const nativeAdd = proto.addEventListener, nativeRemove = proto.removeEventListener;
            proto.addEventListener = function (type, cb, opts) {
                if (cb == null) return;
                const l = listOf(this, String(type)), capture = capOf(opts);
                if (l.some((x) => x.cb === cb && x.capture === capture)) return;
                const signal = opts && typeof opts === "object" ? opts.signal : null;
                if (signal && signal.aborted) return;
                l.push({ cb, capture, once: !!(opts && typeof opts === "object" && opts.once) });
                if (signal && signal.addEventListener) signal.addEventListener("abort", () => this.removeEventListener(type, cb, opts));
                if (nativeAdd) try { nativeAdd.call(this, type, cb, opts); } catch (e) { /* native path optional */ }
            };
            proto.removeEventListener = function (type, cb, opts) {
                const l = listOf(this, String(type)), capture = capOf(opts);
                const i = l.findIndex((x) => x.cb === cb && x.capture === capture);
                if (i >= 0) l.splice(i, 1);
                if (nativeRemove) try { nativeRemove.call(this, type, cb, opts); } catch (e) { /* */ }
            };
            proto.dispatchEvent = function (ev) {
                const path = [];
                for (let n = this; n; n = n.parentNode) path.push(n);
                if (path[path.length - 1] === document) path.push(g);
                try { ev.target = this; ev.__path = path; } catch (e) { /* frozen */ }
                const fire = (node, capture, phase) => {
                    const l = listOf(node, ev.type).slice();
                    try { ev.currentTarget = node; ev.eventPhase = phase; } catch (e) { /* */ }
                    for (const x of l) {
                        if (phase !== 2 && x.capture !== capture) continue;
                        if (x.once) { const all = listOf(node, ev.type); const i = all.indexOf(x); if (i >= 0) all.splice(i, 1); }
                        try { typeof x.cb === "function" ? x.cb.call(node, ev) : x.cb.handleEvent(ev); } catch (e) { (g.reportError || console.error)(e); }
                        if (ev.__stopNow) return;
                    }
                    if (phase === 2 || !capture) {
                        const h = node["on" + ev.type];
                        if (typeof h === "function" && !l.some((x) => x.cb === h)) { try { h.call(node, ev); } catch (e) { (g.reportError || console.error)(e); } }
                    }
                };
                for (let i = path.length - 1; i > 0 && !ev.__stop; i--) fire(path[i], true, 1);
                if (!ev.__stop) fire(this, false, 2);
                if (ev.bubbles) for (let i = 1; i < path.length && !ev.__stop; i++) fire(path[i], false, 3);
                try { ev.currentTarget = null; ev.eventPhase = 0; } catch (e) { /* */ }
                return !ev.defaultPrevented;
            };
        };
        wrapTarget(nodeProto);
        // the window: its own native add/remove are globals
        {
            const nativeAdd = g.addEventListener, nativeRemove = g.removeEventListener;
            const proto = { addEventListener: nativeAdd, removeEventListener: nativeRemove };
            wrapTarget(proto);
            g.addEventListener = function (t, cb, o) { return proto.addEventListener.call(g, t, cb, o); };
            g.removeEventListener = function (t, cb, o) { return proto.removeEventListener.call(g, t, cb, o); };
            g.dispatchEvent = function (ev) { return proto.dispatchEvent.call(g, ev); };
        }

        // Document / node helpers
        if (!docProto.importNode) docProto.importNode = function (node, deep) { return node.cloneNode(!!deep); };
        if (!docProto.adoptNode) docProto.adoptNode = function (node) { if (node.parentNode) node.parentNode.removeChild(node); return node; };
        if (!nodeProto.getRootNode) nodeProto.getRootNode = function () { let n = this; while (n.parentNode) n = n.parentNode; return n; };
        if (!nodeProto.normalize) nodeProto.normalize = function () {};
        if (!nodeProto.isEqualNode) nodeProto.isEqualNode = function (o) { return !!o && (this.outerHTML !== undefined ? this.outerHTML === o.outerHTML : this.textContent === o.textContent); };
        if (elementProto) {
            if (!elementProto.insertAdjacentElement) elementProto.insertAdjacentElement = function (where, el) {
                const w = String(where).toLowerCase();
                if (w === "beforebegin") this.parentNode && this.parentNode.insertBefore(el, this);
                else if (w === "afterbegin") this.insertBefore(el, this.firstChild);
                else if (w === "beforeend") this.appendChild(el);
                else if (w === "afterend") this.parentNode && this.parentNode.insertBefore(el, this.nextSibling);
                return el;
            };
            if (!elementProto.insertAdjacentHTML) elementProto.insertAdjacentHTML = function (where, html) {
                const t = document.createElement("template"); t.innerHTML = html;
                const nodes = Array.from(t.content ? t.content.childNodes : t.childNodes);
                const w = String(where).toLowerCase();
                const ref = w === "afterbegin" ? this.firstChild : w === "afterend" ? this.nextSibling : w === "beforebegin" ? this : null;
                const parent = w === "beforebegin" || w === "afterend" ? this.parentNode : this;
                for (const n of nodes) parent.insertBefore(n, ref);
            };
            if (!elementProto.insertAdjacentText) elementProto.insertAdjacentText = function (where, s) { this.insertAdjacentHTML(where, String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;")); };
            if (!elementProto.checkVisibility) elementProto.checkVisibility = function () { for (let e = this; e && e.nodeType === 1; e = e.parentNode) if (getComputedStyle(e).display === "none") return false; return true; };
            if (!elementProto.getAnimations) elementProto.getAnimations = function () { return []; };
            if (!elementProto.animate) elementProto.animate = function () { return { cancel() {}, finish() {}, pause() {}, play() {}, reverse() {}, currentTime: 0, playState: "finished", finished: Promise.resolve(), onfinish: null, addEventListener() {}, removeEventListener() {} }; };
        }

        // NodeFilter + document.createTreeWalker / createNodeIterator (a document-order walk with whatToShow + filter)
        if (typeof g.NodeFilter === "undefined") g.NodeFilter = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 0x1, SHOW_ATTRIBUTE: 0x2, SHOW_TEXT: 0x4, SHOW_CDATA_SECTION: 0x8, SHOW_PROCESSING_INSTRUCTION: 0x40, SHOW_COMMENT: 0x80, SHOW_DOCUMENT: 0x100, SHOW_DOCUMENT_TYPE: 0x200, SHOW_DOCUMENT_FRAGMENT: 0x400 };
        const walker = (root, what = 0xffffffff, filter = null) => {
            const accept = (n) => {
                if (!((1 << (n.nodeType - 1)) & what)) return 3;
                if (!filter) return 1;
                const r = typeof filter === "function" ? filter(n) : filter.acceptNode(n);
                return r === undefined ? 1 : r;
            };
            const next = (n, skipKids) => {
                if (!skipKids && n.firstChild) return n.firstChild;
                for (let c = n; c && c !== root; c = c.parentNode) if (c.nextSibling) return c.nextSibling;
                return null;
            };
            const prev = (n) => {
                if (n === root) return null;
                let p = n.previousSibling;
                if (!p) return n.parentNode;
                while (p.lastChild) p = p.lastChild;
                return p;
            };
            const w = {
                root, whatToShow: what, filter, currentNode: root,
                nextNode() { let n = this.currentNode; for (;;) { const r = n === this.currentNode ? null : accept(n); n = next(n, r === 2); if (!n) return null; if (accept(n) === 1) { this.currentNode = n; return n; } } },
                previousNode() { let n = this.currentNode; for (;;) { n = prev(n); if (!n) return null; if (accept(n) === 1) { this.currentNode = n; return n; } if (n === root) return null; } },
                parentNode() { for (let n = this.currentNode; n && n !== root;) { n = n.parentNode; if (n && accept(n) === 1) { this.currentNode = n; return n; } } return null; },
                firstChild() { for (let c = this.currentNode.firstChild; c; c = c.nextSibling) if (accept(c) === 1) { this.currentNode = c; return c; } return null; },
                lastChild() { for (let c = this.currentNode.lastChild; c; c = c.previousSibling) if (accept(c) === 1) { this.currentNode = c; return c; } return null; },
                nextSibling() { for (let c = this.currentNode.nextSibling; c; c = c.nextSibling) if (accept(c) === 1) { this.currentNode = c; return c; } return null; },
                previousSibling() { for (let c = this.currentNode.previousSibling; c; c = c.previousSibling) if (accept(c) === 1) { this.currentNode = c; return c; } return null; },
            };
            return w;
        };
        if (!docProto.createTreeWalker) docProto.createTreeWalker = function (root, what, filter) { return walker(root, what, filter); };
        if (!docProto.createNodeIterator) docProto.createNodeIterator = function (root, what, filter) {
            const w = walker(root, what, filter); let first = true;
            return { root, whatToShow: what, filter, nextNode() { if (first) { first = false; if (((1 << (root.nodeType - 1)) & (what ?? 0xffffffff))) return root; } return w.nextNode(); }, previousNode() { return w.previousNode(); }, detach() {} };
        };
        if (typeof g.requestIdleCallback === "undefined") {
            g.requestIdleCallback = (cb) => setTimeout(() => cb({ didTimeout: false, timeRemaining: () => 50 }), 1);
            g.cancelIdleCallback = (id) => clearTimeout(id);
        }
        // tag interfaces for `instanceof` (all elements share one prototype here): answered by tag name
        for (const [name, tag] of [["HTMLTemplateElement", "template"], ["HTMLScriptElement", "script"], ["HTMLStyleElement", "style"], ["HTMLLinkElement", "link"], ["HTMLDivElement", "div"], ["HTMLSpanElement", "span"]]) {
            if (typeof g[name] !== "undefined") continue;
            const f = function () { throw new TypeError("Illegal constructor"); };
            Object.defineProperty(f, Symbol.hasInstance, { value: (x) => !!x && x.nodeType === 1 && x.localName === tag });
            g[name] = f;
        }
        // MessageChannel / MessagePort: messages are delivered from the job queue (there is no task loop to post
        // to with virtual time), which keeps "yield to the next task" patterns (`await` a self-posted message) moving.
        if (typeof g.MessageChannel === "undefined") {
            class MessagePort {
                constructor() { this.onmessage = null; this.__other = null; this.__ls = []; this.__closed = false; }
                postMessage(data) {
                    const o = this.__other;
                    if (!o || o.__closed) return;
                    Promise.resolve().then(() => {
                        const ev = { type: "message", data, target: o, currentTarget: o, ports: [] };
                        if (typeof o.onmessage === "function") o.onmessage(ev);
                        for (const cb of o.__ls.slice()) cb.call(o, ev);
                    });
                }
                addEventListener(type, cb) { if (type === "message" && typeof cb === "function") this.__ls.push(cb); }
                removeEventListener(type, cb) { this.__ls = this.__ls.filter((x) => x !== cb); }
                start() {}
                close() { this.__closed = true; }
            }
            g.MessagePort = MessagePort;
            g.MessageChannel = class MessageChannel {
                constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); this.port1.__other = this.port2; this.port2.__other = this.port1; }
            };
        }
    }
