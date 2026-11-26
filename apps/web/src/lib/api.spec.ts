import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// The session store is the device's settings in the apps; here, a variable.
const store = vi.hoisted(() => ({ token: null as string | null }));
vi.mock('#lib/native-session.ts', () => ({
	sessionToken: async () => store.token,
	setSessionToken: async (value: string | null) => {
		store.token = value;
	}
}));

type Call = { url: string; init: RequestInit };

/** Answers every request from a script, recording what was asked. */
function serve(...replies: [status: number, body: unknown][]): Call[] {
	const calls: Call[] = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push({ url, init });
		const [status, body] = replies.shift() ?? [500, {}];
		return new Response(JSON.stringify(body), { status });
	});
	return calls;
}

const header = (call: Call, name: string) => new Headers(call.init.headers).get(name);

beforeEach(() => {
	store.token = null;
	vi.resetModules();
});
afterEach(() => {
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
	vi.doUnmock('#lib/platform.ts');
});

describe('the server client in a browser', () => {
	it('calls its own site with the session cookie and keeps no token', async () => {
		vi.doMock('#lib/platform.ts', () => ({ native: false }));
		const api = await import('./api.ts');
		const calls = serve([200, { email: 'ada@example.com', credits: 3 }], [200, {}]);

		const account = await api.verifyCode('challenge', '123456');
		expect(account).toEqual({ email: 'ada@example.com', credits: 3 });
		expect(calls[0].url).toBe('/api/v1/auth/verify');
		expect(calls[0].init.credentials).toBe('same-origin');
		expect(JSON.parse(calls[0].init.body as string)).toEqual({
			challenge_id: 'challenge',
			code: '123456'
		});
		expect(store.token).toBeNull();

		await api.fetchPacks().catch(() => {});
		expect(header(calls[1], 'Authorization')).toBeNull();
	});
});

describe('the server client in the mobile apps', () => {
	async function client() {
		vi.doMock('#lib/platform.ts', () => ({ native: true }));
		vi.stubEnv('VITE_API_ORIGIN', 'https://api.example.com/');
		return import('./api.ts');
	}

	it('asks for a token at sign-in, keeps it, and sends it from then on', async () => {
		const api = await client();
		const calls = serve(
			[200, { email: 'ada@example.com', credits: 3, token: 'secret-token' }],
			[200, { email: 'ada@example.com', credits: 3 }]
		);

		const account = await api.verifyCode('challenge', '123456');
		// The token is not part of the account the rest of the app sees.
		expect(account).toEqual({ email: 'ada@example.com', credits: 3 });
		expect(store.token).toBe('secret-token');
		expect(calls[0].url).toBe('https://api.example.com/api/v1/auth/verify');
		expect(JSON.parse(calls[0].init.body as string).session).toBe('token');
		expect(calls[0].init.credentials).toBe('omit');
		expect(header(calls[0], 'Authorization')).toBeNull();

		expect(await api.fetchAccount()).toEqual({ email: 'ada@example.com', credits: 3 });
		expect(calls[1].url).toBe('https://api.example.com/api/v1/me');
		expect(header(calls[1], 'Authorization')).toBe('Bearer secret-token');
		expect(calls[1].init.credentials).toBe('omit');
	});

	it('forgets a token the server no longer accepts', async () => {
		const api = await client();
		store.token = 'stale';
		serve([401, { error: 'unauthorized', message: 'Sign in to continue.' }]);
		expect(await api.fetchAccount()).toBeUndefined();
		expect(store.token).toBeNull();
	});

	it('signs out on the device even when the server cannot be told', async () => {
		const api = await client();
		store.token = 'secret-token';
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('offline');
		});
		await expect(api.signOut()).rejects.toMatchObject({ code: 'offline' });
		expect(store.token).toBeNull();
	});

	it('keeps the content type of a JSON body alongside the token', async () => {
		const api = await client();
		store.token = 'secret-token';
		const calls = serve([200, { challenge_id: 'c', dev_code: null }]);
		await api.startSignIn('ada@example.com');
		expect(header(calls[0], 'Content-Type')).toBe('application/json');
		expect(header(calls[0], 'Authorization')).toBe('Bearer secret-token');
	});
});
