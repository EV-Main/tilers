import { expect, test } from '@playwright/test'

// Content nobody can see need not be mounted: a hidden panel's content leaves the DOM unless the panel
// keeps it (insilico's Place Order does), while a shown tile keeps its content node through a drag.

test.beforeEach(async ({ page }) => {
	await page.goto('/')
	await page.waitForSelector('.tl-header', { timeout: 30_000 })
})

const tileOf = (page, prefix) => page.locator(`.tl-tile:has(.tl-tab[data-panel^="${prefix}"])`)
const overlayOf = (page, prefix) => page.locator(`.tl-render-overlay[data-panel^="${prefix}"]`)

/** Open News as a tab of the tile showing `prefix`, which hides `prefix`. */
const hide = async (page, prefix) => {
	await tileOf(page, prefix).locator('.tl-actions [title="Add a tab"]').click()
	await page.getByRole('button', { name: 'News', exact: true }).click()
	await expect(tileOf(page, prefix).locator('.tl-tab').nth(1)).toHaveClass(/tl-active/)
}

test('a hidden tab unmounts its content, unless its panel keeps it', async ({ page }) => {
	const draft = overlayOf(page, 'chat').locator('input')
	await draft.fill('half a message')
	const qty = overlayOf(page, 'place').locator('input').nth(1)
	await qty.fill('42')

	await hide(page, 'chat')
	await expect(overlayOf(page, 'chat').locator('*'), 'an unmounting panel leaves nothing behind').toHaveCount(0)
	await hide(page, 'place')
	await expect(overlayOf(page, 'place'), 'a keeping panel stays, hidden').toBeHidden()
	await expect(overlayOf(page, 'place').locator('input').nth(1)).toHaveValue('42')

	await tileOf(page, 'chat').locator('.tl-tab[data-panel^="chat"]').click()
	await expect(overlayOf(page, 'chat').locator('input'), 'shown again, mounted afresh').toHaveValue('')
	await tileOf(page, 'place').locator('.tl-tab[data-panel^="place"]').click()
	await expect(overlayOf(page, 'place').locator('input').nth(1)).toHaveValue('42')
})

test('a tile dragged across the grid, over another one\'s header, keeps both content nodes', async ({ page }) => {
	await page.evaluate(() => document.querySelectorAll('.tl-render-overlay > *').forEach((e) => (e.__tl = true)))
	const grab = await tileOf(page, 'trades').locator('.tl-tab').boundingBox() // a lone tab is its tile
	const over = await tileOf(page, 'console').locator('.tl-tab').boundingBox()
	const body = await tileOf(page, 'chart').locator('.tl-header').boundingBox()
	await page.mouse.move(grab.x + grab.width / 2, grab.y + grab.height / 2)
	await page.mouse.down()
	await page.mouse.move(over.x + over.width / 2, over.y + over.height / 2, { steps: 10 })
	await expect(page.locator('.tl-ghost')).toHaveCount(1)
	await page.mouse.move(body.x + body.width / 2, body.y + 200, { steps: 10 })
	await page.mouse.up()
	await expect(page.locator('.tl-ghost')).toHaveCount(0)
	for (const prefix of ['trades', 'console']) {
		const kept = await overlayOf(page, prefix).evaluate((o) => o.firstElementChild?.__tl === true)
		expect(kept, `${prefix}'s content is the node it was`).toBe(true)
	}
})
