/**
 * What the header's dropdowns (ThemeSelect, LanguageSelect) share: a `<details>` that opening
 * closes the others, and a click outside or Escape closes. A disclosure, not an ARIA menu:
 * its items are ordinary links and buttons that Tab reaches.
 */
export function closeOnLeave(host: HTMLElement): HTMLDetailsElement | null {
	const details = host.querySelector('details');
	if (!details) return null;

	details.addEventListener('toggle', () => {
		if (!details.open) return;
		document.querySelectorAll<HTMLDetailsElement>('details.cm-dropdown[open]').forEach((other) => {
			if (other !== details) other.open = false;
		});
	});

	document.addEventListener('click', (e) => {
		if (details.open && e.target instanceof Node && !host.contains(e.target)) {
			details.open = false;
		}
	});

	host.addEventListener('keydown', (e) => {
		if (e.key === 'Escape' && details.open) {
			details.open = false;
			details.querySelector('summary')?.focus();
		}
	});

	return details;
}
