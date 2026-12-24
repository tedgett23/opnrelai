import { error, isHttpError } from '@sveltejs/kit';

export type User = { id: string; email: string; name: string; is_admin: boolean };
export type Perm = 'keys' | 'people' | 'limits' | 'logs' | 'content' | 'settings' | 'audit' | 'services';
/** `teams` are those the person belongs to, and whether they run them. */
export type OrgRef = { id: string; name: string; member: boolean; permissions: Perm[]; teams: Record<string, boolean> };
export type Status = {
	setup_done: boolean;
	user: User | null;
	version: string;
	/** What the sign-in page offers besides a password. */
	sso?: { id: string; name: string }[];
	orgs?: OrgRef[];
};
export type Limit = {
	metric: 'cost' | 'tokens' | 'requests' | 'tool_calls';
	period: 'minute' | 'hour' | 'day' | 'week' | 'month';
	/** Billionths of a dollar for cost. */
	amount: number;
	strict: boolean;
	/** Of a team: each person in it gets this much. `used` is then the most anyone used. */
	per_person: boolean;
	used: number;
};
/** Null models or tools means no restriction. */
export type Access = { models: string[] | null; tools: string[] | null };
export type Policy = Access & { id: string; name: string; is_default: boolean; teams: { id: string; name: string }[] };
/** What there is to allow. Models are `provider/model`, and tools `server/tool`, which `about` describes. */
export type Choices = { routes: string[]; providers: string[]; models: string[]; servers: string[]; tools: string[]; about: Record<string, string> };
export type Org = { id: string; name: string; limits: Limit[]; people: number; teams: number; cost_nanos: number };
/** Without a policy, a team has the default one. */
export type Team = { id: string; name: string; policy_id: string | null; policy: string | null; limits: Limit[]; keys: number; members: { user_id: string; name: string; role: Role; /** How many personal keys of theirs the team pays for. */ keys: number; sso: string | null }[] };
export type Role = 'admin' | 'member';
export type Person = {
	user_id: string;
	limits: Limit[];
	/** What they used of limits that their teams set for each person. */
	shares: (Limit & { team: string })[];
	email: string;
	name: string;
	disabled: boolean;
	pending: boolean;
	/** The sign-in connection that gave them this place. */
	sso: string | null;
	role: Role;
	role_id: string | null;
	role_name: string | null;
	teams: string[];
};
export type Account = { id: string; email: string; name: string; is_admin: boolean; disabled: boolean; pending: boolean; orgs: string[]; sso: string[]; /** What made them a global admin, if not a person. */ admin_sso: string | null };
export type OwnAccount = { has_password: boolean; sso: { id: string; name: string; linked: boolean }[] };
/** Without an organization, a rule makes global admins. */
export type SsoRule = { group_name: string; org_id: string | null; team_id: string | null; role: Role; role_id: string | null; team_from_group: boolean };
export type Sso = {
	id: string;
	name: string;
	issuer: string;
	client_id: string;
	has_secret: boolean;
	scopes: string;
	groups_claim: string;
	domains: string[];
	trust_email: boolean;
	enabled: boolean;
	has_sample: boolean;
	rules: SsoRule[];
	people: number;
};
/** An organization with its teams. */
export type Place = { id: string; name: string; teams: { id: string; name: string }[] };
export type SsoSettings = { connections: Sso[]; orgs: Place[] };
/** What a set of rules would do for someone. */
export type SsoResult = {
	groups: string[];
	/** Whether the claim was there at all. */
	found: boolean;
	places: { install: boolean; orgs: { org_id: string; role: Role; role_id: string | null }[]; teams: { org_id: string; team_id: string; role: Role }[]; new_teams: { org_id: string; name: string; role: Role }[] };
	problems: string[];
};
export type CustomRole = { id: string; name: string; permissions: Perm[]; people: number };
export type AuditEntry = { id: string; ts: string; actor: string; action: string; target: string; details: Record<string, unknown>; install: boolean };
export type Kind =
	| 'openai' | 'anthropic' | 'gemini' | 'azure' | 'bedrock' | 'openrouter' | 'groq' | 'mistral'
	| 'deepseek' | 'xai' | 'together' | 'fireworks' | 'deepinfra' | 'cerebras' | 'ollama' | 'custom';
/** Which organizations have something. */
export type UsedBy = { everyone: boolean; orgs: string[] };
/** Something that is given out: `owner_id` is the organization that added it, null for a global admin. */
type Shared = { used_by: UsedBy; owner_id: string | null; can_edit: boolean };
export type Provider = Shared & {
	id: string;
	name: string;
	kind: Kind;
	base_url: string;
	enabled: boolean;
	forward_headers: string[];
	/** Named by hand. Empty when the provider is asked. */
	models: string[];
	keys: { id: string; hint: string; weight: number }[];
	model_count: number;
	example_model: string | null;
	created_at: string;
};
/** USD per million tokens. */
export type Price = {
	input: number;
	output: number;
	cache_read?: number;
	cache_write?: number;
	cache_write_1h?: number;
	long?: Price & { above: number };
};
export type Model = { model: string; price: Price | null; source: 'custom' | 'provider' | 'list' | null; first: boolean };
export type Target = { provider_id: string; model: string; tier: number; weight: number };
export type Route = Shared & { id: string; name: string; targets: Target[] };
export type Settings = { log_content: boolean; log_headers: boolean; show_keys: boolean; log_retention_days: number };
export type Log = {
	id: string;
	/** The code mode script this was a part of. */
	parent_id: string | null;
	ts: string;
	key_id: string;
	key_name: string;
	api: string;
	requested_model: string;
	provider: string | null;
	model: string | null;
	status: number;
	error: string | null;
	streamed: boolean;
	latency_ms: number;
	ttft_ms: number | null;
	input_tokens: number | null;
	cache_read_tokens: number | null;
	cache_write_tokens: number | null;
	output_tokens: number | null;
	reasoning_tokens: number | null;
	cost_nanos: number | null;
	attempts: { provider: string; model: string; status: number | null; error: string | null; ms: number }[];
	has_content: boolean;
	/** The start of what was asked. Only in lists. */
	preview: string | null;
};
export type LogDetail = Log & {
	headers: string | null;
	request: string | null;
	response: string | null;
	team: string | null;
	person: string | null;
	hidden: boolean;
	/** What a script called. */
	calls: Log[];
};
export type McpAuth = 'none' | 'headers' | 'shared' | 'personal';
export type McpServer = Shared & {
	id: string;
	name: string;
	url: string;
	auth: McpAuth;
	header_names: string[];
	client_id: string | null;
	has_client_secret: boolean;
	enabled: boolean;
	code_mode: boolean;
	forward_headers: string[];
	/** Null until it has been reached. */
	version: string | null;
	tool_count: number;
	disabled_count: number;
	error: string | null;
	/** Accounts that work. */
	connected: number;
};
export type McpTool = {
	name: string;
	title: string | null;
	description: string;
	hints: { readOnlyHint?: boolean; destructiveHint?: boolean } | null;
	enabled: boolean;
};
/** An MCP server as everyone sees it. */
export type Connection = {
	id: string;
	name: string;
	personal: boolean;
	connected: boolean;
	broken: boolean;
	code_mode: boolean;
	tools: { name: string; title: string | null; description: string }[];
};
export type ChatModel = { id: string; name: string; /** Null for a route. */ provider: string | null; /** Tokens it can read, if known. */ context: number | null; thinking: Thinking | null };
/** How much a model can be told to think, weakest first, and what it does by itself. Only `none` and `on` for a switch. */
export type Thinking = { levels: string[]; default: string };
export type ChatServer = { name: string; tools: number; personal: boolean; connected: boolean };
/** `logged` is whether the org keeps prompts and responses in its logs. */
export type ChatOptions = { models: ChatModel[]; servers: ChatServer[]; logged: boolean; /** Those they are in, and the one these options are for. */ teams: { id: string; name: string }[]; team: string | null };
export type ChatRef = { id: string; title: string; model: string; effort: string | null; servers: string[]; allowed: string[]; cost_nanos: number | null; team_id: string | null; busy: boolean; updated_at: string };
export type ToolCall = { id: string; name: string; arguments: string; title?: string; server?: string | null };
/** `data` is the text itself, or a data URL. */
export type ChatFile = { name: string; kind: 'image' | 'pdf' | 'text'; data: string };
export type ChatMessage = {
	/** A summary takes the place of older messages for the model. */
	role: 'user' | 'assistant' | 'tool' | 'summary';
	content: string;
	/** Of a summary: about how many tokens the chat takes with it. */
	size?: number;
	/** Attached by the person. */
	files?: ChatFile[];
	/** Of a tool's result: the call it belongs to. */
	id?: string;
	failed?: boolean;
	model?: string;
	thinking?: string;
	tool_calls?: ToolCall[];
	cost_nanos?: number | null;
	input_tokens?: number;
	output_tokens?: number;
	ms?: number;
	error?: string;
	/** Stopped by the person. */
	stopped?: boolean;
	/** The model ran out of room. */
	cut?: boolean;
};
export type Chat = ChatRef & { messages: ChatMessage[] };
export type ChatEvent =
	| { type: 'chat'; id: string; title: string }
	| { type: 'message'; message: ChatMessage }
	| { type: 'text' | 'thinking'; text: string }
	| { type: 'calling' | 'compacting' }
	| { type: 'context'; model: string; context: number | null }
	| { type: 'error'; message: string }
	| { type: 'done' };
export type Top = { name: string; requests: number; tokens: number; cost_nanos: number };
export type TopKey = Top & { id: string; key_hint: string | null };
export type Stats = {
	totals: {
		requests: number;
		errors: number;
		input_tokens: number;
		output_tokens: number;
		cost_nanos: number;
		unpriced: number;
		p50_ms: number | null;
		p95_ms: number | null;
	};
	bucket: 'minute' | 'hour' | 'day';
	series: { ts: string; requests: number; errors: number; cost_nanos: number }[];
	models: Top[];
	keys: TopKey[];
	teams: Top[];
	people: Top[];
	tools: { name: string; calls: number; errors: number; p50_ms: number }[];
};
export type Key = Access & {
	limits: Limit[];
	/** Whose limits count for it too. */
	limited_by: ('organization' | 'team' | 'person')[];
	id: string;
	name: string;
	key_hint: string;
	enabled: boolean;
	expires_at: string | null;
	created_at: string;
	team_id: string | null;
	team: string | null;
	user_id: string | null;
	owner: string | null;
	/** Whether you can have the full key shown. */
	viewable: boolean;
};

/** The name of a key, with its last characters if another one in the list is called the same. */
export function keyLabel(k: { id: string; name: string; key_hint: string | null }, all: { id: string; name: string }[]) {
	return k.key_hint && all.some((o) => o.name === k.name && o.id !== k.id) ? `${k.name} ${k.key_hint.slice(-5)}` : k.name;
}

/** A short description of what a list allows. */
export function allowed(list: string[] | null, what: 'models' | 'tools') {
	if (!list) return `All ${what}`;
	return [...new Set(list.map((e) => e.split('/')[0]))].join(', ') || `No ${what}`;
}

type Fetch = typeof fetch;

const ORG = 'opnrelai-org';
/**
 * The org being looked at. Null means the server's default, the person's first. Each tab has its own, so
 * switching in one does not change where another one saves. New tabs start with the last one used.
 */
export const chosenOrg = () => sessionStorage.getItem(ORG) ?? localStorage.getItem(ORG);
export function chooseOrg(id: string | null) {
	for (const store of [sessionStorage, localStorage]) {
		if (id) store.setItem(ORG, id);
		else store.removeItem(ORG);
	}
}

async function send(path: string, method: string, body: unknown, fetcher: Fetch, signal?: AbortSignal): Promise<Response> {
	const org = chosenOrg();
	if (org) path += `${path.includes('?') ? '&' : '?'}org=${org}`;
	let res: Response;
	try {
		res = await fetcher(`/api${path}`, {
			method,
			signal,
			headers: body === undefined ? {} : { 'content-type': 'application/json' },
			body: body === undefined ? undefined : JSON.stringify(body)
		});
	} catch {
		throw new Error('Could not reach the server. Check that it is running.');
	}
	if (res.ok) return res;
	// Said by the server, or by a proxy in front of it that allows less.
	const large = res.status === 413 ? 'That is too large to send.' : null;
	const text: string = large ?? (await res.json().catch(() => null))?.error ?? `The server returned an error (${res.status}).`;
	// While a page loads, SvelteKit shows this kind on the error page.
	if (fetcher !== fetch) error(res.status, text);
	throw new Error(text);
}

export async function api<T>(path: string, method = 'GET', body?: unknown, fetcher: Fetch = fetch): Promise<T> {
	const res = await send(path, method, body, fetcher);
	return res.status === 204 ? (undefined as T) : res.json().catch(() => null);
}

/** Asks for a reply in a chat, and returns what it says as it comes in. */
export async function chatReply(body: unknown, signal: AbortSignal): Promise<AsyncGenerator<ChatEvent>> {
	const res = await send('/chats/reply', 'POST', body, fetch, signal);
	return (async function* () {
		const reader = res.body!.pipeThrough(new TextDecoderStream()).getReader();
		let rest = '';
		for (;;) {
			const { done, value } = await reader.read();
			if (done) return;
			const lines = (rest + value).split('\n');
			rest = lines.pop()!;
			for (const l of lines) if (l.startsWith('data: ')) yield JSON.parse(l.slice(6));
		}
	})();
}

/** Leaves for the provider, which sends the browser back when done. */
export async function signInWith(id: string, purpose: 'sign_in' | 'link' | 'test') {
	location.href = (await api<{ url: string }>(`/sso/${id}/start`, 'POST', { purpose })).url;
}

export const message = (e: unknown) => (isHttpError(e) ? e.body.message : e instanceof Error ? e.message : String(e));

export const day = (iso: string) => new Date(iso).toLocaleDateString(undefined, { dateStyle: 'medium' });

const compact = new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 });
/** 1,284 stays whole; 12,900 becomes 12.9K. */
export const count = (n: number) => (n < 10_000 ? n.toLocaleString() : compact.format(n));

/** Small amounts keep enough digits to be told apart from zero. */
export function money(nanos: number) {
	const usd = nanos / 1e9;
	const digits = usd === 0 || usd >= 1 ? 2 : usd >= 0.01 ? 3 : 6;
	return usd.toLocaleString('en-US', { style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: digits });
}

/** A share of traffic. Never rounds a small share to nothing, or a large one to everything. */
export function share(weight: number, total: number) {
	const percent = (100 * (weight || 0)) / (total || 1);
	if (percent > 0 && percent < 1) return '<1%';
	if (percent > 99 && percent < 100) return '>99%';
	return `${Math.round(percent)}%`;
}

export const duration = (ms: number) => (ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(ms < 10_000 ? 2 : 1)} s`);

export const time = (iso: string) => new Date(iso).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'medium' });

/** For lists that only go back a month. */
export const shortTime = (iso: string) => new Date(iso).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });

/** An amount in the unit of its limit. */
export const amount = (metric: Limit['metric'], n: number) => (metric === 'cost' ? money(n) : `${count(n)} ${metric.replace('_', ' ')}`);

/** Headers that hold credentials, so forwarding them needs a confirmation. */
export const SENSITIVE = ['authorization', 'cookie', 'x-api-key', 'api-key', 'x-goog-api-key'];

export const RANGES = [
	['1h', 'Last hour'],
	['24h', 'Last 24 hours'],
	['7d', 'Last 7 days'],
	['30d', 'Last 30 days']
] as const;
