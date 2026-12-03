// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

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
				Pagination: './src/components/Pagination.astro',
				ThemeSelect: './src/components/ThemeSelect.astro',
				LanguageSelect: './src/components/LanguageSelect.astro',
			},
			// English at the root, translations under /zh-cn/, /zh-tw/, /ja/: Google's reviewers
			// read the English home page and privacy policy.
			locales: {
				root: { label: 'English', lang: 'en' },
				'zh-cn': { label: '简体中文', lang: 'zh-CN' },
				'zh-tw': { label: '繁體中文', lang: 'zh-TW' },
				ja: { label: '日本語', lang: 'ja' },
			},
			// Slugs and directories, so each language gets its own pages and titles.
			sidebar: [
				{ slug: 'download' },
				{
					label: 'Install',
					translations: { 'zh-CN': '安装', 'zh-TW': '安裝', ja: 'インストール' },
					items: [{ autogenerate: { directory: 'install' } }],
				},
				{
					label: 'Guides',
					translations: { 'zh-CN': '使用指南', 'zh-TW': '使用指南', ja: 'ガイド' },
					items: [{ autogenerate: { directory: 'guides' } }],
				},
				{ slug: 'privacy' },
				{ slug: 'terms' },
			],
			customCss: ['./src/styles/theme.css'],
		}),
	],
});
