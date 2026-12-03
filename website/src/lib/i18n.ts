export type SiteLocale = 'en' | 'zh-cn' | 'zh-tw' | 'ja';

export const LOCALES: ReadonlyArray<{ code: SiteLocale; label: string; short: string; prefix: string }> = [
	{ code: 'en', label: 'English', short: 'EN', prefix: '' },
	{ code: 'zh-cn', label: '简体中文', short: '简中', prefix: '/zh-cn' },
	{ code: 'zh-tw', label: '繁體中文', short: '繁中', prefix: '/zh-tw' },
	{ code: 'ja', label: '日本語', short: '日本語', prefix: '/ja' },
];

export function resolveLocale(raw: string | undefined): SiteLocale {
	if (raw === 'zh-cn' || raw === 'zh-CN') return 'zh-cn';
	if (raw === 'zh-tw' || raw === 'zh-TW') return 'zh-tw';
	if (raw === 'ja') return 'ja';
	return 'en';
}

export function localePrefix(locale: SiteLocale): string {
	return locale === 'en' ? '' : `/${locale}`;
}

export function stripLocalePrefix(pathname: string): string {
	for (const { prefix } of LOCALES) {
		if (!prefix) continue;
		if (pathname === prefix || pathname === `${prefix}/`) return '/';
		if (pathname.startsWith(`${prefix}/`)) return pathname.slice(prefix.length);
	}
	return pathname.startsWith('/') ? pathname : `/${pathname}`;
}

export function localizedPath(pathname: string, target: SiteLocale): string {
	const base = stripLocalePrefix(pathname);
	const prefix = localePrefix(target);
	return prefix ? `${prefix}${base}` : base;
}
