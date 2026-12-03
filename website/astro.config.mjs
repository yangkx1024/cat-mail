// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
	// The site's own address: canonical links and the sitemap use it.
	site: 'https://catmail.yangkx.net',
	// The app icon is read from catmail-frontend, outside the site's root.
	vite: { server: { fs: { allow: ['..'] } } },
	integrations: [
		starlight({
			title: 'catmail',
			description: 'A fast, local-first email client for Linux, macOS and Windows.',
			logo: { src: '../crates/catmail-frontend/assets/app-icon/catmail.svg' },
			social: [
				{ icon: 'github', label: 'GitHub', href: 'https://github.com/yangkx1024/cat-mail' },
			],
			editLink: { baseUrl: 'https://github.com/yangkx1024/cat-mail/edit/main/website/' },
			// English at the root, Chinese under /zh-cn/: Google's reviewers read the English
			// home page and privacy policy.
			locales: {
				root: { label: 'English', lang: 'en' },
				'zh-cn': { label: '简体中文', lang: 'zh-CN' },
			},
			// Slugs and directories, so each language gets its own pages and titles.
			sidebar: [
				{ slug: 'download' },
				{
					label: 'Install',
					translations: { 'zh-CN': '安装' },
					items: [{ autogenerate: { directory: 'install' } }],
				},
				{
					label: 'Guides',
					translations: { 'zh-CN': '使用指南' },
					items: [{ autogenerate: { directory: 'guides' } }],
				},
				{ slug: 'privacy' },
			],
			customCss: ['./src/styles/theme.css'],
		}),
	],
});
