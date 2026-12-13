/**
 * The release link the page may open: a plain release page is kept as it is, and everything else -
 * a look-alike host, a `..` in the path, a query, a fragment, plain `http`, a login in the address,
 * a `javascript:` script - becomes the fallback latest page.
 *
 * @module updates.test
 */
import { describe, expect, it } from 'vitest'
import { LATEST_RELEASE_URL, releaseLink } from './updates'

const PLAIN = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0'

describe('releaseLink', () => {
  it('a_plain_release_page_is_kept', () => {
    expect(releaseLink(PLAIN), 'a plain release page was replaced').toBe(PLAIN)
    // The releases directory itself is a plain path under it, and the fallback is one too.
    expect(releaseLink(LATEST_RELEASE_URL), 'the fallback page was replaced').toBe(LATEST_RELEASE_URL)
  })

  it('a link elsewhere is replaced', () => {
    for (const link of [
      // The same bad examples as the Rust test's, in the page's own words.
      'https://github.com.evil.example/featherbitplatform/featherbittorrent/releases/tag/v9.0.0',
      'https://github.com/featherbitplatform/featherbittorrent/releases/../../other',
      // The parser folds these into `..`, so the parsed form leaves the release path.
      'https://github.com/featherbitplatform/featherbittorrent/releases/%2e%2e/%2e%2e/%2e%2e/evil/evil/releases/download/v9/payload',
      'https://github.com/featherbitplatform/featherbittorrent/releases/..\\..\\..\\evil/x',
      'https://github.com/featherbitplatform/featherbittorrent/releases/.%2e/x',
      'https://github.com/featherbitplatform/featherbittorrent/releases/%2E./x',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0?ref=1',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0#readme',
      'http://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0',
      'https://user:pass@github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0',
      // A control character the parser would strip or hide: refused before it is parsed.
      'https://github.com/featherbitplatform/featherbittorrent/releases/ta\tg/v9.0.0',
      'https://github.com/featherbitplatform/featherbittorrent/releases/ta\ng/v9.0.0',
      'javascript:alert(1)',
      '',
    ]) {
      expect(releaseLink(link), `${link} is not a plain release page`).toBe(LATEST_RELEASE_URL)
    }
  })

  it('the_link_kept_is_the_parsed_form', () => {
    // The kept link is the parsed, normalised address: a character the parser encodes comes back
    // encoded, never the raw text, so what the page opens is what the checks judged.
    const spaced = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0 name'
    expect(releaseLink(spaced), 'the link kept is the parsed form, never the raw text').toBe(
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0%20name',
    )
    const quoted = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0"1'
    expect(releaseLink(quoted), 'the link kept is the parsed form, never the raw text').toBe(
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0%221',
    )
  })
})