import { defineCollection } from 'astro:content';
import { z } from 'astro/zod';
import { docsLoader, i18nLoader } from '@astrojs/starlight/loaders';
import { docsSchema, i18nSchema } from '@astrojs/starlight/schema';

// The home page's copy, under `landing` in each language's index.mdx, so every language's
// text lives in its own page and a missing field fails the build.
const landing = z.object({
	eyebrow: z.string(),
	highlights: z.array(z.string()),
	features: z.object({
		kicker: z.string(),
		title: z.string(),
		items: z.array(
			z.object({
				icon: z.enum(['native', 'local', 'privacy', 'accounts', 'cli', 'mcp']),
				title: z.string(),
				body: z.string(),
			}),
		),
	}),
	modes: z.object({
		kicker: z.string(),
		title: z.string(),
		description: z.string(),
		cli: z.object({ title: z.string(), body: z.string() }),
		mcp: z.object({
			title: z.string(),
			body: z.string(),
			badge: z.string(),
			rows: z.array(z.object({ label: z.string(), value: z.string() })),
		}),
	}),
	get: z.object({
		title: z.string(),
		description: z.string(),
		platforms: z.array(z.object({ name: z.string(), detail: z.string(), link: z.string() })),
		primary: z.object({ text: z.string(), link: z.string() }),
		secondary: z.object({ text: z.string(), link: z.string() }),
	}),
});

// The download page's cards, under `downloads` in each language's download.mdx.
const downloads = z.object({
	intro: z.string(),
	releases: z.string(),
	fromReleases: z.string(),
	platforms: z.array(
		z.object({
			id: z.enum(['linux', 'macos', 'windows']),
			name: z.string(),
			badge: z.string(),
			summary: z.string(),
			command: z.string().optional(),
			file: z.string().optional(),
			cli: z.object({ label: z.string(), file: z.string() }),
			guide: z.object({ text: z.string(), link: z.string() }),
		}),
	),
});

// The site's own interface strings, beside Starlight's, in src/content/i18n/<lang>.json.
const ui = z.object({
	'cm.nav.primary': z.string(),
	'cm.nav.quick': z.string(),
	'cm.nav.download': z.string(),
	'cm.nav.guides': z.string(),
	'cm.nav.privacy': z.string(),
	'cm.hero.highlights': z.string(),
	'cm.copy': z.string(),
	'cm.copied': z.string(),
	'cm.footer.tagline': z.string(),
	'cm.footer.license': z.string(),
	'cm.footer.get': z.string(),
	'cm.footer.guides': z.string(),
	'cm.footer.project': z.string(),
	'cm.footer.download': z.string(),
	'cm.footer.gettingStarted': z.string(),
	'cm.footer.shortcuts': z.string(),
	'cm.footer.dataLocations': z.string(),
	'cm.footer.privacy': z.string(),
	'cm.footer.terms': z.string(),
	'cm.footer.releases': z.string(),
	'cm.preview.alt': z.string(),
});

export const collections = {
	docs: defineCollection({
		loader: docsLoader(),
		schema: docsSchema({
			extend: z.object({ landing: landing.optional(), downloads: downloads.optional() }),
		}),
	}),
	i18n: defineCollection({ loader: i18nLoader(), schema: i18nSchema({ extend: ui.partial() }) }),
};
