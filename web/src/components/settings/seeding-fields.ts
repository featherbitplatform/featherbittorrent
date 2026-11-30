/**
 * The seeding form's pure parsing: the one rule, in one place, the same one the TUI makes.
 *
 * An empty field is no limit (`null`). Anything else must be a plain decimal number: the ratio is
 * digits with an optional decimal point and digits (`1.5`, `0`, `2`), from 0 to 9999; the minutes
 * are digits only, a whole number from 1 to 525600, and `0` is refused rather than read as no limit.
 *
 * @module components/settings/seeding-fields
 */

/** The result of parsing one field: the value, or the refusal that says nothing was read. */
export type FieldParse = { ok: true; value: number | null } | { ok: false }

/**
 * The ratio field: empty means no limit; otherwise digits, an optional `.` and digits, then a
 * number from 0 to 9999. Never `Number()` on the raw text alone: `1e3`, `+1`, `1,5` and `nan`
 * are all refused by the pattern, not read as a number.
 */
export function parseRatio(text: string): FieldParse {
  const trimmed = text.trim()
  if (trimmed === '') return { ok: true, value: null }
  if (!/^\d+(\.\d+)?$/.test(trimmed)) return { ok: false }
  const value = Number(trimmed)
  if (!Number.isFinite(value) || value < 0 || value > 9999) return { ok: false }
  return { ok: true, value }
}

/** The minutes field: empty means no limit; otherwise digits only, a whole number from 1 to 525600. */
export function parseMinutes(text: string): FieldParse {
  const trimmed = text.trim()
  if (trimmed === '') return { ok: true, value: null }
  if (!/^\d+$/.test(trimmed)) return { ok: false }
  const value = Number(trimmed)
  if (!Number.isSafeInteger(value) || value < 1 || value > 525600) return { ok: false }
  return { ok: true, value }
}

/**
 * The ratio as the form shows it: the number the server sent, without rounding or added zeros.
 * `String()` on a small or large number prints an exponent (`1e-7`), which the strict parser then
 * refuses on an untouched form, so exponential notation is expanded here instead.
 */
export function ratioText(value: number): string {
  if (!Number.isFinite(value)) return ''
  // A negative ratio or -0 (a hand-edited file) means no limit on the server: an empty field.
  if (value < 0 || Object.is(value, -0)) return ''
  if (value === 0) return '0'
  const raw = String(value)
  if (!raw.includes('e') && !raw.includes('E')) return raw
  const negative = raw.startsWith('-')
  const [mantissa, exponent] = raw.split(/[eE]/)
  const exp = parseInt(exponent, 10)
  const digits = mantissa.replace('.', '').replace(/^-/, '')
  const point = mantissa.split('.')[0].replace(/^-/, '').length + exp
  let out: string
  if (point <= 0) out = `0.${'0'.repeat(-point)}${digits}`
  else if (point >= digits.length) out = digits + '0'.repeat(point - digits.length)
  else out = `${digits.slice(0, point)}.${digits.slice(point)}`
  return (negative ? '-' : '') + out
}
