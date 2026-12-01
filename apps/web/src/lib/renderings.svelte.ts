/**
 * AI renderings of the finished wall, kept per wall. They cost credits, so
 * each is saved on the device: the picture with the wall photos, and a note
 * of what it was made from here, so the app can say when the design has
 * moved on since.
 */
import type { Design, Wall } from '#lib/engine/index.ts';
import { deletePhoto, savePicture } from '#lib/photos.ts';

const KEY = 'wain.renderings.v1';

export type Rendering = {
	/** Identifies the stored picture. */
	image_id: string;
	/** What the picture shows; see `fingerprint`. */
	made_from: string;
};

function read(): Record<string, Rendering> {
	try {
		return JSON.parse(localStorage.getItem(KEY) ?? '{}');
	} catch {
		return {};
	}
}

/** Renderings by wall id. */
export const renderings: Record<string, Rendering> = $state(read());

function persist() {
	try {
		localStorage.setItem(KEY, JSON.stringify(renderings));
	} catch {
		// Storage can be full or disabled; the picture still shows for now.
	}
}

/**
 * Everything a rendering depends on, as text: the photo and where the wall
 * is in it, the wall and what is on it, and the design. If this differs
 * from what a rendering was made from, the rendering is out of date.
 */
export function fingerprint(wall: Wall, design: Design): string {
	const { id: _id, name: _name, corner: _corner, ...shown } = wall;
	return JSON.stringify([shown, design]);
}

export async function saveRendering(wall: Wall, design: Design, picture: Blob) {
	const previous = renderings[wall.id];
	const image_id = await savePicture(picture);
	renderings[wall.id] = { image_id, made_from: fingerprint(wall, design) };
	persist();
	if (previous) deletePhoto(previous.image_id).catch(() => {});
}

/** Forgets a wall's rendering. Failure only leaves an orphan behind. */
export function removeRendering(wallId: string) {
	const previous = renderings[wallId];
	if (!previous) return;
	delete renderings[wallId];
	persist();
	deletePhoto(previous.image_id).catch(() => {});
}
