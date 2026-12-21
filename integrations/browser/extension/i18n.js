// Chrome has no native Belarusian extension locale. For a manual choice,
// read only packaged files, keeping Chrome's own fallback for automatic mode.
const paths = {
  en: '_locales/en/messages.json',
  ru: '_locales/ru/messages.json',
  uk: '_locales/uk/messages.json',
  be: 'locales/be.json',
  fr: '_locales/fr/messages.json',
  'zh-Hans': '_locales/zh_CN/messages.json',
};

let messages;
export let language;

export async function loadLanguage() {
  const { language: saved } = await chrome.storage.local.get('language');
  const choice = Object.hasOwn(paths, saved) ? saved : '';
  const [primary, region] = chrome.i18n.getUILanguage().split(/[-_]/);
  const browser = primary === 'zh' && (!region || /^(CN|SG|Hans)$/i.test(region)) ? 'zh-Hans' : primary;
  const code = choice || (Object.hasOwn(paths, browser) ? browser : 'en');
  const catalog = choice || code === 'be' || code === 'zh-Hans'
    ? await fetch(chrome.runtime.getURL(paths[code])).then((response) => response.json())
    : null;
  language = code;
  messages = catalog;
  return choice;
}

export function t(key, ...values) {
  const text = messages?.[key]?.message;
  // Values include untrusted page titles. Use a single pass so $1 inside
  // a substituted title stays literal.
  if (text) return text.replace(/\$([1-9])/g, (_, n) => String(values[n - 1] ?? ''));
  return chrome.i18n.getMessage(key, values.map(String)) || key;
}

/** Fill in a page's `data-t` texts and `data-t-*` attributes. */
export function translate(root = document) {
  document.documentElement.lang = language;
  for (const node of root.querySelectorAll('[data-t]')) node.textContent = t(node.dataset.t);
  for (const node of root.querySelectorAll('[data-t-placeholder]')) node.placeholder = t(node.dataset.tPlaceholder);
  for (const node of root.querySelectorAll('[data-t-label]')) {
    node.title = t(node.dataset.tLabel);
    node.setAttribute('aria-label', t(node.dataset.tLabel));
  }
}
