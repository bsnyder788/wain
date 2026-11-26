// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
declare global {
	namespace App {
		// interface Error {}
		// interface Locals {}
		// interface PageData {}
		// interface PageState {}
		// interface Platform {}
	}
}

interface ImportMetaEnv {
	/**
	 * The server's address, for builds that are not served by it: the iOS and
	 * Android apps. Unset for the website.
	 */
	readonly VITE_API_ORIGIN?: string;
}

export {};
