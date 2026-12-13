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
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0?ref=1',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0#readme',
      'http://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0',
      'https://user:pass@github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0',
      'javascript:alert(1)',
      '',
    ]) {
      expect(releaseLink(link), `${link} is not a plain release page`).toBe(LATEST_RELEASE_URL)
    }
  })
})