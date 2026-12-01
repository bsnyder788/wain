import { describe, expect, it } from 'vitest';

import { PAINT_CHOICES, lightness, paintShades } from './paint.ts';

describe('drawing in the paint colour', () => {
	it('shades the wall between the pieces a touch darker than the pieces', () => {
		const shades = paintShades('#f7f5ef');
		expect(shades.trim).toBe('#f7f5ef');
		expect(shades.field).toBe('#e8e6e1');
		expect(lightness(shades.field)).toBeLessThan(lightness(shades.trim));
	});

	it('outlines pale paint in a dark line and dark paint in a pale one', () => {
		expect(paintShades('#f7f5ef').edge).toContain('60 50 40');
		expect(paintShades('#1f3a5f').edge).toContain('255 255 255');
	});

	it('offers choices the colour picker and the engine both accept', () => {
		for (const { paint } of PAINT_CHOICES) expect(paint).toMatch(/^#[0-9a-f]{6}$/);
		expect(new Set(PAINT_CHOICES.map((choice) => choice.paint)).size).toBe(PAINT_CHOICES.length);
	});
});
