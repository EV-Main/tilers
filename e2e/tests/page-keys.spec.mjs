import { expect, test } from '@playwright/test'

// `Keys::Page` (insilico's `?keys=page`): the dock's keys in the page's keymap, shared with its host. They
// act once, through it: the leader and its scope, and Esc, which closes an open scope before a float.

test.beforeEach(async ({ page }) => {
	await page.goto('/?keys=page')
	await page.waitForSelector('.tl-header', { timeout: 30_000 })
	await page.evaluate(() => {
		globalThis.__tlProbe = []
		// capture, after the page's keymap's own: it stops what it acts on from propagating any further
		window.addEventListener('keydown', (e) => globalThis.__tlProbe.push(e.defaultPrevented), true)
	})
})

const lastPrevented = (page) => page.evaluate(() => globalThis.__tlProbe.at(-1) ?? null)
const floats = (page) => page.locator('.tl-floats .tl-tile.tl-float')

test('bare keys are the page’s, the leader and its keys the dock’s', async ({ page }) => {
	for (const k of ['u', 'f', 'Escape', 'j']) {
		await page.keyboard.press(k)
		expect(await lastPrevented(page), `${k} must reach the page untouched`).toBe(false)
	}
	await page.keyboard.press('Alt+z')
	expect(await lastPrevented(page), 'the leader is ours').toBe(true)
	await page.keyboard.press('Shift+Slash')
	await expect(page.locator('.tl-help')).toBeVisible()
	await page.keyboard.press('Escape')
	await expect(page.locator('.tl-help')).toHaveCount(0)
})

test('Esc closes an open scope, and only then the focused float', async ({ page }) => {
	await page.locator('.tl-tile:has(.tl-tab[data-panel^="chart"]) .tl-actions [title="Float"]').click()
	await expect(floats(page)).toHaveCount(1)
	await page.keyboard.press('Alt+z')
	await page.keyboard.press('Escape')
	expect(await lastPrevented(page), 'closing the scope is ours').toBe(true)
	await expect(floats(page)).toHaveCount(1)
	await page.keyboard.press('Escape')
	await expect(floats(page)).toHaveCount(0)
})
