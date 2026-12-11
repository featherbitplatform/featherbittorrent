/**
 * The guard on Tailwind's class scanner. Tailwind finds class names by scanning the source text,
 * so a class welded to an interpolation (`p-6${hasMessage`) is not a class it knows and never
 * reaches the stylesheet; the fix is always a whitespace between the two. This test walks every
 * `.tsx` under `src` (the test files themselves included in neither direction: they hold no page
 * markup), finds every ``className={` `` template, and requires that the character before each
 * `${` and after each interpolation's closing `}` is whitespace or the template's own edge. The
 * walker itself lives in `classNamesGuard.ts`, so the two unit tests below can feed it source
 * strings of their own and pin how it behaves on the shapes the tree does not hold.
 *
 * @module classNames.test
 */
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { expect, it } from 'vitest'
import { gluedTemplates } from './classNamesGuard'

/** The `web` directory: the assertion messages name files relative to it (`src/screens/...`). */
const WEB_ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC_ROOT = join(WEB_ROOT, 'src')

/** Every `.tsx` under a directory, recursively, minus the test files themselves. */
function tsxFiles(dir: string): string[] {
  const found: string[] = []
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry)
    if (statSync(full).isDirectory()) {
      found.push(...tsxFiles(full))
    } else if (entry.endsWith('.tsx') && !entry.endsWith('.test.tsx')) {
      found.push(full)
    }
  }
  return found
}

it('no_class_is_glued_to_an_interpolation', () => {
  const problems: string[] = []
  for (const file of tsxFiles(SRC_ROOT).sort()) {
    for (const template of gluedTemplates(readFileSync(file, 'utf8'))) {
      problems.push(`class glued to an interpolation in ${relative(WEB_ROOT, file)}: ${template}`)
    }
  }
  expect(problems, problems.join('\n')).toEqual([])
})

it('an_apostrophe_in_a_nested_template_does_not_blind_the_walker', () => {
  // The first template's interpolation holds a nested template with an apostrophe and an empty
  // string, the shape that made the old walker open a quote that never closed and skip every
  // template after it; the second is glued and must still be found.
  const source = [
    '<div className={`flex ${ok ? `Don\'t` : \'\'} p-4`} />',
    '<div className={`flex p-6${x}`} />',
  ].join('\n')
  const glued = gluedTemplates(source)
  expect(glued, 'the walker went blind after a nested template').toEqual(['flex p-6${x}'])
})

it('a_glued_class_is_reported_and_a_spaced_one_is_not', () => {
  const source = [
    '<div className={`flex p-6${x}`} />',
    '<div className={`flex p-6 ${x}`} />',
  ].join('\n')
  const glued = gluedTemplates(source)
  expect(glued, 'the walker misjudged a simple template').toEqual(['flex p-6${x}'])
})
