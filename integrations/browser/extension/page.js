// Runs in a web page (isolated world) only after the user acts on it, and in
// updates.html on a fetched page. Everything here treats the page as hostile:
// it reads text and addresses, and writes only text.
(() => {
  if (globalThis.seedpipePage) return;

  const magnets = (doc) => [...doc.querySelectorAll('a[href^="magnet:" i]')].map((a) => a.getAttribute('href'));
  const btih = (link) => /[?&]xt=urn:btih:([0-9a-z]+)/i.exec(link)?.[1].toLowerCase();
  const isFile = (url) => /\.torrent$/i.test(url.pathname);

  function parsed(href, base) {
    try {
      return new URL(href, base);
    } catch {
      return null;
    }
  }

  /**
   * Whether the page is about this torrent: it links to it, and to no other
   * like it (another magnet, or the same address with other numbers).
   */
  function isAbout(doc, base, link) {
    const isOnly = (set, one) => set.size === 1 && set.has(one);
    if (!/^https?:/i.test(link)) return isOnly(new Set(magnets(doc).map(btih)), btih(link) ?? link);
    const shape = (url) => url.origin + url.pathname.replace(/\d+/g, '#').replace(/[^/]+\.torrent$/i, '*.torrent');
    const used = parsed(link, base);
    if (!used) return false;
    const alike = new Set();
    for (const a of doc.querySelectorAll('a[href]')) {
      const url = parsed(a.getAttribute('href'), base);
      if (url && shape(url) === shape(used) && [...url.searchParams.keys()].join() === [...used.searchParams.keys()].join()) alike.add(url.href);
    }
    return isOnly(alike, used.href);
  }

  function pageTitle(doc) {
    const text = (node) => node?.textContent.replace(/\s+/g, ' ').trim();
    const headings = [...doc.querySelectorAll('h1')].map(text).filter(Boolean);
    return doc.querySelector('meta[property="og:title"]')?.content.trim() || (headings.length === 1 && headings[0]) || text(doc.querySelector('title')) || headings[0] || '';
  }

  /** The page's poster: its og:image, else its first large upright picture. Some forums load pictures later and keep the address in `title`. */
  function poster(doc, base) {
    const shared = doc.querySelector('meta[property="og:image"]')?.content;
    if (shared && !/logo|favicon|default|placeholder|sprite/i.test(shared)) return parsed(shared, base)?.href;
    for (const node of doc.querySelectorAll('img, var[title]')) {
      const address = node.currentSrc || node.getAttribute('src') || node.title;
      const box = node.getBoundingClientRect();
      const width = node.naturalWidth || box.width;
      const height = node.naturalHeight || box.height;
      const big = box.width >= 100 && width >= 120 && height >= 170;
      if (address && big && height / width > 1.15 && height / width < 2) return parsed(address, base)?.href;
    }
    return undefined;
  }

  function details(link, doc = document, base = doc.baseURI, address = location.href) {
    if (!isAbout(doc, base, link)) return {};
    return { title: pageTitle(doc), poster_url: poster(doc, base), description_url: address };
  }

  /** Download a file with the page's own session, which the server and the extension do not have. Base64, or why not. */
  async function download(url, limit) {
    let response;
    try {
      response = await fetch(url, { credentials: 'include', signal: AbortSignal.timeout(25_000) });
    } catch {
      return { error: 'blocked' };
    }
    if (!response.ok) return { error: 'status' };
    const size = Number(response.headers.get('content-length'));
    if (size > limit) return { error: 'large' };
    const blob = await response.blob();
    if (blob.size > limit) return { error: 'large' };
    const data = await new Promise((done) => {
      const reader = new FileReader();
      reader.onload = () => done(reader.result);
      reader.readAsDataURL(blob);
    });
    return { base64: data.slice(data.indexOf(',') + 1) };
  }

  /** Every torrent link on the page, once each. */
  function links() {
    const found = new Map();
    for (const a of document.querySelectorAll('a[href]')) {
      const url = parsed(a.getAttribute('href'), document.baseURI);
      if (!url) continue;
      const magnet = url.protocol === 'magnet:' && btih(url.href);
      if (!magnet && !(/^https?:$/.test(url.protocol) && isFile(url))) continue;
      const key = magnet || url.href;
      const name = (magnet && url.searchParams.get('dn')) || a.textContent.replace(/\s+/g, ' ').trim() || url.pathname.split('/').pop() || magnet;
      if (!found.has(key)) found.set(key, { link: url.href, name: name.slice(0, 300) });
    }
    return [...found.values()].slice(0, 500);
  }

  let box;
  let timer;

  /** Say how it is going, in a corner of the page. `percent` draws a bar; `done` and `failed` close by themselves. */
  function toast({ text, note = '', percent, state = 'busy' }) {
    if (!box?.host.isConnected) {
      const host = document.createElement('div');
      host.style.cssText = 'all:initial;position:fixed;z-index:2147483647;right:16px;bottom:16px';
      const root = host.attachShadow({ mode: 'closed' });
      const style = document.createElement('style');
      style.textContent = `
        .card{box-sizing:border-box;width:min(340px,calc(100vw - 32px));padding:12px 14px;border-radius:10px;border-left:4px solid #db4025;
          background:#1d1f24;color:#f4f4f5;font:14px/1.4 system-ui,sans-serif;box-shadow:0 8px 28px #0006;cursor:pointer;overflow-wrap:anywhere}
        .card.done{border-color:#35b56a}.card.failed{border-color:#f0a020}
        .note{color:#b9bcc4;font-size:12.5px}.note:empty,.bar[hidden]{display:none}
        .bar{height:4px;margin-top:8px;border-radius:2px;background:#ffffff26;overflow:hidden}
        .bar i{display:block;height:100%;background:#f2856a;transition:width .3s}`;
      const card = document.createElement('div');
      card.setAttribute('role', 'status');
      const [line, small, bar, fill] = ['div', 'div', 'div', 'i'].map((tag) => document.createElement(tag));
      small.className = 'note';
      bar.className = 'bar';
      bar.append(fill);
      card.append(line, small, bar);
      card.addEventListener('click', () => host.remove());
      root.append(style, card);
      (document.body ?? document.documentElement).append(host);
      box = { host, card, line, small, bar, fill };
    }
    clearTimeout(timer);
    box.card.className = `card ${state}`;
    box.line.textContent = text;
    box.small.textContent = note;
    box.bar.hidden = percent === undefined;
    box.fill.style.width = `${percent ?? 0}%`;
    const { host } = box;
    if (state !== 'busy') timer = setTimeout(() => host.remove(), state === 'failed' ? 12_000 : 5_000);
  }

  globalThis.seedpipePage = { details, download, links, toast, magnets: (doc) => magnets(doc) };
})();
