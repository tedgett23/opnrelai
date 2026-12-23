// Turns a logged request and response into one conversation, whichever API they used.

type Json = any; // eslint-disable-line @typescript-eslint/no-explicit-any

export type Part =
	| { type: 'text'; text: string }
	| { type: 'reasoning'; text: string }
	| { type: 'call'; id: string; name: string; input: string }
	| { type: 'result'; id: string; text: string; failed: boolean }
	| { type: 'image'; src: string | null }
	| { type: 'other'; label: string; json: string };

export type Message = { role: string; parts: Part[]; isReply: boolean };
export type Tool = { name: string; description: string; schema: string };
export type Conversation = { messages: Message[]; tools: Tool[]; settings: [string, string][] };

const pretty = (v: Json) => JSON.stringify(v, null, 2);
const array = (v: Json): Json[] => (Array.isArray(v) ? v : []);

export function parse(text: string | null): Json {
	if (!text) return null;
	try {
		return JSON.parse(text);
	} catch {
		return null;
	}
}

/** Tool arguments arrive as JSON text or as an object. */
function readable(v: Json): string {
	if (typeof v !== 'string') return pretty(v ?? {});
	const parsed = parse(v);
	return parsed === null ? v : pretty(parsed);
}

/** Only pictures sent inline are shown. Loading a remote one would tell its host who is reading the log. */
function image(url: Json): Part {
	return { type: 'image', src: typeof url === 'string' && /^data:image\/(png|jpeg|gif|webp);base64,/.test(url) ? url : null };
}

function part(p: Json): Part[] {
	if (typeof p === 'string') return p ? [{ type: 'text', text: p }] : [];
	switch (p?.type) {
		case 'text':
		case 'input_text':
		case 'output_text':
			return p.text ? [{ type: 'text', text: p.text }] : [];
		case 'refusal':
			return [{ type: 'text', text: p.refusal ?? '' }];
		case 'thinking':
			return p.thinking ? [{ type: 'reasoning', text: p.thinking }] : [];
		case 'tool_use':
			return [{ type: 'call', id: p.id ?? '', name: p.name ?? '', input: readable(p.input) }];
		case 'tool_result':
			return [{ type: 'result', id: p.tool_use_id ?? '', text: flat(p.content), failed: p.is_error === true }];
		case 'image_url':
			return [image(p.image_url?.url)];
		case 'input_image':
			return [image(p.image_url)];
		case 'image':
			return [image(p.source?.type === 'base64' ? `data:${p.source.media_type};base64,${p.source.data}` : null)];
		default:
			return [{ type: 'other', label: String(p?.type ?? 'content'), json: pretty(p) }];
	}
}

const parts = (content: Json): Part[] => (Array.isArray(content) ? content.flatMap(part) : content == null ? [] : part(content));

function flat(content: Json): string {
	if (typeof content === 'string') return content;
	return parts(content)
		.map((p) => (p.type === 'text' ? p.text : p.type === 'image' ? '[image]' : pretty(p)))
		.join('\n');
}

function chatMessage(m: Json, isReply = false): Message {
	if (m.role === 'tool') {
		return { role: 'tool', isReply, parts: [{ type: 'result', id: m.tool_call_id ?? '', text: flat(m.content), failed: false }] };
	}
	const out: Part[] = [];
	const reasoning = m.reasoning_content ?? m.reasoning;
	if (typeof reasoning === 'string' && reasoning) out.push({ type: 'reasoning', text: reasoning });
	out.push(...parts(m.content));
	if (m.refusal) out.push({ type: 'text', text: m.refusal });
	for (const c of array(m.tool_calls)) {
		out.push({ type: 'call', id: c.id ?? '', name: c.function?.name ?? c.custom?.name ?? '', input: readable(c.function?.arguments ?? c.custom?.input) });
	}
	return { role: String(m.role ?? 'assistant'), parts: out, isReply };
}

/** The Responses API lists messages, reasoning and tool calls side by side. */
function responseItem(item: Json, isReply: boolean): Message {
	switch (item?.type) {
		case 'function_call':
			return { role: 'assistant', isReply, parts: [{ type: 'call', id: item.call_id ?? '', name: item.name ?? '', input: readable(item.arguments) }] };
		case 'function_call_output':
			return { role: 'tool', isReply, parts: [{ type: 'result', id: item.call_id ?? '', text: flat(item.output), failed: false }] };
		case 'reasoning': {
			const text = [...array(item.summary), ...array(item.content)].map((s) => s?.text ?? '').join('\n\n');
			return { role: 'assistant', isReply, parts: text ? [{ type: 'reasoning', text }] : [] };
		}
		default:
			if (item?.role) return { role: item.role, isReply, parts: parts(item.content) };
			return { role: 'assistant', isReply, parts: part(item) };
	}
}

function reply(res: Json): Message[] {
	if (!res) return [];
	if (Array.isArray(res.choices)) {
		return res.choices.map((c: Json) => (c.message ? chatMessage({ role: 'assistant', ...c.message }, true) : { role: 'assistant', isReply: true, parts: parts(c.text) }));
	}
	if (Array.isArray(res.output)) return res.output.map((i: Json) => responseItem(i, true));
	if (Array.isArray(res.content)) return [{ role: 'assistant', isReply: true, parts: parts(res.content) }];
	return [];
}

/** Why the model stopped, in the provider's words. */
export function stopReason(res: Json): string | null {
	const why = res?.choices?.[0]?.finish_reason ?? res?.stop_reason ?? res?.incomplete_details?.reason;
	return typeof why === 'string' ? why : null;
}

const HIDDEN = ['model', 'messages', 'input', 'prompt', 'system', 'instructions', 'tools', 'stream', 'stream_options', 'metadata', 'user'];

export function conversation(req: Json, res: Json): Conversation {
	const messages: Message[] = [];
	const system = req?.system ?? req?.instructions;
	if (system) messages.push({ role: 'system', isReply: false, parts: parts(system) });
	for (const m of array(req?.messages)) messages.push(chatMessage(m));
	if (typeof req?.input === 'string') messages.push({ role: 'user', isReply: false, parts: parts(req.input) });
	for (const i of array(req?.input)) messages.push(typeof i === 'string' ? { role: 'user', isReply: false, parts: parts(i) } : responseItem(i, false));
	if (req?.prompt !== undefined) messages.push({ role: 'user', isReply: false, parts: [{ type: 'text', text: flat(req.prompt) }] });
	messages.push(...reply(res));

	// Neighbours with the same role read as one turn.
	const merged: Message[] = [];
	for (const m of messages.filter((m) => m.parts.length)) {
		const last = merged.at(-1);
		if (last && last.role === m.role && last.isReply === m.isReply && m.role !== 'system') last.parts.push(...m.parts);
		else merged.push({ ...m, parts: [...m.parts] });
	}
	const tools = array(req?.tools).map((t) => {
		const f = t.function ?? t;
		return { name: f.name ?? t.type ?? 'tool', description: f.description ?? '', schema: pretty(f.parameters ?? f.input_schema ?? t) };
	});
	const settings = Object.entries(req ?? {})
		.filter(([k, v]) => !HIDDEN.includes(k) && v !== null)
		.map(([k, v]): [string, string] => [k, typeof v === 'object' ? JSON.stringify(v) : String(v)]);
	return { messages: merged, tools, settings };
}
