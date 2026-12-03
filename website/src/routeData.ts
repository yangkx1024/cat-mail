import { getImage } from 'astro:assets';
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import { locales } from './lib/locales.mjs';
import enDark from './assets/screenshots/preview-en-dark.png';
import jaDark from './assets/screenshots/preview-ja-dark.png';
import zhCnDark from './assets/screenshots/preview-zh-dark.png';
import zhTwDark from './assets/screenshots/preview-zh-tw-dark.png';

const REPOSITORY = 'https://github.com/yangkx1024/cat-mail';

/** The home pages' paths, one per language (`/`, `/zh-cn/`…). */
const HOMES = new Set(Object.keys(locales).map((key) => (key === 'root' ? '/' : `/${key}/`)));

/** Each language's screenshot, the one its home page shows. */
const previews: Record<string, ImageMetadata> = {
	en: enDark,
	'zh-CN': zhCnDark,
	'zh-TW': zhTwDark,
	ja: jaDark,
};

/**
 * What every page adds to Starlight's head:
 * - The picture a link preview shows: the app in the page's language, cut from the top of
 *   the home page's screenshot to the 1.91:1 that X, Facebook and the chat apps crop to.
 * - On a home page, its own title as the preview's title (Starlight's is the bare
 *   `title`), and what search engines read as the app's description: a
 *   `SoftwareApplication`.
 */
export const onRequest = defineRouteMiddleware(async (context) => {
	const route = context.locals.starlightRoute;
	const image = await getImage({
		src: previews[route.lang] ?? enDark,
		width: 1200,
		height: 630,
		fit: 'cover',
		position: 'top',
		format: 'png',
	});
	const imageUrl = new URL(image.src, context.site).href;
	route.head.push(
		{ tag: 'meta', attrs: { property: 'og:image', content: imageUrl } },
		{ tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
		{ tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
		{ tag: 'meta', attrs: { name: 'twitter:image', content: imageUrl } },
	);

	if (!HOMES.has(context.url.pathname)) return;
	const title = route.head.find((entry) => entry.tag === 'title')?.content;
	for (const entry of route.head) {
		if (entry.tag !== 'meta') continue;
		if (entry.attrs?.property === 'og:title' && title) entry.attrs.content = title;
		if (entry.attrs?.property === 'og:type') entry.attrs.content = 'website';
	}
	const home = new URL(context.url.pathname, context.site).href;
	const app = {
		'@context': 'https://schema.org',
		'@type': 'SoftwareApplication',
		name: 'catmail',
		description: route.entry.data.description,
		url: home,
		downloadUrl: new URL('download/', home).href,
		image: imageUrl,
		inLanguage: route.lang,
		applicationCategory: 'CommunicationApplication',
		operatingSystem: 'Linux, macOS, Windows',
		offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD' },
		license: [`${REPOSITORY}/blob/main/LICENSE-MIT`, `${REPOSITORY}/blob/main/LICENSE-APACHE`],
		sameAs: [REPOSITORY],
	};
	route.head.push({
		tag: 'script',
		attrs: { type: 'application/ld+json' },
		content: JSON.stringify(app),
	});
});
