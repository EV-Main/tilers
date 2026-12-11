import { expect, test } from '@playwright/test'

// `@evinvest/tilers-react` through its example: plain React cards in a dock filling #frame, the host's
// server played by the tab's sessionStorage, and (but for ?keys=own) a stand-in for the page's
// KeymapProvider recording the ev:keymap bindings the dock hands it as window.bound.

const boot = async (page, query = '') => {
	await page.goto('./' + query)
	await expect(page.locator('.tl-slot[data-panel="leads"]')).toHaveCount(1, { timeout: 30_000 })
}
const tiles = (page) => page.locator('.tl-tile')
const geometry = (page) => page.$$eval('.tl-tile', (els) => els.map((e) => e.getAttribute('style')))
const tab = (page, title) => page.locator('.tl-tab', { has: page.locator('.tl-title', { hasText: new RegExp('^' + title + '$') }) })
const saves = (page) => page.evaluate(() => window.saves)

/** Notes dragged out of the seed's one tile, onto the lower right of its body: two tiles. */
const split = async (page) => {
	const src = await tab(page, 'Notes').boundingBox()
	const tile = await tiles(page).first().boundingBox()
	await page.mouse.move(src.x + src.width / 2, src.y + src.height / 2)
	await page.mouse.down()
	await page.mouse.move(tile.x + tile.width * 0.75, tile.y + tile.height * 0.75, { steps: 16 })
	await page.mouse.up()
	await expect(tiles(page)).toHaveCount(2)
}

test('the seed is every panel a tab of one tile filling the dock exactly', async ({ page }) => {
	await boot(page)
	await expect(tiles(page)).toHaveCount(1)
	await expect(page.locator('.tl-tab .tl-title')).toHaveText(['Leads', 'Notes', 'Stats'])
	const frame = await page.locator('#frame').boundingBox()
	const tile = await tiles(page).first().boundingBox()
	for (const k of ['x', 'y', 'width', 'height']) expect(Math.abs(tile[k] - frame[k]), 'tile ' + k + ': ' + tile[k] + " vs the frame's " + frame[k]).toBeLessThanOrEqual(1)
	await expect(page.locator('[data-card="leads"]')).toBeVisible()
	await expect(page.locator('[data-card="notes"]'), 'a hidden tab that unmounts is not rendered').toHaveCount(0)
})

test('a hidden panel unmounts unless it keeps: Leads keeps, Notes and Stats unmount', async ({ page }) => {
	await boot(page)
	await page.locator('[data-card="leads"] button').click()
	await tab(page, 'Notes').click()
	await page.locator('[data-card="notes"] button').click()
	await expect(page.locator('[data-card="notes"] button')).toHaveText('notes: 1')
	await expect(page.locator('[data-card="notes"]')).toBeVisible()
	await expect(page.locator('[data-card="leads"]'), 'kept, hidden').toBeHidden()
	await tab(page, 'Stats').click()
	await expect(page.locator('[data-card="notes"]')).toHaveCount(0)
	await tab(page, 'Leads').click()
	await expect(page.locator('[data-card="leads"] button'), 'its state kept').toHaveText('leads: 1')
	await tab(page, 'Notes').click()
	await expect(page.locator('[data-card="notes"] button'), 'mounted afresh').toHaveText('notes: 0')
})

test('a tall card scrolls inside the tile body', async ({ page }) => {
	await boot(page)
	const slot = page.locator('.tl-slot[data-panel="leads"]')
	const { scroll, client } = await slot.evaluate((e) => ({ scroll: e.scrollHeight, client: e.clientHeight }))
	expect(scroll).toBeGreaterThan(client)
	const tile = await tiles(page).first().boundingBox()
	const body = await slot.boundingBox()
	expect(body.y).toBeGreaterThan(tile.y)
	expect(body.y + body.height).toBeLessThanOrEqual(tile.y + tile.height + 1)
	await slot.evaluate((e) => (e.scrollTop = 400))
	expect(await slot.evaluate((e) => e.scrollTop)).toBe(400)
	expect(await page.evaluate(() => document.scrollingElement.scrollTop)).toBe(0)
	expect(await tiles(page).first().boundingBox()).toEqual(tile)
})

test('a saved layout comes back from the host, and reset is the seed again', async ({ page }) => {
	await boot(page)
	await split(page)
	const edited = await geometry(page)
	await page.locator('#save').click()
	await expect.poll(() => saves(page)).toHaveLength(1)
	const [[band, json]] = await saves(page)
	expect(band).toBe('xl')
	expect(JSON.parse(json)).toHaveProperty('grid')
	await expect(page.locator('.tl-notice')).toContainText('Saved')

	await page.reload()
	await boot(page)
	await expect(tiles(page)).toHaveCount(2)
	expect(await geometry(page)).toEqual(edited)

	await page.locator('#reset').click()
	await expect(tiles(page)).toHaveCount(1)
	await expect(page.locator('.tl-tab .tl-title')).toHaveText(['Leads', 'Notes', 'Stats'])
	await page.reload()
	await boot(page)
	await expect(tiles(page)).toHaveCount(1)
})

test("a corrupt saved layout is a loud miss: the seed shows, the host's copy stays", async ({ page }) => {
	const errors = []
	page.on('console', (m) => m.type() === 'error' && errors.push(m.text()))
	await page.goto('./')
	await page.evaluate(() => sessionStorage.setItem('example-saved', JSON.stringify({ xl: '{not a layout' })))
	await boot(page)
	await expect(tiles(page)).toHaveCount(1)
	expect(errors.join('\n')).toContain('unusable')
	expect(await page.evaluate(() => sessionStorage.getItem('example-saved'))).toContain('not a layout')
})

test("page keys: the leader's commands go to the page's keymap, and the dock hears none itself", async ({ page }) => {
	await boot(page)
	await expect.poll(() => page.evaluate(() => [...window.bound.keys()].sort())).toEqual(['cache', 'close', 'float', 'help', 'inspect', 'maximize', 'redo', 'undo'])
	await page.keyboard.press('Alt+z')
	await expect(page.locator('.tl-hint')).toHaveCount(0)
	await page.evaluate(() => window.bound.get('cache')())
	await expect.poll(() => saves(page)).toHaveLength(1)
	await page.evaluate(() => window.bound.get('help')())
	await expect(page.locator('.tl-help')).toBeVisible()
	await page.keyboard.press('Escape')
	await expect(page.locator('.tl-help')).toHaveCount(0)
})

test('own keys: leader s saves', async ({ page }) => {
	await boot(page, '?keys=own')
	await page.locator('[data-card="leads"] button').click()
	await page.keyboard.press('Alt+z')
	await page.keyboard.press('s')
	await expect.poll(() => saves(page)).toHaveLength(1)
	expect(await page.evaluate(() => window.bound.size)).toBe(0)
})
