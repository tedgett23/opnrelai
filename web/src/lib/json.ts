// Lays out JSON for reading. Works on the text itself, so long numbers keep every digit.

export type Token = { kind: 'key' | 'string' | 'number' | 'word' | 'mark'; text: string };
export type Line = { depth: number; tokens: Token[] };

const TOKEN = /"[^"\\]*(?:\\.[^"\\]*)*"|-?\d[\d.eE+-]*|true|false|null|[{}[\],:]/g;
/** Colouring more than this would make the page slow. */
const LIMIT = 200_000;

/** Null for text that is not a JSON object or list. */
export function lines(text: string): Line[] | null {
	if (!/^\s*[{[]/.test(text)) return null;
	try {
		JSON.parse(text);
	} catch {
		return null;
	}
	if (text.length > LIMIT) return null;
	const found = text.match(TOKEN) ?? [];
	let line: Line = { depth: 0, tokens: [] };
	const out = [line];
	const wrap = (depth: number) => out.push((line = { depth, tokens: [] }));
	for (let i = 0; i < found.length; i++) {
		const t = found[i], next = found[i + 1];
		if (t === '{' || t === '[') {
			if (next === '}' || next === ']') {
				line.tokens.push({ kind: 'mark', text: t + next });
				i++;
			} else {
				line.tokens.push({ kind: 'mark', text: t });
				wrap(line.depth + 1);
			}
		} else if (t === '}' || t === ']') {
			wrap(line.depth - 1);
			line.tokens.push({ kind: 'mark', text: t });
		} else if (t === ',') {
			line.tokens.push({ kind: 'mark', text: t });
			wrap(line.depth);
		} else if (t === ':') line.tokens.push({ kind: 'mark', text: ': ' });
		else line.tokens.push({ kind: t[0] === '"' ? (next === ':' ? 'key' : 'string') : /^[tfn]/.test(t) ? 'word' : 'number', text: t });
	}
	return out;
}

export const plain = (list: Line[]) => list.map((l) => '  '.repeat(l.depth) + l.tokens.map((t) => t.text).join('')).join('\n');
