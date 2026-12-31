import { getCollection, type CollectionEntry } from 'astro:content';
import { locales } from './locales.mjs';

type DocEntry = CollectionEntry<'docs'>;

const REPOSITORY = 'https://github.com/yangkx1024/cat-mail';
const NON_ROOT_LOCALES = Object.keys(locales).filter((key) => key !== 'root');

/** Normalize a Starlight docs entry id to a site-relative slug (empty string for the home page). */
function entrySlug(id: string): string {
	return id.replace(/(?:^|\/)index$/, '').replace(/^\/+|\/+$/g, '');
}

/** Canonical absolute URL for a docs entry. */
function entryUrl(site: URL, id: string): string {
	const slug = entrySlug(id);
	return slug ? new URL(`${slug}/`, site).href : new URL('/', site).href;
}

/** True when the entry belongs to the root (English) locale. */
function isEnglishEntry(entry: DocEntry): boolean {
	const slug = entrySlug(entry.id);
	return !NON_ROOT_LOCALES.some((prefix) => slug === prefix || slug.startsWith(`${prefix}/`));
}

function sidebarOrder(entry: DocEntry): number {
	return entry.data.sidebar?.order ?? Number.MAX_SAFE_INTEGER;
}

function byOrderThenId(a: DocEntry, b: DocEntry): number {
	return sidebarOrder(a) - sidebarOrder(b) || a.id.localeCompare(b.id);
}

/** Rewrite site-relative Markdown links (`](/...)`) to absolute URLs so LLMs get canonical links. */
function absolutizeLinks(markdown: string, site: URL): string {
	const origin = site.origin;
	return markdown.replace(/\]\(\/(?!\/)([^)]*)\)/g, `](${origin}/$1)`);
}

/**
 * Turn Starlight/MDX body text into clean plain Markdown:
 * - Drop MDX imports and self-closing component tags (`<Landing />`, `<DownloadCards />`).
 * - Convert `:::note` / `:::tip` / `:::caution` / `:::danger` fences into Markdown labels.
 * - Absolutize site-relative links.
 */
function cleanMarkdownBody(body: string, site: URL): string {
	const lines = body.split('\n');
	const out: string[] = [];
	let inCodeFence = false;

	for (const line of lines) {
		if (/^\s*```/.test(line)) {
			inCodeFence = !inCodeFence;
			out.push(line);
			continue;
		}
		if (inCodeFence) {
			out.push(line);
			continue;
		}
		if (/^\s*import\s+.+\s+from\s+['"].+['"];?\s*$/.test(line)) continue;
		if (/^\s*<[A-Z][A-Za-z0-9]*\b[^>]*\/>\s*$/.test(line)) continue;

		const admonition = line.match(/^:::([a-z]+)(?:\[([^\]]+)\])?\s*$/i);
		if (admonition) {
			const label = admonition[2] ?? admonition[1][0].toUpperCase() + admonition[1].slice(1);
			out.push(`**${label}:**`);
			continue;
		}
		if (/^:::\s*$/.test(line)) continue;

		// Demote body headings by one level so each document sits cleanly under its `## <Title>`.
		const heading = line.match(/^(#{1,5})(\s+.+)$/);
		if (heading) {
			out.push(`#${heading[1]}${heading[2]}`);
			continue;
		}

		out.push(line);
	}

	return absolutizeLinks(out.join('\n').replace(/\n{3,}/g, '\n\n').trim(), site);
}

/** Render the home page's structured `landing` frontmatter as plain Markdown for `llms-full.txt`. */
function renderHomeMarkdown(entry: DocEntry, site: URL): string {
	const { hero, landing } = entry.data;
	const sections: string[] = [];

	if (hero?.tagline) sections.push(hero.tagline);
	if (landing) {
		sections.push(`Highlights: ${landing.highlights.join(' · ')}`);
		sections.push(
			`### ${landing.features.title}\n\n` +
				landing.features.items.map((item) => `- **${item.title}**: ${item.body}`).join('\n'),
		);
		const mcpRows = landing.modes.mcp.rows
			.map((row) => `- ${row.label}: ${row.value}`)
			.join('\n');
		sections.push(
			`### ${landing.modes.title}\n\n${landing.modes.description}\n\n` +
				`- **${landing.modes.cli.title}**: ${landing.modes.cli.body}\n` +
				`- **${landing.modes.mcp.title}**: ${landing.modes.mcp.body}\n\n${mcpRows}`,
		);
		sections.push(
			`### ${landing.get.title}\n\n${landing.get.description}\n\n` +
				landing.get.platforms
					.map((p) => `- **${p.name}** (${p.detail}): ${new URL(p.link, site).href}`)
					.join('\n'),
		);
	}

	return sections.join('\n\n');
}

/** Render the download page's structured `downloads` frontmatter as plain Markdown for `llms-full.txt`. */
function renderDownloadMarkdown(entry: DocEntry, site: URL): string {
	const { downloads } = entry.data;
	const parts: string[] = [];

	if (downloads) {
		parts.push(downloads.intro);
		parts.push(`GitHub Releases: ${REPOSITORY}/releases/latest`);
		for (const p of downloads.platforms) {
			const lines = [`### ${p.name} (${p.badge})`, '', p.summary];
			if (p.command) lines.push('', '```sh', p.command, '```');
			if (p.file) lines.push('', `Installer / package: \`${p.file}\``);
			lines.push(`- ${p.cli.label}\`${p.cli.file}\``);
			lines.push(`- ${p.guide.text}: ${new URL(p.guide.link, site).href}`);
			parts.push(lines.join('\n'));
		}
	}

	const cleanedBody = cleanMarkdownBody(entry.body ?? '', site);
	if (cleanedBody) parts.push(cleanedBody);
	return parts.join('\n\n');
}

interface EnglishDocs {
	home?: DocEntry;
	download?: DocEntry;
	install: DocEntry[];
	guides: DocEntry[];
	legal: DocEntry[];
}

async function loadEnglishDocs(): Promise<EnglishDocs> {
	const all = await getCollection('docs');
	const english = all.filter(isEnglishEntry);

	const home = english.find((e) => entrySlug(e.id) === '');
	const download = english.find((e) => entrySlug(e.id) === 'download');
	const install = english
		.filter((e) => entrySlug(e.id).startsWith('install/'))
		.sort(byOrderThenId);
	const guides = english
		.filter((e) => entrySlug(e.id).startsWith('guides/'))
		.sort(byOrderThenId);
	const legal = ['privacy', 'terms']
		.map((slug) => english.find((e) => entrySlug(e.id) === slug))
		.filter((e): e is DocEntry => Boolean(e));

	return { home, download, install, guides, legal };
}

function formatLinkItem(entry: DocEntry, site: URL): string {
	const url = entryUrl(site, entry.id);
	const desc = entry.data.description?.trim();
	return desc ? `- [${entry.data.title}](${url}): ${desc}` : `- [${entry.data.title}](${url})`;
}

/** Build the concise `/llms.txt` index following the llms.txt convention. */
export async function buildLlmsTxt(site: URL): Promise<string> {
	const docs = await loadEnglishDocs();
	const lines: string[] = [
		'# catmail',
		'',
		'> catmail is an open-source, local-first, cross-platform email client written in Rust for Linux, macOS, and Windows. It provides a native desktop app without Electron (GTK 4 on Linux, AppKit on macOS, Win32 on Windows), a full-featured CLI (`catmail`) with JSON output, and a built-in local Model Context Protocol (MCP) server (`catmail serve` or hosted in the app) for AI agents such as Claude Code, Codex, and Cursor. Note: catmail is independent open-source software (https://catmail.yangkx.net/) and is unrelated to university student webmail portals.',
		'',
		'Key facts:',
		'- Written in Rust; native UI toolkits (no Electron, no bundled browser engine); system WebView for sanitized message bodies',
		'- Local-first SQLite storage with offline reading, organizing, and full-text search (including CJK)',
		'- Manage many email accounts together: standard IMAP/SMTP with password or app password, plus OAuth 2.0 for Google (Gmail / Google Workspace) and Microsoft (Outlook.com / Microsoft 365); native Gmail labels',
		'- Unified Folders combining inboxes, standard folders, custom folders, and Gmail labels across accounts, plus conversation threading with quote folding, optional always-visible three-pane layout, reusable message templates, editing server-side drafts, local filtering rules, and sender blocking',
		'- Brings traditional IMAP/SMTP, Gmail, and Outlook email into the AI era via a built-in local MCP server on `127.0.0.1` (off by default) with per-token account scoping, 5 permission tiers (`read`, `organize`, `draft`, `send`, `send_unasked`), and confirmation before sending by default',
		'- Privacy-first: no catmail servers, no telemetry, no remote images or scripts in mail by default, passwords kept in the OS keyring',
		`- License: dual-licensed under MIT or Apache-2.0`,
		`- Source code: ${REPOSITORY}`,
		`- Full plain-text documentation: ${new URL('/llms-full.txt', site).href}`,
		'',
	];

	if (docs.download || docs.install.length > 0) {
		lines.push('## Download and Install', '');
		if (docs.download) lines.push(formatLinkItem(docs.download, site));
		for (const entry of docs.install) lines.push(formatLinkItem(entry, site));
		lines.push('');
	}

	if (docs.guides.length > 0) {
		lines.push('## Guides', '');
		for (const entry of docs.guides) lines.push(formatLinkItem(entry, site));
		lines.push('');
	}

	if (docs.legal.length > 0) {
		lines.push('## Policies', '');
		for (const entry of docs.legal) lines.push(formatLinkItem(entry, site));
		lines.push('');
	}

	lines.push('## Localized Sites', '');
	for (const [key, { label }] of Object.entries(locales)) {
		const url = key === 'root' ? new URL('/', site).href : new URL(`/${key}/`, site).href;
		lines.push(`- [${label}](${url})`);
	}
	lines.push('');

	return lines.join('\n');
}

/** Build the complete `/llms-full.txt` Markdown bundle of all English documentation. */
export async function buildLlmsFullTxt(site: URL): Promise<string> {
	const docs = await loadEnglishDocs();
	const parts: string[] = [
		'# catmail — Complete Documentation',
		'',
		'> Open-source, local-first, cross-platform email client written in Rust for Linux, macOS, and Windows, with native desktop UI (non-Electron), CLI, and local MCP server for AI agents.',
		`> Canonical site: ${new URL('/', site).href}`,
		`> Repository: ${REPOSITORY}`,
		`> Index: ${new URL('/llms.txt', site).href}`,
		'',
	];

	if (docs.home) {
		parts.push(`## Overview\n\nSource: ${entryUrl(site, docs.home.id)}\n\n${renderHomeMarkdown(docs.home, site)}`);
	}

	if (docs.download) {
		parts.push(
			`## ${docs.download.data.title}\n\nSource: ${entryUrl(site, docs.download.id)}\n\n${renderDownloadMarkdown(docs.download, site)}`,
		);
	}

	for (const entry of [...docs.install, ...docs.guides, ...docs.legal]) {
		const body = cleanMarkdownBody(entry.body ?? '', site);
		parts.push(`## ${entry.data.title}\n\nSource: ${entryUrl(site, entry.id)}\n\n${body}`);
	}

	return `${parts.join('\n\n---\n\n')}\n`;
}
