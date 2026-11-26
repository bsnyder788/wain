/**
 * The session token of the iOS and Android apps.
 *
 * A browser keeps its session in a cookie the server sets. The apps cannot:
 * their pages are served from an origin of their own, and a web view does
 * not keep another site's cookies. So the server hands them the token and
 * they send it with each request. It is stored with the device's own
 * settings store, which survives the web view clearing its storage.
 */
import { Preferences } from '@capacitor/preferences';

const KEY = 'wain.session';

// `undefined` until the stored value has been read once.
let token: string | null | undefined;

export async function sessionToken(): Promise<string | null> {
	token ??= (await Preferences.get({ key: KEY })).value;
	return token;
}

/** Remembers the token, or forgets it when given `null`. */
export async function setSessionToken(value: string | null): Promise<void> {
	token = value;
	if (value === null) await Preferences.remove({ key: KEY });
	else await Preferences.set({ key: KEY, value });
}
