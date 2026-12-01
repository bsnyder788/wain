/// <reference types="node" />
import { readFile } from 'node:fs/promises';
import { beforeAll, describe, expect, it } from 'vitest';

import { loadEngine, planProject, starterProject, wallHomography } from './engine/index.ts';
import { fingerprint } from './renderings.svelte.ts';
import { sketchShapes } from './sketch.ts';

const INCH = 25_400_000;

beforeAll(async () => {
	const wasm = await readFile(new URL('./engine/pkg/wain_wasm_bg.wasm', import.meta.url));
	await loadEngine(wasm);
});

/** A 12' x 8' wall seen square-on in a 1440 x 960 photo: ten pixels to the inch. */
function scene() {
	const project = starterProject('imperial');
	const wall = project.walls[0];
	wall.photo = {
		image_id: 'test',
		width: 1440,
		height: 960,
		corners: [
			{ x: 0, y: 0 },
			{ x: 1, y: 0 },
			{ x: 1, y: 1 },
			{ x: 0, y: 1 }
		]
	};
	return { project, wall };
}

function shapesOf({ project, wall }: ReturnType<typeof scene>) {
	const plan = planProject(project);
	const mapping = wallHomography(wall);
	if (!('ok' in plan) || !mapping || !('ok' in mapping)) throw new Error('expected a plan');
	return sketchShapes(wall, plan.ok.walls[0], project.design, mapping.ok);
}

const bounds = (outline: [number, number][]) => {
	const xs = outline.map(([x]) => x);
	const ys = outline.map(([, y]) => y);
	return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)].map(Math.round);
};

describe('the sketch sent for a rendering', () => {
	it('paints from the baseboard to the top rail and draws every part', () => {
		const shapes = shapesOf(scene());
		// The starter design: a 5 1/4" baseboard and a rail topping out at 54".
		// In the photo that is 420 px to 907.5 px down, the full width.
		expect(shapes.paint).toHaveLength(1);
		expect(bounds(shapes.paint[0])).toEqual([0, 420, 1440, 908]);
		// Ten battens and the rail.
		expect(shapes.parts).toHaveLength(11);
		const rail = shapes.parts.map(bounds).find(([x0, , x1]) => x1 - x0 === 1440);
		expect(rail).toEqual([0, 420, 1440, 455]);
	});

	it('cuts doors and windows out of the paint but not outlets', () => {
		const subject = scene();
		subject.wall.obstructions.push(
			{ kind: 'door', rect: { x: 12 * INCH, y: 0, width: 36 * INCH, height: 82 * INCH } },
			{ kind: 'outlet', rect: { x: 90 * INCH, y: 12 * INCH, width: 3 * INCH, height: 5 * INCH } }
		);
		const shapes = shapesOf(subject);
		expect(shapes.paint).toHaveLength(2);
		// The door's hole is only as tall as the painted band it sits in.
		expect(bounds(shapes.paint[1])).toEqual([120, 420, 480, 908]);
	});
});

describe('knowing when a rendering is out of date', () => {
	it('changes with the design, the wall or the photo, but not with a name', () => {
		const { project, wall } = scene();
		const before = fingerprint(wall, project.design);

		wall.name = 'Dining room, north';
		wall.corner = 'inside';
		expect(fingerprint(wall, project.design)).toBe(before);

		if (project.design.style.kind !== 'board_and_batten') throw new Error('expected battens');
		project.design.style.height += INCH;
		expect(fingerprint(wall, project.design)).not.toBe(before);
		project.design.style.height -= INCH;
		expect(fingerprint(wall, project.design)).toBe(before);

		wall.photo!.corners[0].x = 0.02;
		expect(fingerprint(wall, project.design)).not.toBe(before);
	});
});
