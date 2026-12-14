/**
 * The release link the page may open: a release's own page is kept as it is, and everything else -
 * a look-alike host, a `..` in the path, a query, a fragment, plain `http`, a login in the address,
 * a `javascript:` script, a download's asset, an empty `?` or `#`, whitespace in the raw text -
 * becomes the fallback latest page.
 *
 * @module updates.test
 */
import { describe, expect, it } from 'vitest'
import { LATEST_RELEASE_URL, releaseLink } from './updates'

const PLAIN = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0'

describe('releaseLink', () => {
  it('a_plain_release_page_is_kept', () => {
    expect(releaseLink(PLAIN), "only a release's own page is kept").toBe(PLAIN)
    // The releases directory's own latest page is kept too, and the fallback is one: the rule's
    // two shapes.
    expect(releaseLink(LATEST_RELEASE_URL), "only a release's own page is kept").toBe(
      LATEST_RELEASE_URL,
    )
    const TAG = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.9.9'
    expect(releaseLink(TAG), "only a release's own page is kept").toBe(TAG)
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
    // Under the releases directory and still not a release's own page: a download's asset, `new`,
    // a tag page with something after the tag, a tag page with an empty tag, the directory itself.
    for (const link of [
      'https://github.com/featherbitplatform/featherbittorrent/releases/download/v9.9.9/x.dmg',
      'https://github.com/featherbitplatform/featherbittorrent/releases/new',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.9.9/extra',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/',
      'https://github.com/featherbitplatform/featherbittorrent/releases/',
    ]) {
      expect(releaseLink(link), `only a release's own page is kept: ${link}`).toBe(
        LATEST_RELEASE_URL,
      )
    }
    // The page keeps what the server refuses: an empty query or fragment, a space in the tag
    // (inside or at the end), a no-break space and U+0085 are refused in the raw text here as the
    // Rust side refuses them, before the parser can strip, fold or encode them.
    for (const link of [
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v1?',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v1#',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/a b',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v1 ',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/a\u00a0b',
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/a\u0085b',
    ]) {
      expect(releaseLink(link), `the page keeps what the server refuses: ${link}`).toBe(
        LATEST_RELEASE_URL,
      )
    }
  })

  it('the_link_kept_is_the_parsed_form', () => {
    // The kept link is the parsed, normalised address: a character the parser encodes and the raw
    // text does not refuse comes back encoded, never the raw text, so what the page opens is what
    // the checks judged. A space is refused in the raw text (the Rust side refuses whitespace
    // there too), so the parser never gets to encode it and the link answers the fallback.
    const spaced = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0 name'
    expect(releaseLink(spaced), 'the page keeps what the server refuses').toBe(LATEST_RELEASE_URL)
    const quoted = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0"1'
    expect(releaseLink(quoted), 'the link kept is the parsed form, never the raw text').toBe(
      'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0%221',
    )
  })
})