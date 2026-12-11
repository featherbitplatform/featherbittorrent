/**
 * The guard on Tailwind's class scanner. Tailwind finds class names by scanning the source text,
 * so a class welded to an interpolation (`p-6${hasMessage`) is not a class it knows and never
 * reaches the stylesheet; the fix is always a whitespace between the two. This test walks every
 * `.tsx` under `src` (the test files themselves included in neither direction: they hold no page
 * markup), finds every ``className={` `` template, and requires that the character before each
 * `${` and after each interpolation's closing `}` is whitespace or the template's own edge.
 *
 * @module classNames.test
 */
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { expect, it } from 'vitest'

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

/**
 * The templates of one source file that glue a class to an interpolation. A template runs from
 * ``className={` `` to the matching closing backtick; the walk tracks `${` and `}` depth, so
 * backticks and braces inside `${...}` do not end it, and quotes inside `${...}` keep their
 * braces out of the count. A template is glued when the character just before a `${` or just
 * after its closing `}` is neither whitespace nor the template's edge.
 */
function gluedTemplates(source: string): string[] {
  const glued: string[] = []
  let at = source.indexOf('className={`')
  while (at !== -1) {
    const start = at + 'className={`'.length
    let p = start
    let depth = 0
    let quote: string | null = null
    let bad = false
    while (p < source.length) {
      const c = source[p]
      if (c === '\\') {
        p += 2
        continue
      }
      if (depth === 0 && c === '`') {
        break
      }
      if (depth > 0) {
        if (quote !== null) {
          if (c === quote) {
            quote = null
          }
        } else if (c === "'" || c === '"') {
          quote = c
        } else if (c === '$' && source[p + 1] === '{') {
          depth += 1
          p += 2
          continue
        } else if (c === '{') {
          depth += 1
        } else if (c === '}') {
          depth -= 1
          if (depth === 0) {
            // The character after the interpolation must be whitespace or the template's end.
            const next = source[p + 1]
            if (next !== undefined && next !== '`' && !/\s/.test(next)) {
              bad = true
            }
          }
        }
        p += 1
        continue
      }
      if (c === '$' && source[p + 1] === '{') {
        // The character before the interpolation must be whitespace or the template's start.
        if (p > start && !/\s/.test(source[p - 1])) {
          bad = true
        }
        depth = 1
        p += 2
        continue
      }
      p += 1
    }
    if (bad) {
      glued.push(source.slice(start, p))
    }
    at = source.indexOf('className={`', p)
  }
  return glued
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