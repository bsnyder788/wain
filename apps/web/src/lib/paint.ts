/**
 * Drawing with the design's paint colour (`Design.paint`, as `#rrggbb`).
 */
import type { Paint } from '#lib/engine/index.ts';

/** Colours offered as one-tap choices. Any other can be picked too. */
export const PAINT_CHOICES: { name: string; paint: Paint }[] = [
	{ name: 'White', paint: '#f7f5ef' },
	{ name: 'Cream', paint: '#efe6cf' },
	{ name: 'Pale grey', paint: '#d5d7d4' },
	{ name: 'Sage green', paint: '#9caf88' },
	{ name: 'Dark green', paint: '#2f5d50' },
	{ name: 'Navy blue', paint: '#1f3a5f' },
	{ name: 'Charcoal', paint: '#33363a' }
];

function channels(paint: Paint): [number, number, number] {
	const value = Number.parseInt(paint.slice(1), 16);
	return [(value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff];
}

/** How light a colour looks, from 0 (black) to 1 (white). */
export function lightness(paint: Paint): number {
	const [r, g, b] = channels(paint);
	return (0.299 * r + 0.587 * g + 0.114 * b) / 255;
}

/**
 * The colours for drawing painted trim: the paint itself for the pieces, a
 * touch darker for the wall between them so the pieces read as standing
 * proud, and an outline that shows against either.
 */
export function paintShades(paint: Paint): { trim: string; field: string; edge: string } {
	const field = `#${channels(paint)
		.map((channel) =>
			Math.round(channel * 0.94)
				.toString(16)
				.padStart(2, '0')
		)
		.join('')}`;
	const edge = lightness(paint) < 0.45 ? 'rgb(255 255 255 / 0.55)' : 'rgb(60 50 40 / 0.55)';
	return { trim: paint, field, edge };
}
