// Registered on every site only while a profile catches magnet clicks.
// One listener on the window, so links added later and links whose page stops
// the event are caught too.
(() => {
  if (globalThis.seedpipeCatch) return;
  globalThis.seedpipeCatch = true;
  addEventListener(
    'click',
    (event) => {
      // Only a person's plain click: a page must not add torrents by itself.
      if (!event.isTrusted || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      const anchor = event.composedPath().find((node) => node instanceof HTMLAnchorElement || node instanceof SVGAElement);
      const link = anchor instanceof HTMLAnchorElement ? anchor.href : anchor?.href.baseVal;
      // Without an id, the extension was updated or removed under this page.
      if (!/^magnet:/i.test(link ?? '') || !chrome.runtime?.id) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      chrome.runtime.sendMessage({ type: 'magnet', link }).then(
        (caught) => {
          if (!caught) location.href = link;
        },
        () => {
          location.href = link;
        },
      );
    },
    true,
  );
})();
