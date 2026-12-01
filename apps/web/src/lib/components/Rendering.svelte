<script lang="ts">
	import { account, loadAccount, setCredits } from '#lib/account.svelte.ts';
	import { ApiError, renderWall } from '#lib/api.ts';
	import { wallHomography, type Project, type WallLayout } from '#lib/engine/index.ts';
	import { loadPhoto } from '#lib/photos.ts';
	import { native } from '#lib/platform.ts';
	import { fingerprint, removeRendering, renderings, saveRendering } from '#lib/renderings.svelte.ts';
	import { drawSketch, sketchShapes } from '#lib/sketch.ts';

	type Props = { project: Project; wallIndex: number; layout: WallLayout | undefined };
	let { project, wallIndex, layout }: Props = $props();

	/** What the server charges for one picture. */
	const COST = 2;

	const wall = $derived(project.walls[wallIndex]);
	const saved = $derived(renderings[wall.id]);
	// Not named `state`: that would shadow the `$state` rune.
	const who = $derived(account.current);

	const mapping = $derived(wallHomography(wall));
	const homography = $derived(mapping && 'ok' in mapping ? mapping.ok : undefined);
	// The design or the wall has changed since the picture was made.
	const outdated = $derived(saved && saved.made_from !== fingerprint(wall, project.design));

	let busy = $state(false);
	let failure = $state<string | null>(null);
	let outOfCredits = $state(false);
	/** Shows the photo in place of the picture, to compare the two. */
	let showBefore = $state(false);

	// The stored picture, and the photo it was made from for comparison.
	let pictureUrl = $state<string>();
	let photoUrl = $state<string>();
	function stored(id: string | undefined, assign: (url: string | undefined) => void) {
		assign(undefined);
		if (!id) return;
		let cancelled = false;
		let created: string | undefined;
		loadPhoto(id)
			.then((blob) => {
				if (cancelled || !blob) return;
				created = URL.createObjectURL(blob);
				assign(created);
			})
			.catch(() => {});
		return () => {
			cancelled = true;
			if (created) URL.revokeObjectURL(created);
		};
	}
	$effect(() => stored(saved?.image_id, (url) => (pictureUrl = url)));
	$effect(() => stored(saved ? wall.photo?.image_id : undefined, (url) => (photoUrl = url)));

	async function render() {
		const photo = wall.photo;
		if (!photo || !layout || !homography) return;
		busy = true;
		failure = null;
		outOfCredits = false;
		try {
			const image = await loadPhoto(photo.image_id);
			if (!image) throw new ApiError(0, 'missing', 'This photo is no longer stored on this device.');
			// The picture is of the design as it is now, even if it changes
			// while the request is out.
			const [subject, design] = [$state.snapshot(wall), $state.snapshot(project.design)];
			const shapes = sketchShapes(subject, layout, design, homography);
			const sketch = await drawSketch(image, photo.width, photo.height, shapes, design.paint);
			const { picture, credits } = await renderWall(project, wallIndex, image, sketch);
			await saveRendering(subject, design, picture);
			setCredits(credits);
			showBefore = false;
		} catch (error) {
			if (error instanceof ApiError && error.code === 'insufficient_credits') {
				outOfCredits = true;
				// The balance on screen was evidently stale; fetch the real one.
				void loadAccount();
			} else {
				failure = error instanceof ApiError ? error.message : 'Something went wrong. Try again.';
			}
		} finally {
			busy = false;
		}
	}
</script>

<section class="rendering">
	<div class="head">
		<h3>See it finished</h3>
		{#if who.status === 'signed_in'}
			<span class="credits">{who.user.credits} credits left</span>
		{/if}
	</div>

	{#if who.status === 'signed_in'}
		<p class="lead">
			Have the AI paint this design onto your photo, as the wall would look once it is built. The
			photo is sent to an AI image service to be redrawn.
		</p>
		<button
			type="button"
			class="primary"
			onclick={render}
			disabled={busy || !homography || !layout}
			aria-busy={busy}
		>
			{#if busy}
				Painting your wall…
			{:else}
				{saved ? 'Make another picture' : 'Make a picture'} ({COST} credits)
			{/if}
		</button>
		{#if busy}<p class="note" role="status">This usually takes under a minute.</p>{/if}
		{#if !homography}
			<p class="note">Fix the wall's corners on the photo first.</p>
		{/if}
	{:else if who.status === 'signed_out'}
		<p class="lead">
			<a href="/account">Sign in</a> to have the AI paint this design onto your photo, as the wall
			would look once it is built. New accounts start with 10 free credits.
		</p>
	{:else if who.status === 'offline'}
		<p class="lead">Pictures are unavailable because the server cannot be reached.</p>
	{/if}

	{#if failure}<p class="field-error" role="alert">{failure}</p>{/if}
	{#if outOfCredits}
		<p class="field-error" role="alert">
			A picture costs {COST} credits and you do not have enough.
			<a href="/account">Get more on your account page.</a>
		</p>
	{/if}

	{#if saved && pictureUrl}
		{#if outdated}
			<p class="outdated" role="status">
				The design or the wall has changed since this picture was made.
			</p>
		{/if}
		<figure>
			<img
				src={showBefore && photoUrl ? photoUrl : pictureUrl}
				alt={showBefore
					? `Photo of ${wall.name} as it is now`
					: `AI picture of ${wall.name} with the design built`}
			/>
			<figcaption class="note">
				An impression made by AI. It can get details wrong, such as the number or spacing of
				pieces, so build from the drawing and the cut list, never from this picture.
			</figcaption>
		</figure>
		<div class="actions">
			{#if photoUrl}
				<button type="button" aria-pressed={showBefore} onclick={() => (showBefore = !showBefore)}>
					{showBefore ? 'Show the picture' : 'Show the wall as it is'}
				</button>
			{/if}
			<!-- A web view cannot save a file from a link. -->
			{#if !native}
				<a class="button" href={pictureUrl} download="{wall.name || 'wall'} finished.jpg">
					Save the picture
				</a>
			{/if}
			<button type="button" class="quiet" onclick={() => removeRendering(wall.id)}>Remove</button>
		</div>
	{/if}
</section>

<style>
	.rendering {
		margin-top: 1.25rem;
		padding-top: 1rem;
		border-top: 1px solid var(--border);
	}
	.head {
		display: flex;
		justify-content: space-between;
		align-items: baseline;
		gap: 1rem;
	}
	.credits {
		font-size: 0.85rem;
		color: var(--ink-soft);
	}
	.lead {
		margin: 0 0 0.75rem;
		max-width: 40rem;
		color: var(--ink-soft);
		font-size: 0.9rem;
	}
	.primary {
		border-color: var(--accent);
		background: var(--accent);
		color: white;
		font-weight: 600;
	}
	.primary:disabled {
		opacity: 0.7;
	}
	.primary[aria-busy='true'] {
		cursor: progress;
	}
	.outdated {
		margin: 1rem 0 0;
		padding: 0.5rem 0.75rem;
		border-radius: var(--radius);
		background: var(--warn-bg);
		font-size: 0.9rem;
	}
	figure {
		margin: 1rem 0 0;
	}
	img {
		display: block;
		max-width: 100%;
		max-height: 75vh;
		margin-inline: auto;
		border-radius: var(--radius);
	}
	figcaption {
		max-width: 40rem;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		margin-top: 0.75rem;
	}
	.actions [aria-pressed='true'] {
		border-color: var(--accent);
		color: var(--accent);
	}
	/* A link that sits among buttons and looks like one. */
	.button {
		padding: 0.4rem 0.75rem;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--panel);
		color: inherit;
		text-decoration: none;
	}
	.button:hover {
		border-color: var(--line-soft);
	}
</style>
