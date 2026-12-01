/**
 * The pure Advanced field check: the server's `validate_advanced` over the text a person typed.
 *
 * @module components/settings/advanced-fields.test
 */
import { expect, it } from 'vitest'
import { BAD_CACHE, parseCacheSize } from './advanced-fields'

it('the_cache_size_parses_strictly', () => {
  for (const bad of [
    '', ' ', '16385', '-1', '+1', '1e3', '1.0', '1.', '.5', '0x10', 'abc', '1 2', '1,000', '٣', '９',
    'Infinity', 'NaN', '9'.repeat(400), '99999999999999999999',
  ]) {
    expect(parseCacheSize(bad), `cache ${JSON.stringify(bad)}`).toEqual({ ok: false })
  }
  expect(BAD_CACHE).toBe('The disk cache must be from 0 to 16384 MiB.')
})

it('the_cache_size_accepts_plain_numbers', () => {
  expect(parseCacheSize('0')).toEqual({ ok: true, value: 0 })
  expect(parseCacheSize('32')).toEqual({ ok: true, value: 32 })
  expect(parseCacheSize('007')).toEqual({ ok: true, value: 7 })
  expect(parseCacheSize('  64  ')).toEqual({ ok: true, value: 64 })
  expect(parseCacheSize('16384')).toEqual({ ok: true, value: 16384 })
})
