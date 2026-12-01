/**
 * Draws a wall's photo with its design over it as flat shapes: the picture
 * an image model is given to turn into a rendering of the finished wall.
 *
 * It is the same sketch the photo view shows, drawn into the photo itself
 * so that it can be sent as one image. The shapes are opaque and plain on
 * purpose: they tell the model exactly where each piece goes and leave how
 * it should look to the brief the server writes.
 */
import type { Design, Homography, Wall, WallLayout } from '#lib/engine/index.ts';
import { paintedArea, rectCorners } from '#lib/perspective.ts';

/** A closed outline in photo pixels. */
export type Outline = [number, number][];

/** What the sketch is made of, in the order it is drawn. */
export type SketchShapes = {
	/** The painted area, then the doors and windows cut out of it. */
	paint: Outline[];
	/** Each rail, batten, stile and moulding. */
	parts: Outline[];
};

/** Where everything in the sketch goes, in pixels of the stored photo. */
export function sketchShapes(
	wall: Wall,
	layout: WallLayout,
	design: Design,
	homography: Homography
): SketchShapes {
	const { band, holes } = paintedArea(wall, design);
	return {
		paint: [band, ...holes].map((rect) => rectCorners(homography, rect)),
		parts: layout.parts.map((part) => rectCorners(homography, part.rect))
	};
}

const PAINT = '#ece9e1';
const TRIM = '#fbfaf6';
const EDGE = 'rgb(70 60 50 / 0.6)';

/**
 * The photo with the shapes drawn on it, as a JPEG the same size as the
 * photo. `width` and `height` are the stored photo's size, which is what
 * the shapes are measured in.
 */
export async function drawSketch(
	photo: Blob,
	width: number,
	height: number,
	shapes: SketchShapes
): Promise<Blob> {
	const bitmap = await createImageBitmap(photo);
	const canvas = document.createElement('canvas');
	canvas.width = width;
	canvas.height = height;
	const context = canvas.getContext('2d');
	if (!context) throw new Error('This browser cannot process images.');
	context.drawImage(bitmap, 0, 0, width, height);
	bitmap.close();

	const trace = (outlines: Outline[]) => {
		context.beginPath();
		for (const outline of outlines) {
			outline.forEach(([x, y], index) => (index ? context.lineTo(x, y) : context.moveTo(x, y)));
			context.closePath();
		}
	};
	// Holes are outlines inside the band; the even-odd rule leaves them out.
	trace(shapes.paint);
	context.fillStyle = PAINT;
	context.fill('evenodd');

	context.fillStyle = TRIM;
	context.strokeStyle = EDGE;
	context.lineWidth = Math.max(1, Math.max(width, height) / 900);
	context.lineJoin = 'round';
	for (const part of shapes.parts) {
		trace([part]);
		context.fill();
		context.stroke();
	}

	return new Promise<Blob>((resolve, reject) => {
		canvas.toBlob(
			(blob) => (blob ? resolve(blob) : reject(new Error('Could not encode the sketch.'))),
			'image/jpeg',
			0.9
		);
	});
}
