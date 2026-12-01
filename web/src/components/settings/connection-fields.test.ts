/**
 * The pure connection and privacy field checks: the same rules the server's `validate_connection` and
 * blocklist source check make, over the text a person typed.
 *
 * @module components/settings/connection-fields.test
 */
import { expect, it } from 'vitest'
import {
  BAD_MAX,
  BAD_PER_TORRENT,
  BAD_PORT,
  BAD_SOURCE,
  checkConnection,
  parseBlocklistSource,
  parseWhole,
} from './connection-fields'

it('whole_numbers_parse_strictly', () => {
  expect(parseWhole('1', 1, 65535)).toEqual({ ok: true, value: 1 })
  expect(parseWhole('65535', 1, 65535)).toEqual({ ok: true, value: 65535 })
  expect(parseWhole('  6881  ', 1, 65535)).toEqual({ ok: true, value: 6881 })
  expect(parseWhole('007', 1, 65535)).toEqual({ ok: true, value: 7 })
  for (const bad of ['', ' ', '0', '65536', '1e3', '+1', '-1', '1.0', '1.', '.5', '0x10', 'abc', '1 2', '1,000', '٣', '９', 'Infinity', 'NaN', '9'.repeat(400), '99999999999999999999']) {
    expect(parseWhole(bad, 1, 65535), `port ${JSON.stringify(bad)}`).toEqual({ ok: false })
  }
})

it('the_connection_fields_are_checked_in_the_servers_order', () => {
  const good = { port: '6881', max: '200', perTorrent: '50' }
  expect(checkConnection(good)).toEqual({ ok: true, value: { listen_port: 6881, max_connections: 200, max_connections_per_torrent: 50 } })
  expect(checkConnection({ ...good, port: '0' })).toEqual({ ok: false, problem: BAD_PORT })
  expect(checkConnection({ ...good, port: '1e3' })).toEqual({ ok: false, problem: BAD_PORT })
  expect(checkConnection({ ...good, port: '65536' })).toEqual({ ok: false, problem: BAD_PORT })
  // The port is checked first, as the server does.
  expect(checkConnection({ port: '0', max: '1', perTorrent: '0' })).toEqual({ ok: false, problem: BAD_PORT })
  expect(checkConnection({ ...good, max: '1' })).toEqual({ ok: false, problem: BAD_MAX })
  expect(checkConnection({ ...good, max: '10001' })).toEqual({ ok: false, problem: BAD_MAX })
  expect(checkConnection({ ...good, max: '2', perTorrent: '2' })).toEqual({ ok: true, value: { listen_port: 6881, max_connections: 2, max_connections_per_torrent: 2 } })
  expect(checkConnection({ ...good, max: '10000', perTorrent: '1' }).ok).toBe(true)
  expect(checkConnection({ ...good, perTorrent: '0' })).toEqual({ ok: false, problem: BAD_PER_TORRENT })
  expect(checkConnection({ ...good, perTorrent: '201' })).toEqual({ ok: false, problem: BAD_PER_TORRENT })
  expect(checkConnection({ ...good, perTorrent: '5.5' })).toEqual({ ok: false, problem: BAD_PER_TORRENT })
  expect(BAD_PORT).toBe('The port must be a number from 1 to 65535.')
  expect(BAD_MAX).toBe('Maximum connections must be from 2 to 10000.')
  expect(BAD_PER_TORRENT).toBe('Connections per torrent must be from 1 to the maximum connections.')
})

it('a_blocklist_source_is_a_path_or_a_web_address', () => {
  expect(parseBlocklistSource('')).toEqual({ ok: true, value: null })
  expect(parseBlocklistSource('   ')).toEqual({ ok: true, value: null })
  for (const good of [
    '/srv/lists/level1.p2p',
    'C:\\lists\\level1.p2p',
    'c:/lists/level1.p2p',
    '\\\\nas\\lists\\level1.p2p',
    'http://lists.example/level1.gz',
    'HTTPS://lists.example/level1.gz?x=1',
    'https://[2001:db8::1]:8443/l',
  ]) {
    expect(parseBlocklistSource(good), good).toEqual({ ok: true, value: good })
  }
  for (const bad of [
    'lists/level1.p2p',
    './level1.p2p',
    '~/level1.p2p',
    'ftp://lists.example/level1',
    'file:///srv/level1',
    'http://',
    'https://user:pw@lists.example/l',
    'https://user@lists.example/l',
    '/srv/a\u0000b',
    '/srv/a\nb',
    '/' + 'a'.repeat(4096),
  ]) {
    expect(parseBlocklistSource(bad), JSON.stringify(bad.slice(0, 40))).toEqual({ ok: false })
  }
  // Exactly the server's limit is still a source.
  expect(parseBlocklistSource('/' + 'a'.repeat(4095)).ok).toBe(true)
  expect(BAD_SOURCE).toBe('Write a file path or an http or https address.')
})
