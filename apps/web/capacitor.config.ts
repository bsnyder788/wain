import type { CapacitorConfig } from '@capacitor/cli';

// Development only: the address of `npm run dev` as the phone or simulator
// sees it, e.g. http://192.168.1.20:5173. The app then loads from there
// instead of from its own bundle, so edits show up at once and `/api` is
// proxied to a local server like it is in a browser.
const live = process.env.WAIN_LIVE_URL;

/**
 * The iOS and Android apps are this same web app in a native shell. `npm run
 * mobile:sync` builds it and copies it into the native projects under `ios/`
 * and `android/`.
 */
const config: CapacitorConfig = {
	// Identifies the app in the stores, and is fixed once it is published.
	appId: 'app.wain',
	appName: 'Wain',
	webDir: 'build',
	...(live ? { server: { url: live, cleartext: true } } : {})
};

export default config;
