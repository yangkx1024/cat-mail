import type { APIRoute } from 'astro';
import { buildLlmsTxt } from '../lib/llms';

export const GET: APIRoute = async ({ site }) => {
	const body = await buildLlmsTxt(site ?? new URL('https://catmail.yangkx.net'));
	return new Response(body, {
		headers: { 'Content-Type': 'text/plain; charset=utf-8' },
	});
};
