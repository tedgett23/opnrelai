const NAME = 'opnrelai_notice=';

/** What the server had to say when it sent the browser here, once. */
export function takeNotice(): string {
	const found = document.cookie.split('; ').find((c) => c.startsWith(NAME));
	if (!found) return '';
	document.cookie = `${NAME}; Path=/; Max-Age=0`;
	return new URLSearchParams(`m=${found.slice(NAME.length)}`).get('m') ?? '';
}
