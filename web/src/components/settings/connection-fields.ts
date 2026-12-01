/**
 * The Connection and Privacy forms' pure checks: the server's own rules (`validate_connection` and the
 * blocklist source check in `fbtt-core`), made on the text a person typed so a refusal is shown without
 * a round trip. The server checks everything again.
 *
 * Numbers are plain ASCII digits only, as the Seeding fields are: no sign, no decimal point, no
 * exponent (`1e3`), no other script's digits, and at most ten digits, so a huge string is refused
 * before it is ever turned into a number.
 *
 * @module components/settings/connection-fields
 */

export const BAD_PORT = 'The port must be a number from 1 to 65535.'
export const BAD_MAX = 'Maximum connections must be from 2 to 10000.'
export const BAD_PER_TORRENT = 'Connections per torrent must be from 1 to the maximum connections.'
export const BAD_SOURCE = 'Write a file path or an http or https address.'

/** The longest blocklist source the server reads, in characters (`MAX_SOURCE_CHARS`). */
const MAX_SOURCE_CHARS = 4096

/** A whole number read from a field, or the refusal that says nothing was read. */
export type WholeParse = { ok: true; value: number } | { ok: false }

/** A whole number from `min` to `max`: ASCII digits only (surrounding spaces allowed), ten at most. */
export function parseWhole(text: string, min: number, max: number): WholeParse {
  const trimmed = text.trim()
  if (!/^[0-9]{1,10}$/.test(trimmed)) return { ok: false }
  const value = Number(trimmed)
  if (value < min || value > max) return { ok: false }
  return { ok: true, value }
}

/** The three numbers of the Connection form, as typed. */
export interface ConnectionText {
  port: string
  max: string
  perTorrent: string
}

/** The three numbers to send, or the one line to show. */
export type ConnectionCheck =
  | { ok: true; value: { listen_port: number; max_connections: number; max_connections_per_torrent: number } }
  | { ok: false; problem: string }

/**
 * The server's order: the port first, then the maximum, then the per-torrent limit, which is capped by
 * the maximum.
 */
export function checkConnection(text: ConnectionText): ConnectionCheck {
  const port = parseWhole(text.port, 1, 65535)
  if (!port.ok) return { ok: false, problem: BAD_PORT }
  const max = parseWhole(text.max, 2, 10000)
  if (!max.ok) return { ok: false, problem: BAD_MAX }
  const perTorrent = parseWhole(text.perTorrent, 1, max.value)
  if (!perTorrent.ok) return { ok: false, problem: BAD_PER_TORRENT }
  return {
    ok: true,
    value: { listen_port: port.value, max_connections: max.value, max_connections_per_torrent: perTorrent.value },
  }
}

/** A blocklist source to send (`null`: none), or the refusal. */
export type SourceParse = { ok: true; value: string | null } | { ok: false }

/**
 * The blocklist source: an empty field is none; otherwise an absolute file path (`/...` on the
 * server's own Unix, `C:\...`, `C:/...` or `\\server\...` on Windows) or an `http` or `https` address
 * with a host and no user name or password. A control character, another scheme, a relative path or
 * more than 4096 characters is refused. The text goes out as typed: the server decides about the file.
 */
export function parseBlocklistSource(text: string): SourceParse {
  if (text.trim() === '') return { ok: true, value: null }
  if ([...text].length > MAX_SOURCE_CHARS || /\p{Cc}/u.test(text)) return { ok: false }
  if (/^https?:\/\//i.test(text)) {
    let url: URL
    try {
      url = new URL(text)
    } catch {
      return { ok: false }
    }
    const web = (url.protocol === 'http:' || url.protocol === 'https:') && url.hostname !== ''
    return web && url.username === '' && url.password === '' ? { ok: true, value: text } : { ok: false }
  }
  if (text.includes('://')) return { ok: false }
  const absolute = text.startsWith('/') || /^[A-Za-z]:[\\/]/.test(text) || text.startsWith('\\\\')
  return absolute ? { ok: true, value: text } : { ok: false }
}
