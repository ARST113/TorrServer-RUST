export const t = (key, ...values) => chrome.i18n.getMessage(key, values.map(String)) || key;

/** Fill in a page's `data-t` texts and `data-t-*` attributes. */
export function translate(root = document) {
  document.documentElement.lang = chrome.i18n.getUILanguage();
  for (const node of root.querySelectorAll('[data-t]')) node.textContent = t(node.dataset.t);
  for (const node of root.querySelectorAll('[data-t-placeholder]')) node.placeholder = t(node.dataset.tPlaceholder);
  for (const node of root.querySelectorAll('[data-t-label]')) {
    node.title = t(node.dataset.tLabel);
    node.setAttribute('aria-label', t(node.dataset.tLabel));
  }
}
