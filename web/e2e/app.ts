// Every test gets a node of its own on a fresh database. Like `cargo test`, it needs a Postgres it may
// create databases in: TEST_DATABASE_URL, or the one from the README.
import { test as base, type APIRequestContext, type BrowserContext, type Page } from '@playwright/test';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { createServer, type AddressInfo } from 'node:net';
import { createServer as createHttp } from 'node:http';
import { fileURLToPath } from 'node:url';
import pg from 'pg';

export { expect } from '@playwright/test';
const DATABASE = process.env.TEST_DATABASE_URL ?? 'postgres://opnrelai:dev@127.0.0.1:5442/opnrelai';
const PROGRAM = process.env.OPNRELAI_BIN ?? fileURLToPath(new URL('../../target/debug/opnrelai', import.meta.url));
const PASSWORD = 'long enough';

async function sql(query: string) {
	const client = new pg.Client(DATABASE);
	await client.connect();
	await client.query(query);
	await client.end();
}
async function freePort() {
	const server = createServer().listen(0, '127.0.0.1');
	await once(server, 'listening');
	const { port } = server.address() as AddressInfo;
	server.close();
	await once(server, 'close');
	return port;
}

/** Someone signed in, in a browser of their own. */
export class Someone {
	constructor(readonly app: App, readonly context: BrowserContext, readonly page: Page) {}
	/** Calls the admin API as them, and fails unless that works. */
	async api(method: string, path: string, data?: unknown) {
		const res = await this.try(method, path, data);
		if (!res.ok()) throw new Error(`${method} ${path}: ${res.status()} ${await res.text()}`);
		const text = await res.text();
		return text ? JSON.parse(text) : null;
	}
	try(method: string, path: string, data?: unknown) {
		return call(this.context.request, this.app.url, method, path, data);
	}
	go(path: string) {
		return this.page.goto(this.app.url + path);
	}
	/** Another tab of the same browser. */
	async tab() {
		return new Someone(this.app, this.context, await this.context.newPage());
	}
}
const call = (from: APIRequestContext, url: string, method: string, path: string, data?: unknown) =>
	from.fetch(`${url}/api${path}`, { method, data, headers: { origin: url } });

export class App {
	admin!: Someone;
	constructor(readonly url: string, private readonly enter: () => Promise<BrowserContext>) {}
	async someone() {
		const context = await this.enter();
		return new Someone(this, context, await context.newPage());
	}
	/** Adds someone to an org, the first one if none is given, and signs them in. */
	async person(email: string, org = '') {
		const { invite, user_id } = await this.admin.api('POST', `/members${org && `?org=${org}`}`, { email, role: 'member' });
		const who = await this.someone();
		await who.api('POST', `/invites/${invite}`, { password: PASSWORD });
		return Object.assign(who, { id: user_id as string });
	}
	async team(name: string, people: Record<string, 'admin' | 'member'> = {}) {
		const { id } = await this.admin.api('POST', '/teams', { name });
		for (const [user, role] of Object.entries(people)) await this.admin.api('PUT', `/teams/${id}/members/${user}`, { role });
		return id as string;
	}
	/** The models a key may use. */
	async models(key: string): Promise<string[]> {
		const res = await fetch(`${this.url}/v1/models`, { headers: { authorization: `Bearer ${key}` } });
		return (await res.json()).data.map((m: { id: string }) => m.id).sort();
	}
	/** Asks a model something, and gives the status. */
	async ask(key: string, model: string) {
		const body = JSON.stringify({ model, messages: [{ role: 'user', content: 'What I said' }] });
		return (await fetch(`${this.url}/v1/chat/completions`, { method: 'POST', body, headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json' } })).status;
	}
}

type Fixtures = {
	/** Before anyone has an account. */
	fresh: App;
	/** Set up, with `admin` signed in and a provider called `mock` that has the models `small` and `large`. */
	app: App;
};
export const test = base.extend<Fixtures>({
	fresh: async ({ browser }, use) => {
		const name = `e2e_${randomUUID().replaceAll('-', '')}`;
		await sql(`create database ${name}`);
		const url = new URL(DATABASE);
		url.pathname = name;
		const listen = `127.0.0.1:${await freePort()}`;
		const env = { ...process.env, DATABASE_URL: url.href, OPNRELAI_LISTEN: listen, OPNRELAI_MASTER_KEY: 'A'.repeat(43) + '=', OPNRELAI_PRICE_LIST_URL: 'off' };
		const node = spawn(PROGRAM, { env, stdio: ['ignore', 'pipe', 'pipe'] });
		let log = '';
		for (const out of [node.stdout, node.stderr]) out.on('data', (d) => (log += d));
		node.on('error', (e) => (log += `${e}. Run cargo build first.`));
		const contexts: BrowserContext[] = [], broken: string[] = [];
		try {
			const app = new App(`http://${listen}`, async () => {
				const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
				context.on('weberror', (e) => broken.push(String(e.error())));
				contexts.push(context);
				return context;
			});
			for (let i = 0; ; i++) {
				if (await fetch(`${app.url}/healthz`).then((r) => r.ok, () => false)) break;
				if (i > 100 || node.exitCode !== null) throw new Error(`The program did not start: ${log}`);
				await new Promise((r) => setTimeout(r, 100));
			}
			await use(app);
			if (broken.length) throw new Error(`Errors in the page: ${broken.join('; ')}`);
		} finally {
			for (const c of contexts) await c.close();
			if (node.exitCode === null && node.pid) {
				node.kill();
				await once(node, 'exit');
			}
			await sql(`drop database ${name} with (force)`);
		}
	},
	app: async ({ fresh }, use) => {
		const mock = createHttp((req, res) => {
			const reply = req.url?.endsWith('/models')
				? { data: [{ id: 'small' }, { id: 'large' }] }
				: { id: 'c', choices: [{ index: 0, message: { role: 'assistant', content: 'Fine' }, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 5 } };
			req.resume().on('end', () => res.setHeader('content-type', 'application/json').end(JSON.stringify(reply)));
		}).listen(0, '127.0.0.1');
		await once(mock, 'listening');
		fresh.admin = await fresh.someone();
		await fresh.admin.api('POST', '/setup', { email: 'admin@example.com', password: PASSWORD });
		const base_url = `http://127.0.0.1:${(mock.address() as AddressInfo).port}/v1`;
		await fresh.admin.api('POST', '/providers', { name: 'mock', kind: 'custom', base_url, keys: [{ key: 'k' }], models: ['small', 'large'] });
		await use(fresh);
		mock.closeAllConnections();
		mock.close();
	}
});
