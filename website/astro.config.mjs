// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { locales } from './src/lib/locales.mjs';

/**
 * A code theme in the page's colors that leaves the code itself uncolored.
 * @param {'dark' | 'light'} type
 * @param {string} background
 * @param {string} foreground
 * @param {string} border
 */
function codeTheme(type, background, foreground, border) {
	return {
		name: `catmail-${type}`,
		type,
		colors: {
			'editor.background': background,
			'editor.foreground': foreground,
			'titleBar.border': border,
		},
		tokenColors: [],
	};
}

export default defineConfig({
	// The site's own address: canonical links and the sitemap use it.
	site: 'https://catmail.yangkx.net',
	// The app icons are read from catmail-frontend, outside the site's root.
	vite: { server: { fs: { allow: ['..'] } } },
	integrations: [
		starlight({
			title: 'catmail',
			description: 'Fast, private email for Linux, macOS and Windows.',
			logo: {
				light: '../crates/catmail-frontend/assets/app-icon/catmail-light.svg',
				dark: '../crates/catmail-frontend/assets/app-icon/catmail-dark.svg',
			},
			social: [
				{ icon: 'github', label: 'GitHub', href: 'https://github.com/yangkx1024/cat-mail' },
			],
			editLink: { baseUrl: 'https://github.com/yangkx1024/cat-mail/edit/main/website/' },
			components: {
				Header: './src/components/Header.astro',
				Hero: './src/components/Hero.astro',
				Footer: './src/components/Footer.astro',
				ThemeSelect: './src/components/ThemeSelect.astro',
				LanguageSelect: './src/components/LanguageSelect.astro',
			},
			locales,
			// Slugs and directories, so each language gets its own pages and titles.
			sidebar: [
				{ slug: 'download' },
				{
					label: 'Install',
					translations: {
						'zh-CN': '安装',
						'zh-TW': '安裝',
						ja: 'インストール',
						ko: '설치',
						es: 'Instalación',
						fr: 'Installation',
						de: 'Installation',
					},
					items: [{ autogenerate: { directory: 'install' } }],
				},
				{
					label: 'Guides',
					translations: {
						'zh-CN': '使用指南',
						'zh-TW': '使用指南',
						ja: 'ガイド',
						ko: '가이드',
						es: 'Guías',
						fr: 'Guides',
						de: 'Anleitungen',
					},
					items: [{ autogenerate: { directory: 'guides' } }],
				},
				{ slug: 'privacy' },
				{ slug: 'terms' },
			],
			// Code blocks look like the download page's command: a flat box in the page's own
			// colors (`--cm-surface-subtle`, `--sl-color-white` and `--cm-border` in theme.css),
			// no terminal window around a one-line command, no syntax colors, long lines wrapped.
			// The copy button's look is in theme.css.
			expressiveCode: {
				themes: [
					codeTheme('dark', '#141b19', '#f4efe8', '#283531'),
					codeTheme('light', '#f3ede3', '#1b2421', '#e4dbcd'),
				],
				useStarlightUiThemeColors: false,
				defaultProps: { frame: 'none', wrap: true },
				styleOverrides: {
					borderRadius: '8px',
					codeFontSize: '0.8rem',
					codeLineHeight: '1.5',
					codePaddingBlock: '0.65rem',
					codePaddingInline: '0.85rem',
					frames: { frameBoxShadowCssValue: 'none' },
				},
			},
			// Pages are short: no "On this page" column beside them.
			tableOfContents: false,
			// The link previews' picture and the home pages' title and structured data.
			routeMiddleware: './src/routeData.ts',
			customCss: ['./src/styles/theme.css'],
		}),
	],
});
