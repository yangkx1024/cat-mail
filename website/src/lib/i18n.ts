import { locales } from './locales.mjs';

/** The path prefix of a Starlight locale: `undefined` is the root, English. */
export const localePrefix = (locale: string | undefined) => (locale ? `/${locale}` : '');

/** Every language, for the language menus. */
export const LANGUAGES = Object.entries(locales).map(([key, { label }]) => ({
	locale: key === 'root' ? undefined : key,
	label,
}));

/** The same page in another language: `pathname` is in `from`'s. */
export function localizedPath(pathname: string, from: string | undefined, to: string | undefined) {
	const rest = from ? pathname.slice(localePrefix(from).length) || '/' : pathname;
	return `${localePrefix(to)}${rest}`;
}
