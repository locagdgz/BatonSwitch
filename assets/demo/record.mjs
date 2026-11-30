// Record the Stageshow demo frame by frame on its virtual clock, so every
// frame lands exactly on time and the loop closes on itself.
//
//   node assets/demo/record.mjs <playground-url> <out-dir> [--fps 30] [--scale 2] [--lead 800]
//
// <playground-url> is the Stageshow playground's base URL with the `batonswitch`
// example copied into its examples/ folder. Frames are written as
// <out-dir>/f00000.png …; encode them with assets/demo/encode.sh.
import { mkdirSync, rmSync } from 'node:fs'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'

const [base, outDir, ...rest] = process.argv.slice(2)
if (!base || !outDir) {
  console.error('usage: node record.mjs <playground-url> <out-dir> [--fps 30] [--scale 2] [--lead 800]')
  process.exit(2)
}
const opt = (name, dflt) => {
  const i = rest.indexOf(`--${name}`)
  return i >= 0 ? Number(rest[i + 1]) : dflt
}
const fps = opt('fps', 30)
const scale = opt('scale', 2)
// How much of the cycle's end to show before the first mark, so the GIF
// opens on a calm frame instead of a cursor already moving.
const leadMs = opt('lead', 800)
const stepsPerFrame = 60 / fps
if (!Number.isInteger(stepsPerFrame)) throw new Error('fps must divide 60')

// playwright-core comes from the Stageshow skill's own node_modules.
const stageshow = process.env.STAGESHOW_DIR ?? resolve(process.env.HOME, '.claude/skills/stageshow')
const { chromium } = createRequire(resolve(stageshow, 'package.json'))('playwright-core')

const browser = await chromium.launch({ executablePath: process.env.CHROME ?? '/usr/bin/google-chrome' })
const page = await browser.newPage({ viewport: { width: 900, height: 600 }, deviceScaleFactor: scale })
await page.goto(`${base.replace(/\/$/, '')}/?embed=batonswitch`)
// Poll from Node: the virtual clock owns the page's requestAnimationFrame and
// setTimeout, which Playwright's own waitForFunction relies on.
for (let tries = 0; ; tries++) {
  const ready = await page.evaluate(() => !!(window.__stageshow?.clock && document.querySelector('#example .ss-stage')))
  if (ready) break
  if (tries > 600) throw new Error('the demo never mounted')
  await new Promise((r) => setTimeout(r, 200))
}
// Take the clock from the live player: from here time moves only on step().
await page.evaluate(() => window.postMessage({ type: 'stageshow:control', playing: false }, location.origin))

const stage = page.locator('#example .ss-stage').first()
const mark = () => stage.getAttribute('data-mark')
const step = () => page.evaluate((n) => window.__stageshow.clock.step(n), stepsPerFrame)

// Run up to the first beat, then record until the same beat comes round again.
let guard = 0
while ((await mark()) !== 'to-mac') {
  await step()
  if (++guard > fps * 30) throw new Error('never reached the first beat')
}
// Leave the mark so the next arrival is the next loop.
const frames = []
mkdirSync(outDir, { recursive: true })
rmSync(outDir, { recursive: true, force: true })
mkdirSync(outDir, { recursive: true })
let left = false
for (let i = 0; i < fps * 40; i++) {
  frames.push(await stage.screenshot({ animations: 'allow' }))
  await step()
  const m = await mark()
  if (m !== 'to-mac') left = true
  else if (left) break
}
await browser.close()

// Rotate so the file opens `leadMs` before the first beat.
const lead = Math.min(frames.length - 1, Math.round((leadMs / 1000) * fps))
const ordered = [...frames.slice(frames.length - lead), ...frames.slice(0, frames.length - lead)]
const { writeFileSync } = await import('node:fs')
ordered.forEach((buf, i) => writeFileSync(resolve(outDir, `f${String(i).padStart(5, '0')}.png`), buf))
console.log(`${ordered.length} frames (${(ordered.length / fps).toFixed(2)}s at ${fps} fps, ${scale}x) -> ${outDir}`)
