import { getImage } from 'astro:assets';
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import { locales } from './lib/locales.mjs';
import deDark from './assets/screenshots/preview-de-dark.png';
import enDark from './assets/screenshots/preview-en-dark.png';
import esDark from './assets/screenshots/preview-es-dark.png';
import frDark from './assets/screenshots/preview-fr-dark.png';
import jaDark from './assets/screenshots/preview-ja-dark.png';
import koDark from './assets/screenshots/preview-ko-dark.png';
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
	ko: koDark,
	es: esDark,
	fr: frDark,
	de: deDark,
};

/** Turn inline Markdown in a FAQ answer into plain text matching what the page renders. */
function markdownToPlainText(markdown: string): string {
	return markdown
		.replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
		.replace(/`([^`]+)`/g, '$1')
		.replace(/\*\*([^*]+)\*\*/g, '$1')
		.replace(/__([^_]+)__/g, '$1')
		.replace(/(^|\s)_([^_]+)_(?=\s|$|[.,!?;:])/g, '$1$2')
		.replace(/\s+/g, ' ')
		.trim();
}

/** Extract `## Question` + answer blocks from a FAQ page's Markdown body for `FAQPage` JSON-LD. */
function extractFaqEntities(body: string) {
	const entities: Array<{
		'@type': 'Question';
		name: string;
		acceptedAnswer: { '@type': 'Answer'; text: string };
	}> = [];
	let question: string | null = null;
	let answerLines: string[] = [];

	const flush = () => {
		if (!question) return;
		const text = markdownToPlainText(answerLines.join(' '));
		if (text) {
			entities.push({
				'@type': 'Question',
				name: markdownToPlainText(question),
				acceptedAnswer: { '@type': 'Answer', text },
			});
		}
		question = null;
		answerLines = [];
	};

	for (const line of body.split('\n')) {
		const heading = line.match(/^##\s+(.+?)\s*$/);
		if (heading) {
			flush();
			question = heading[1];
		} else if (question) {
			answerLines.push(line);
		}
	}
	flush();
	return entities;
}

/**
 * What every page adds to Starlight's head:
 * - The picture a link preview shows: the app in the page's language, cut from the top of
 *   the home page's screenshot to the 1.91:1 that X, Facebook and the chat apps crop to.
 * - A discovery link to `/llms.txt` for AI agents and answer engines.
 * - On a home page, its own title as the preview's title (Starlight's is the bare `title`),
 *   and `SoftwareApplication` / `SoftwareSourceCode` structured data.
 * - On documentation pages (excluding 404), `BreadcrumbList` plus `FAQPage` (on FAQ) or
 *   `TechArticle` (on install and guide pages).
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
		{
			tag: 'link',
			attrs: { rel: 'alternate', type: 'text/plain', href: '/llms.txt', title: 'LLMs.txt' },
		},
		{ tag: 'meta', attrs: { property: 'og:image', content: imageUrl } },
		{ tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
		{ tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
		{ tag: 'meta', attrs: { name: 'twitter:image', content: imageUrl } },
	);

	// 404 also uses the `splash` template; never emit structured data on it.
	if (route.id === '404' || context.url.pathname.startsWith('/404')) return;

	const pushJsonLd = (data: Record<string, unknown>) => {
		route.head.push({
			tag: 'script',
			attrs: { type: 'application/ld+json' },
			content: JSON.stringify(data),
		});
	};

	const localeRoot = route.locale ? `/${route.locale}/` : '/';
	const home = new URL(localeRoot, context.site).href;

	if (HOMES.has(context.url.pathname)) {
		const title = route.head.find((entry) => entry.tag === 'title')?.content;
		for (const entry of route.head) {
			if (entry.tag !== 'meta') continue;
			if (entry.attrs?.property === 'og:title' && title) entry.attrs.content = title;
			if (entry.attrs?.property === 'og:type') entry.attrs.content = 'website';
		}
		const featureList = route.entry.data.landing?.features.items.map(
			(item) => `${item.title}: ${item.body}`,
		);
		const app: Record<string, unknown> = {
			'@context': 'https://schema.org',
			'@type': ['SoftwareApplication', 'SoftwareSourceCode'],
			name: 'catmail',
			alternateName: 'cat-mail',
			description: route.entry.data.description,
			url: home,
			downloadUrl: new URL('download/', home).href,
			softwareHelp: new URL('guides/getting-started/', home).href,
			releaseNotes: `${REPOSITORY}/releases`,
			image: imageUrl,
			screenshot: imageUrl,
			inLanguage: route.lang,
			applicationCategory: 'CommunicationApplication',
			operatingSystem: 'Linux, macOS, Windows',
			programmingLanguage: 'Rust',
			codeRepository: REPOSITORY,
			isAccessibleForFree: true,
			...(featureList?.length ? { featureList } : {}),
			offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD' },
			license: [`${REPOSITORY}/blob/main/LICENSE-MIT`, `${REPOSITORY}/blob/main/LICENSE-APACHE`],
			sameAs: [REPOSITORY],
		};
		pushJsonLd(app);
		return;
	}

	const pageUrl = new URL(context.url.pathname, context.site).href;
	pushJsonLd({
		'@context': 'https://schema.org',
		'@type': 'BreadcrumbList',
		itemListElement: [
			{ '@type': 'ListItem', position: 1, name: 'catmail', item: home },
			{ '@type': 'ListItem', position: 2, name: route.entry.data.title, item: pageUrl },
		],
	});

	if (context.url.pathname.endsWith('/guides/faq/')) {
		const mainEntity = extractFaqEntities(route.entry.body ?? '');
		if (mainEntity.length > 0) {
			pushJsonLd({
				'@context': 'https://schema.org',
				'@type': 'FAQPage',
				inLanguage: route.lang,
				url: pageUrl,
				mainEntity,
			});
		}
		return;
	}

	const pathInLocale = context.url.pathname.slice(localeRoot.length);
	if (pathInLocale.startsWith('guides/') || pathInLocale.startsWith('install/')) {
		pushJsonLd({
			'@context': 'https://schema.org',
			'@type': 'TechArticle',
			headline: route.entry.data.title,
			description: route.entry.data.description,
			url: pageUrl,
			inLanguage: route.lang,
			image: imageUrl,
			isPartOf: { '@type': 'WebSite', name: 'catmail', url: home },
			about: { '@type': 'SoftwareApplication', name: 'catmail', url: home },
		});
	}
});
