/**
 * The pure seeding field parsers: the same rule the TUI makes, over the same text.
 *
 * @module components/settings/seeding-fields.test
 */
import { expect, it } from 'vitest'
import { parseMinutes, parseRatio, ratioText } from './seeding-fields'

it('seeding_fields_parse_strictly', () => {
  // Ratio: empty means no limit; digits with an optional decimal point and digits only.
  expect(parseRatio('')).toEqual({ ok: true, value: null })
  expect(parseRatio('   ')).toEqual({ ok: true, value: null })
  expect(parseRatio('1.5')).toEqual({ ok: true, value: 1.5 })
  expect(parseRatio('0')).toEqual({ ok: true, value: 0 })
  expect(parseRatio('2')).toEqual({ ok: true, value: 2 })
  expect(parseRatio('9999')).toEqual({ ok: true, value: 9999 })
  expect(parseRatio('  1.5  ')).toEqual({ ok: true, value: 1.5 })
  expect(parseRatio('1 ')).toEqual({ ok: true, value: 1 })
  expect(parseRatio('007')).toEqual({ ok: true, value: 7 })
  expect(parseRatio('1.50')).toEqual({ ok: true, value: 1.5 })
  for (const bad of ['1,5', '1e3', '+1', '-1', 'nan', 'inf', 'Infinity', '.', '5.', '.5', 'abc', '1.5.5', '0x10', '9999.9', '10000', '-0.5', '1.5e2', '9'.repeat(400), '٣', '9999.1']) {
    expect(parseRatio(bad), `ratio ${JSON.stringify(bad)}`).toEqual({ ok: false })
  }

  // Minutes: empty means no limit; digits only, a whole number from 1 to 525600. Zero is not "no limit".
  expect(parseMinutes('')).toEqual({ ok: true, value: null })
  expect(parseMinutes('   ')).toEqual({ ok: true, value: null })
  expect(parseMinutes('1')).toEqual({ ok: true, value: 1 })
  expect(parseMinutes('525600')).toEqual({ ok: true, value: 525600 })
  expect(parseMinutes('  60  ')).toEqual({ ok: true, value: 60 })
  for (const bad of ['0', '1.5', '-1', '+5', '1e2', 'nan', 'abc', '.5', '525601', '1.', '99999999999999999999', '٣']) {
    expect(parseMinutes(bad), `minutes ${JSON.stringify(bad)}`).toEqual({ ok: false })
  }

  // The display text for a ratio the server sent: no exponent, no rounding, no added zeros.
  expect(ratioText(1.5)).toBe('1.5')
  expect(ratioText(2)).toBe('2')
  expect(ratioText(0)).toBe('0')
  expect(ratioText(0.333)).toBe('0.333')
  expect(ratioText(1e-7)).toBe('0.0000001')
  expect(ratioText(9999)).toBe('9999')
  expect(ratioText(-1)).toBe('')
  expect(ratioText(-0)).toBe('')
})
