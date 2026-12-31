// The site's languages, as Starlight's `locales` takes them: English at the root (Google's
// reviewers read the English home page and privacy policy), translations under their own
// prefix. astro.config.mjs and the language menus both read this list.
export const locales = {
	root: { label: 'English', lang: 'en' },
	'zh-cn': { label: '简体中文', lang: 'zh-CN' },
	'zh-tw': { label: '繁體中文', lang: 'zh-TW' },
	ja: { label: '日本語', lang: 'ja' },
	ko: { label: '한국어', lang: 'ko' },
	es: { label: 'Español', lang: 'es' },
	fr: { label: 'Français', lang: 'fr' },
	de: { label: 'Deutsch', lang: 'de' },
};
