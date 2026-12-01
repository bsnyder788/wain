/**
 * Applies the engine's wall-to-photo transform. The engine works the
 * transform out (see `wallHomography`); applying it is three lines of
 * arithmetic, done here so that drawing does not call into WebAssembly for
 * every point.
 */
import type { Design, Homography, Length, Rect, Wall } from '#lib/engine/index.ts';

type Matrix = Homography['forward'];

function apply(m: Matrix, x: number, y: number): [number, number] {
	const w = m[6] * x + m[7] * y + m[8];
	return [(m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w];
}

/** Where a position on the wall appears in the photo, in pixels. */
export function toPhoto(h: Homography, x: Length, y: Length): [number, number] {
	return apply(h.forward, x, y);
}

/**
 * The position on the wall, in nanometres, that a photo pixel shows. It can
 * lie outside the wall. `undefined` for a point on the wall plane's horizon.
 */
export function toWall(h: Homography, u: number, v: number): [Length, Length] | undefined {
	const [x, y] = apply(h.inverse, u, v);
	return Number.isFinite(x) && Number.isFinite(y) ? [x, y] : undefined;
}

/**
 * A rectangle on the wall as its four corners in photo pixels. Straight
 * lines stay straight in perspective, so the corners are enough.
 */
export function rectCorners(h: Homography, rect: Rect): [number, number][] {
	const { x, y, width, height } = rect;
	return [
		toPhoto(h, x, y),
		toPhoto(h, x + width, y),
		toPhoto(h, x + width, y + height),
		toPhoto(h, x, y + height)
	];
}

/** A rectangle on the wall as an SVG `points` list in photo pixels. */
export function rectPoints(h: Homography, rect: Rect): string {
	return rectCorners(h, rect)
		.map(([u, v]) => `${u.toFixed(2)},${v.toFixed(2)}`)
		.join(' ');
}

/**
 * The area a design paints, as rectangles on the wall: a band from the top
 * of the baseboard up to the top of the treatment, and the doors and
 * windows cut out of it.
 */
export function paintedArea(wall: Wall, design: Design): { band: Rect; holes: Rect[] } {
	const top =
		design.style.kind === 'picture_frame' ? design.style.chair_rail_height : design.style.height;
	const bottom = design.baseboard.height;
	const band: Rect = { x: 0, y: bottom, width: wall.width, height: top - bottom };
	const holes = wall.obstructions
		.filter((o) => o.kind === 'door' || o.kind === 'opening' || o.kind === 'window')
		.map((o) => clip(o.rect, band))
		.filter((rect) => rect !== undefined);
	return { band, holes };
}

function clip(rect: Rect, to: Rect): Rect | undefined {
	const x = Math.max(rect.x, to.x);
	const y = Math.max(rect.y, to.y);
	const right = Math.min(rect.x + rect.width, to.x + to.width);
	const top = Math.min(rect.y + rect.height, to.y + to.height);
	return right > x && top > y ? { x, y, width: right - x, height: top - y } : undefined;
}
