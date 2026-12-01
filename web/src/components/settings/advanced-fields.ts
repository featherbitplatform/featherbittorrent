/**
 * The Advanced form's pure check: the server's own rule (`validate_advanced` in `fbtt-core`), made on
 * the text a person typed so a refusal is shown without a round trip. The server checks it again.
 *
 * The disk cache is a plain whole number of MiB from 0 to 16384: ASCII digits only, as every number
 * field in Settings is (`parseWhole`), so no sign, no decimal point, no exponent (`1e3`), no other
 * script's digits and no huge string. An empty field is no number: the cache has no "none".
 *
 * @module components/settings/advanced-fields
 */
import { parseWhole } from './connection-fields'
import type { WholeParse } from './connection-fields'

/** The core's line for a cache out of range (`SettingsProblem::BadCacheSize`). */
export const BAD_CACHE = 'The disk cache must be from 0 to 16384 MiB.'

/** The largest disk cache the server takes, in MiB (`MAX_CACHE_SIZE_MIB`). */
export const MAX_CACHE_MIB = 16384

/** The cache field: a whole number of MiB from 0 to {@link MAX_CACHE_MIB}, or the refusal. */
export function parseCacheSize(text: string): WholeParse {
  return parseWhole(text, 0, MAX_CACHE_MIB)
}
