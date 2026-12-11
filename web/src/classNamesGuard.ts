/**
 * The class-scanner guard as its own module, so `classNames.test.ts` can unit-test the walker on
 * source strings it writes itself and not only on the tree. Tailwind finds class names by scanning
 * the source text, so a class welded to an interpolation (`p-6${hasMessage`) is not a class it
 * knows and never reaches the stylesheet; the fix is always a whitespace between the two.
 *
 * @module classNamesGuard
 */

/**
 * One level of the walk. A backtick inside an interpolation's code opens a nested template
 * literal, which is a frame of its own: its text is not code, and its own `${...}` nests again.
 */
type Frame =
  /** The text of a template literal: `start` is where it begins, so a `${` there is its start. */
  | { kind: 'template'; start: number }
  /** The code of an interpolation: `braces` counts the `{` it has not closed yet. */
  | { kind: 'interpolation'; braces: number }

/**
 * The templates of one source file that glue a class to an interpolation. A template runs from
 * ``className={` `` to the matching closing backtick; the walk keeps a stack of frames, one per
 * template literal or interpolation it is inside, so backticks, quotes and braces inside `${...}`
 * keep their place and a nested template literal is walked as itself. A template is glued when
 * the character just before a `${` or just after its closing `}` is neither whitespace nor the
 * template's edge.
 */
export function gluedTemplates(source: string): string[] {
  const glued: string[] = []
  let at = source.indexOf('className={`')
  while (at !== -1) {
    const start = at + 'className={`'.length
    const frames: Frame[] = [{ kind: 'template', start }]
    let p = start
    let bad = false
    // Where the reported template ends: the closing backtick, or the source's end if it never came.
    let end = source.length
    while (p < source.length && frames.length > 0) {
      const c = source[p]
      if (c === '\\') {
        p += 2
        continue
      }
      const frame = frames[frames.length - 1]
      if (frame.kind === 'template') {
        if (c === '`') {
          frames.pop()
          if (frames.length === 0) {
            end = p
          }
          p += 1
          continue
        }
        if (c === '$' && source[p + 1] === '{') {
          // The character before the interpolation must be whitespace or the template's start.
          if (p > frame.start && !/\s/.test(source[p - 1])) {
            bad = true
          }
          frames.push({ kind: 'interpolation', braces: 0 })
          p += 2
          continue
        }
        p += 1
        continue
      }
      // Inside an interpolation's code.
      if (c === '`') {
        frames.push({ kind: 'template', start: p + 1 })
        p += 1
        continue
      }
      if (c === "'" || c === '"') {
        // A string's contents are text: skip to its closing quote, escapes and all.
        p += 1
        while (p < source.length && source[p] !== c) {
          if (source[p] === '\\') {
            p += 1
          }
          p += 1
        }
        p += 1
        continue
      }
      if (c === '{') {
        frame.braces += 1
        p += 1
        continue
      }
      if (c === '}') {
        if (frame.braces === 0) {
          frames.pop()
          // The character after the interpolation must be whitespace or the template's end.
          const next = source[p + 1]
          if (next !== undefined && next !== '`' && !/\s/.test(next)) {
            bad = true
          }
        } else {
          frame.braces -= 1
        }
        p += 1
        continue
      }
      p += 1
    }
    if (bad) {
      glued.push(source.slice(start, end))
    }
    at = source.indexOf('className={`', p)
  }
  return glued
}
