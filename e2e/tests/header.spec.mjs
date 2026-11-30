import { expect, test } from '@playwright/test'

// A header too narrow for all it holds gives way in one order: the tabs first, each down to its
// label's first word, then the buttons fold from the left (the host's, `+`, `⧉`, `?`). The `✕` never
// folds: a tile narrows no further than its header's least.

test.beforeEach(async ({ page }) => {
	await page.goto('/')
	await page.waitForSelector('.tl-header', { timeout: 30_000 })
})

const ORDER = ['Maximize', 'Add a tab', 'Float', 'Keybinds', 'Close']

const header = (tile) =>
	tile.evaluate((t) => {
		const r = (e) => e.getBoundingClientRect()
		const fold = r(t.querySelector('.tl-fold'))
		const within = (b) => !b.closest('.tl-fold') || (r(b).left >= fold.left - 0.5 && r(b).right <= fold.right + 0.5 && r(b).bottom <= fold.bottom + 0.5)
		const shown = [...t.querySelectorAll('.tl-actions button')]
			.filter((b) => r(b).width > 0 && within(b))
			.sort((a, b) => r(a).left - r(b).left)
		const tabs = [...t.querySelectorAll('.tl-tab')]
		const atLeast = (tab) => {
			const now = r(tab).width
			tab.style.width = 'min-content'
			const least = r(tab).width
			tab.style.removeProperty('width')
			return now <= least + 0.5
		}
		return {
			tabsAtLeast: tabs.every(atLeast),
			width: r(t).width,
			shown: shown.map((b) => b.title),
			tabsEnd: Math.max(...tabs.map((e) => r(e).right)),
			buttonsStart: Math.min(...shown.map((b) => r(b).left)),
			closeInside: shown.some((b) => b.title === 'Close' && r(b).right <= r(t).right + 0.5),
			headsShown: tabs.every((tab) => {
				const head = tab.querySelector('.tl-title-head')
				return head !== null && r(head).right <= r(tab).right + 0.5
			}),
		}
	})

test('a narrowing tile: its tabs give way, then its buttons fold from the left, and its ✕ never', async ({ page }) => {
	const tile = page.locator('.tl-tile:has(.tl-tab[data-panel^="console"])')
	await tile.locator('.tl-actions [title="Add a tab"]').click()
	await page.getByRole('button', { name: 'Place Order', exact: true }).click()
	await expect(tile.locator('.tl-tab')).toHaveCount(2)
	expect((await header(tile)).shown).toEqual(ORDER)

	const grip = await tile.locator('.tl-resize-right').boundingBox()
	const box = await tile.boundingBox()
	const y = grip.y + grip.height / 2
	await page.mouse.move(grip.x + grip.width / 2, y)
	await page.mouse.down()
	const seen = []
	let x = grip.x
	for (; x > box.x; x -= 8) {
		await page.mouse.move(x, y)
		const at = await header(tile)
		seen.push(at)
		expect(at.tabsEnd, `at ${at.width}px a tab runs under the buttons`).toBeLessThanOrEqual(at.buttonsStart + 0.5)
		expect(ORDER.slice(ORDER.length - at.shown.length), `at ${at.width}px`).toEqual(at.shown)
		if (at.shown.length < ORDER.length) expect(at.tabsAtLeast, `at ${at.width}px a button folded while a tab could still give way`).toBe(true)
		expect(at.closeInside, `at ${at.width}px the ✕ is cut`).toBe(true)
		expect(at.headsShown, `at ${at.width}px a tab's first word is cut`).toBe(true)
	}
	await page.mouse.up()
	expect(seen.some((at) => at.shown.length === ORDER.length && at.tabsAtLeast === false), 'the title gave way first').toBe(true)
	expect(seen.at(-1).shown.length, 'narrowed to its least, a button folded').toBeLessThan(ORDER.length)
	const end = await tile.boundingBox()
	expect(end.x + end.width, 'and the tile stopped short of the pointer').toBeGreaterThan(x + 16)
})
